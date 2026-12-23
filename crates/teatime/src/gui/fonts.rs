use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt as _,
    path::Path,
    sync::Arc,
};

use eframe::egui::{
    self, FontData, FontDefinitions, FontFamily, FontId,
    epaint::text::{HintingTarget, SmoothHinting},
};
use fontique::{Blob, Collection, FontInfo, FontWeight, SourceId, SourceInfo, SourceKind};
use read_fonts::{
    FontRef, ReadError, TableProvider,
    types::{NameId, Version16Dot16},
};

const MAX_FONT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const CANTARELL_REGULAR: &[u8] = include_bytes!("../../fonts/Cantarell-Regular.otf");
const HACK_BOLD: &[u8] = include_bytes!("../../fonts/Hack-Bold.ttf");
const TERMINAL_BOLD: &str = "terminal-bold";

pub(super) fn bold_id(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(TERMINAL_BOLD.into()))
}

pub(super) fn definitions(custom: Option<(FontData, Option<FontData>)>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let name = "Cantarell".to_owned();
    let mut ui_font = FontData::from_static(CANTARELL_REGULAR);
    // Align horizontal strokes with pixel rows. Keep fractional horizontal
    // placement so adjacent letters retain their spacing at small sizes.
    ui_font.tweak.hinting = Some(true);
    ui_font.tweak.hinting_target = HintingTarget::Smooth(SmoothHinting {
        light: true,
        ..Default::default()
    });
    ui_font.tweak.subpixel_binning = Some(true);
    fonts.font_data.insert(name.clone(), Arc::new(ui_font));
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, name);

    let bold = if let Some((regular, bold)) = custom {
        let name = "user-terminal".to_owned();
        fonts.font_data.insert(name.clone(), Arc::new(regular));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, name);
        bold
    } else {
        Some(FontData::from_static(HACK_BOLD))
    };

    if let Some(bold) = bold {
        fonts
            .font_data
            .insert(TERMINAL_BOLD.to_owned(), Arc::new(bold));
        fonts.families.insert(
            FontFamily::Name(TERMINAL_BOLD.into()),
            vec![TERMINAL_BOLD.to_owned()],
        );
    }
    fonts
}

pub(super) fn variable_bold(regular: &FontData) -> Option<FontData> {
    let axis = regular
        .variation_axes()
        .into_iter()
        .find(|axis| axis.tag.to_be_bytes() == *b"wght")?;
    let weight = FontWeight::BOLD.value().min(axis.range.max);
    if !axis.range.contains(axis.default)
        || weight <= axis.default
        || weight < FontWeight::SEMI_BOLD.value()
    {
        return None;
    }
    let mut bold = regular.clone();
    bold.tweak.coords.push(b"wght", weight);
    Some(bold)
}

#[derive(Default)]
pub(super) struct SystemFonts {
    faces: BTreeMap<String, Vec<FontInfo>>,
    pub(super) families: Vec<String>,
}

impl SystemFonts {
    pub(super) fn load() -> Self {
        Self::from_collection(Collection::new(Default::default()))
    }

    fn from_collection(mut collection: Collection) -> Self {
        let mut faces = BTreeMap::new();
        let ids = collection.family_ids().collect::<Vec<_>>();
        for id in ids {
            let Some(family) = collection.family(id) else {
                continue;
            };
            // Fontique matches style, width and weight, but doesn't expose fixed pitch.
            let mut fonts = Vec::new();
            for (index, font) in family.fonts().iter().enumerate() {
                if read_face(font).is_err() {
                    continue;
                }
                if index == family.default_font_index() {
                    fonts.insert(0, font.clone());
                } else {
                    fonts.push(font.clone());
                }
            }
            if !fonts.is_empty() {
                faces.insert(family.name().to_owned(), fonts);
            }
        }
        let mut families = faces.keys().cloned().collect::<Vec<_>>();
        families.sort_by_cached_key(|family| family.to_lowercase());
        Self { faces, families }
    }

    pub(super) fn read(&self, family: &str) -> io::Result<FontData> {
        let face = self
            .faces
            .get(family)
            .and_then(|fonts| fonts.first())
            .ok_or_else(|| io::Error::other(format!("No supported font found for {family}.")))?;
        read_face(face)
    }

    pub(super) fn static_bold(&self, regular: &FontData) -> Option<FontData> {
        // A custom file need not be installed. Match its actual face, including its TTC index.
        let source = SourceInfo::new(
            SourceId::new(),
            SourceKind::Memory(Blob::new(regular.font.clone())),
        );
        let face = FontInfo::from_source(source, regular.index)?;
        let names = FontRef::from_index(regular.bytes(), regular.index)
            .ok()?
            .name()
            .ok()?;
        let distance = |font: &FontInfo| (font.weight().value() - FontWeight::BOLD.value()).abs();
        let candidate = names
            .name_record()
            .iter()
            .filter(|record| {
                matches!(
                    record.name_id(),
                    NameId::TYPOGRAPHIC_FAMILY_NAME | NameId::FAMILY_NAME
                )
            })
            .filter_map(|record| record.string(names.string_data()).ok())
            .filter_map(|name| self.faces.get(&name.to_string()))
            .flatten()
            .filter(|candidate| {
                candidate.style() == face.style()
                    && candidate.width() == face.width()
                    && candidate.weight() >= FontWeight::SEMI_BOLD
                    && candidate.weight() > face.weight()
            })
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
        read_face(candidate).ok()
    }
}

fn read_face(face: &FontInfo) -> io::Result<FontData> {
    let SourceKind::Path(path) = face.source().kind() else {
        return Err(io::Error::other("font must be a regular file"));
    };
    read_font(path, face.index())
}

fn is_monospaced(bytes: &[u8], index: u32) -> Result<bool, ReadError> {
    // FontRef validates only the directory. Read the tables needed for layout
    // before handing the selected face to egui.
    let face = FontRef::from_index(bytes, index)?;
    for table in face.table_directory().table_records() {
        if u64::from(table.offset()) + u64::from(table.length()) > bytes.len() as u64 {
            return Err(ReadError::OutOfBounds);
        }
    }
    let head = face.head()?;
    let maxp = face.maxp()?;
    let metrics = face.hmtx()?;
    let cmap = face.cmap()?;
    if !(16..=16384).contains(&head.units_per_em())
        || !matches!(head.index_to_loc_format(), 0 | 1)
        || !matches!(
            maxp.version(),
            Version16Dot16::VERSION_0_5 | Version16Dot16::VERSION_1_0
        )
        || maxp.num_glyphs() == 0
        || metrics.h_metrics().is_empty()
        || cmap.encoding_records().is_empty()
    {
        return Err(ReadError::MalformedData(
            "invalid font metrics or character map",
        ));
    }
    if face.post()?.is_fixed_pitch() != 0 {
        return Ok(true);
    }
    // Some Powerline fonts include wider symbols and leave isFixedPitch unset.
    // Require a complete printable ASCII grid, including a real space glyph.
    let Some((_, _, map)) = cmap.best_subtable() else {
        return Ok(false);
    };
    let advance = |ch: char| {
        let id = map.map_codepoint(ch)?;
        if id.to_u32() == 0 || id.to_u32() >= u32::from(maxp.num_glyphs()) {
            return None;
        }
        metrics.advance(id).filter(|width| *width != 0)
    };
    let space = advance(' ');
    Ok(space.is_some() && ('!'..='~').all(|ch| advance(ch) == space))
}

pub(super) fn read_font(path: &Path, index: u32) -> io::Result<egui::FontData> {
    if !path.is_absolute() {
        return Err(io::Error::other("enter an absolute font path"));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("font must be a regular file"));
    }
    if metadata.len() > MAX_FONT_FILE_BYTES {
        return Err(io::Error::other("font file exceeds 16 MiB"));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FONT_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FONT_FILE_BYTES {
        return Err(io::Error::other("font file exceeds 16 MiB"));
    }
    if !is_monospaced(&bytes, index).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid font face {index}: {error}"),
        )
    })? {
        return Err(io::Error::other("choose a monospaced font"));
    }
    Ok(egui::FontData::from_blob(Arc::new(bytes), index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::text::{Fonts, TextOptions};

    #[test]
    fn cantarell_menu_strokes_align_to_pixel_rows() {
        let options = TextOptions {
            color_transfer_function: egui::epaint::FontColorTransferFunction::Off,
            ..Default::default()
        };
        let mut fonts = Fonts::new(options, definitions(None));
        let mut view = fonts.with_pixels_per_point(1.);
        let letter = view.layout_no_wrap(
            "E".into(),
            FontId::proportional(super::super::theme::UI_TEXT_SIZE),
            egui::Color32::WHITE,
        );
        let uv = letter.rows[0].glyphs[0].uv_rect;
        let atlas = view.image();
        // Halfway across the E, each bar should occupy a single solid row.
        // With hinting disabled two bars spread over pairs of gray rows.
        let x = usize::from(uv.min[0] + (uv.max[0] - uv.min[0]) / 2);
        let column: Vec<_> = (uv.min[1]..uv.max[1])
            .map(|y| atlas[(x, usize::from(y))].a())
            .collect();
        assert_eq!(
            column.iter().filter(|&&a| a >= 240).count(),
            3,
            "{column:?}"
        );
        assert!(column.iter().all(|&a| a <= 16 || a >= 240), "{column:?}");
    }

    #[test]
    fn hinting_preserves_interface_layout_across_display_scales() {
        let current = definitions(None);
        let mut previous = current.clone();
        Arc::make_mut(previous.font_data.get_mut("Cantarell").unwrap())
            .tweak
            .hinting = Some(false);
        let mut hinted = Fonts::new(TextOptions::default(), current);
        let mut unhinted = Fonts::new(TextOptions::default(), previous);
        for scale in [1., 1.25, 1.5, 2.] {
            for (size, label) in [
                (12.5, "Automatic"),
                (13., "Typography & Cursor"),
                (14., "Sessions  View"),
                (18., "Rename tab"),
            ] {
                let layout = |fonts: &mut Fonts| {
                    fonts.with_pixels_per_point(scale).layout_no_wrap(
                        label.into(),
                        FontId::proportional(size),
                        egui::Color32::WHITE,
                    )
                };
                let (a, b) = (layout(&mut hinted), layout(&mut unhinted));
                assert_eq!(a.size(), b.size());
                for (a, b) in a.rows[0].glyphs.iter().zip(&b.rows[0].glyphs) {
                    assert_eq!((a.pos, a.advance_width), (b.pos, b.advance_width));
                }
            }
        }
    }

    fn installed(dir: &Path) -> SystemFonts {
        let mut collection = Collection::new(fontique::CollectionOptions {
            system_fonts: false,
            shared: false,
        });
        collection.load_fonts_from_paths([dir]);
        SystemFonts::from_collection(collection)
    }

    // Pack bundled faces into a TTC v1. Table offsets are relative to the
    // beginning of the collection, not the individual face directory.
    fn collection(faces: &[&[u8]]) -> Vec<u8> {
        let mut bytes = b"ttcf\x00\x01\x00\x00".to_vec();
        bytes.extend((faces.len() as u32).to_be_bytes());
        bytes.resize(12 + faces.len() * 4, 0);
        for (i, face) in faces.iter().enumerate() {
            bytes.resize(bytes.len().next_multiple_of(4), 0);
            let base = bytes.len();
            let slot = 12 + i * 4;
            bytes[slot..slot + 4].copy_from_slice(&(base as u32).to_be_bytes());
            bytes.extend_from_slice(face);
            let count = u16::from_be_bytes([face[4], face[5]]) as usize;
            let (records, _) = bytes[base + 12..].as_chunks_mut::<16>();
            for record in &mut records[..count] {
                let offset = u32::from_be_bytes(record[8..12].try_into().unwrap());
                record[8..12].copy_from_slice(&(base as u32 + offset).to_be_bytes());
            }
        }
        bytes
    }

    #[test]
    fn system_fonts_list_each_supported_monospace_family_once() {
        let temp = crate::storage::tests::Temp::new();
        let bundled = FontDefinitions::default();
        for (file, font) in [
            ("mono.ttf", "Hack"),
            ("duplicate.ttf", "Hack"),
            ("proportional.ttf", "Ubuntu-Light"),
        ] {
            std::fs::write(temp.0.join(file), bundled.font_data[font].bytes()).unwrap();
        }

        let fonts = installed(&temp.0);
        assert_eq!(fonts.families, ["Hack"]);
        assert_eq!(
            fonts.read("Hack").unwrap().bytes(),
            bundled.font_data["Hack"].bytes()
        );
        assert!(fonts.read("Ubuntu").is_err());
    }

    #[test]
    fn unflagged_monospace_is_discovered_and_rechecked_on_selection() {
        let temp = crate::storage::tests::Temp::new();
        let mut bytes = HACK_BOLD.to_vec();
        let post = FontRef::new(&bytes)
            .unwrap()
            .table_directory()
            .table_records()
            .iter()
            .find(|table| table.tag() == read_fonts::types::Tag::new(b"post"))
            .unwrap()
            .offset() as usize;
        bytes[post + 12..post + 16].fill(0);
        let path = temp.0.join("unflagged.ttf");
        std::fs::write(&path, &bytes).unwrap();
        let fonts = installed(&temp.0);
        assert_eq!(fonts.read("Hack").unwrap().bytes(), bytes);
        std::fs::write(&path, CANTARELL_REGULAR).unwrap();
        assert!(fonts.read("Hack").is_err());
    }

    #[test]
    fn collection_indices_select_regular_and_bold_faces() {
        let temp = crate::storage::tests::Temp::new();
        let bundled = FontDefinitions::default();
        let path = temp.0.join("fonts.ttc");
        let bytes = collection(&[
            CANTARELL_REGULAR,
            HACK_BOLD,
            bundled.font_data["Hack"].bytes(),
        ]);
        std::fs::write(&path, &bytes).unwrap();

        let fonts = installed(&temp.0);
        assert_eq!(fonts.families, ["Hack"]);
        let regular = fonts.read("Hack").unwrap();
        assert_eq!(regular.index, 2);
        assert_eq!(regular.bytes(), bytes);
        let bold = fonts.static_bold(&regular).unwrap();
        assert_eq!(bold.index, 1);
        assert!(fonts.static_bold(&bold).is_none());
        assert!(
            read_font(&path, 0)
                .err()
                .unwrap()
                .to_string()
                .contains("monospaced")
        );
        assert!(
            read_font(&path, 3)
                .err()
                .unwrap()
                .to_string()
                .contains("face 3")
        );
    }

    #[test]
    fn custom_font_uses_same_family_bold_or_leaves_synthesis_to_the_renderer() {
        let temp = crate::storage::tests::Temp::new();
        let regular = FontDefinitions::default().font_data["Hack"].clone();
        let regular_path = temp.0.join("regular.ttf");
        let bold_path = temp.0.join("bold.ttf");
        std::fs::write(&regular_path, regular.bytes()).unwrap();
        let regular = read_font(&regular_path, 0).unwrap();
        assert!(variable_bold(&regular).is_none());
        // Change the UTF-16 family name while retaining the bold face's other attributes.
        let mut unrelated = HACK_BOLD.to_vec();
        for (i, name) in HACK_BOLD.windows(8).enumerate() {
            if name == b"\0H\0a\0c\0k" {
                unrelated[i + 1] = b'P';
            }
        }
        std::fs::write(temp.0.join("other.ttf"), unrelated).unwrap();
        let fonts = installed(&temp.0);
        assert!(fonts.read("Pack").is_ok());
        let bold = fonts.static_bold(&regular);
        assert!(bold.is_none());
        let fallback = definitions(Some((regular.clone(), bold)));
        assert!(!fallback.families.contains_key(&bold_id(14.0).family));
        assert_eq!(
            fallback.families[&FontFamily::Monospace][0],
            "user-terminal"
        );

        std::fs::write(&bold_path, HACK_BOLD).unwrap();
        let fonts = installed(&temp.0);
        assert_eq!(fonts.static_bold(&regular).unwrap().bytes(), HACK_BOLD);
        // A missing file after discovery must also fall back safely.
        std::fs::remove_file(bold_path).unwrap();
        assert!(fonts.static_bold(&regular).is_none());
    }

    #[test]
    fn rejects_proportional_and_damaged_fonts() {
        let temp = crate::storage::tests::Temp::new();
        let path = temp.0.join("test.otf");
        std::fs::write(&path, CANTARELL_REGULAR).unwrap();
        assert_eq!(
            read_font(&path, 0).err().unwrap().to_string(),
            "choose a monospaced font"
        );
        // Preserve the directory and fixed-pitch flag but break the metrics table.
        let mut damaged = HACK_BOLD.to_vec();
        let offset = damaged.windows(4).position(|tag| tag == b"hhea").unwrap();
        damaged[offset..offset + 4].copy_from_slice(b"xxxx");
        for bytes in [
            b"broken".as_slice(),
            &damaged,
            &HACK_BOLD[..HACK_BOLD.len() - 1],
        ] {
            std::fs::write(&path, bytes).unwrap();
            let error = read_font(&path, 0).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("invalid font face"));
        }
    }

    #[test]
    fn font_size_limit_includes_exactly_sixteen_mib() {
        let temp = crate::storage::tests::Temp::new();
        let path = temp.0.join("large.ttf");
        std::fs::write(&path, HACK_BOLD).unwrap();
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(16 * 1024 * 1024).unwrap();
        assert!(read_font(&path, 0).is_ok());
        file.set_len(16 * 1024 * 1024 + 1).unwrap();
        assert_eq!(
            read_font(&path, 0).err().unwrap().to_string(),
            "font file exceeds 16 MiB"
        );
    }
}
