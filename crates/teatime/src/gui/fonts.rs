use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt as _,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
};

use eframe::egui::{
    self, Color32, ColorImage, FontData, FontDefinitions, FontFamily, FontId,
    epaint::{
        FontColorTransferFunction,
        text::{
            FontPriority, Fonts, GlyphBitmap, GlyphRasterizer, GlyphRasterizerRequest,
            HintingTarget, MAX_GLYPH_SIZE, RasterizedGlyph, SmoothHinting, TextOptions,
            ViewportKey, has_emoji_presentation,
        },
    },
    vec2,
};
use fontique::{
    Blob, Collection, FontInfo, FontWeight, GenericFamily, QueryFamily, QueryStatus, SourceCache,
    SourceCacheOptions, SourceId, SourceInfo, SourceKind,
};
use read_fonts::{
    FontRef, ReadError, TableProvider,
    types::{NameId, Version16Dot16},
};

const MAX_FONT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_EMOJI_FACES: usize = 4;
const MAX_EMOJI_PX: f32 = 256.0;
const EMOJI_ATLAS_MAX_SIDE: usize = 1024;
const EMOJI_RASTERIZER_KEY: &str = "teatime::color_emoji";
const CANTARELL_REGULAR: &[u8] = include_bytes!("../../fonts/Cantarell-Regular.otf");
const HACK_BOLD: &[u8] = include_bytes!("../../fonts/Hack-Bold.ttf");
const TERMINAL_BOLD: &str = "terminal-bold";

pub(super) fn bold_id(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(TERMINAL_BOLD.into()))
}

pub(super) fn wants_color_emoji(cluster: &str) -> bool {
    if !has_emoji_presentation(cluster) {
        return false;
    }
    // ASCII digits, '#' and '*' only form emoji as keycap sequences with U+20E3.
    if cluster.chars().next().is_some_and(|ch| ch.is_ascii()) {
        return cluster.contains('\u{20e3}');
    }
    true
}

pub(super) fn emoji_rasterizer() -> GlyphRasterizer {
    let handle = thread::Builder::new()
        .name("teatime-emoji-fonts".into())
        .spawn(|| discover_color_emoji_fonts(Collection::new(Default::default())))
        .ok();
    emoji_rasterizer_from_state(EmojiState::Pending(handle))
}

fn emoji_rasterizer_from_state(state: EmojiState) -> GlyphRasterizer {
    let state = Arc::new(Mutex::new(state));
    GlyphRasterizer::new(
        EMOJI_RASTERIZER_KEY,
        move |request: &GlyphRasterizerRequest<'_>| {
            if !wants_color_emoji(request.cluster) {
                return None;
            }
            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            guard
                .engine()
                .rasterize(request.cluster, request.font_size_px)
        },
    )
    .with_priority(FontPriority::Highest)
}

enum EmojiState {
    Pending(Option<JoinHandle<Vec<FontData>>>),
    Ready(Box<EmojiEngine>),
}

impl EmojiState {
    fn engine(&mut self) -> &mut EmojiEngine {
        if let Self::Pending(handle) = self {
            let faces = match handle.take() {
                Some(handle) => handle.join().unwrap_or_default(),
                None => discover_color_emoji_fonts(Collection::new(Default::default())),
            };
            *self = Self::Ready(Box::new(EmojiEngine::new(faces)));
        }
        match self {
            Self::Ready(engine) => engine,
            Self::Pending(_) => unreachable!("state transitioned to Ready"),
        }
    }
}

struct EmojiEngine {
    faces: Vec<FontData>,
    fonts: Option<Fonts>,
}

fn emoji_text_options() -> TextOptions {
    TextOptions {
        max_texture_side: EMOJI_ATLAS_MAX_SIDE,
        color_transfer_function: FontColorTransferFunction::Off,
        font_hinting: false,
        subpixel_binning: false,
    }
}

impl EmojiEngine {
    fn new(faces: Vec<FontData>) -> Self {
        if faces.is_empty() {
            return Self { faces, fonts: None };
        }
        let mut defs = FontDefinitions::empty();
        let mut names = Vec::with_capacity(faces.len());
        for (i, face) in faces.iter().enumerate() {
            let name = format!("emoji-{i}");
            defs.font_data.insert(name.clone(), Arc::new(face.clone()));
            names.push(name);
        }
        defs.families.insert(FontFamily::Proportional, names);
        let fonts = Fonts::new(emoji_text_options(), defs);
        Self {
            faces,
            fonts: Some(fonts),
        }
    }

    fn covers(&self, cluster: &str) -> bool {
        let Some(base) = cluster.chars().next() else {
            return false;
        };
        self.faces.iter().any(|face| {
            FontRef::from_index(face.bytes(), face.index)
                .ok()
                .and_then(|font| font.cmap().ok())
                .and_then(|cmap| cmap.best_subtable())
                .and_then(|(_, _, map)| map.map_codepoint(base))
                .is_some_and(|id| id.to_u32() != 0)
        })
    }

    fn rasterize(&mut self, cluster: &str, font_size_px: f32) -> Option<RasterizedGlyph> {
        if !font_size_px.is_finite()
            || !(1.0..=MAX_EMOJI_PX).contains(&font_size_px)
            || !self.covers(cluster)
        {
            return None;
        }
        let fonts = self.fonts.as_mut()?;
        fonts.begin_pass(emoji_text_options(), ViewportKey::default());
        let galley = fonts.with_pixels_per_point(1.0).layout_no_wrap(
            cluster.to_owned(),
            FontId::proportional(font_size_px),
            Color32::WHITE,
        );
        let row = galley.rows.first()?;
        let mut visible = Vec::new();
        for glyph in &row.row.glyphs {
            if glyph.uv_rect.is_nothing() {
                continue;
            }
            if !glyph.is_color {
                return None;
            }
            visible.push(*glyph);
        }
        if visible.is_empty() {
            return None;
        }
        let atlas = fonts.texture_atlas().image();
        let advance_px = row.row.size.x;
        if let [glyph] = visible.as_slice() {
            let uv = glyph.uv_rect;
            let x = usize::from(uv.min[0]);
            let y = usize::from(uv.min[1]);
            let w = usize::from(uv.max[0].saturating_sub(uv.min[0]));
            let h = usize::from(uv.max[1].saturating_sub(uv.min[1]));
            if w == 0 || h == 0 || w > MAX_GLYPH_SIZE || h > MAX_GLYPH_SIZE {
                return None;
            }
            let image = atlas.region_by_pixels([x, y], [w, h]);
            let offset_px = uv.offset + vec2(glyph.pos.x, 0.0);
            return Some(RasterizedGlyph {
                bitmap: GlyphBitmap {
                    image,
                    offset_px,
                    is_color: true,
                },
                advance_px: advance_px.max(glyph.advance_width),
            });
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for glyph in &visible {
            let uv = glyph.uv_rect;
            let x0 = (glyph.pos.x + uv.offset.x).round() as i32;
            let y0 = uv.offset.y.round() as i32;
            let w = i32::from(uv.max[0].saturating_sub(uv.min[0]));
            let h = i32::from(uv.max[1].saturating_sub(uv.min[1]));
            if w <= 0 || h <= 0 {
                continue;
            }
            min_x = min_x.min(x0);
            min_y = min_y.min(y0);
            max_x = max_x.max(x0.saturating_add(w));
            max_y = max_y.max(y0.saturating_add(h));
        }
        let total_w = usize::try_from(max_x.checked_sub(min_x)?).ok()?;
        let total_h = usize::try_from(max_y.checked_sub(min_y)?).ok()?;
        if total_w == 0 || total_h == 0 || total_w > MAX_GLYPH_SIZE || total_h > MAX_GLYPH_SIZE {
            return None;
        }
        let mut image = ColorImage::new(
            [total_w, total_h],
            vec![Color32::TRANSPARENT; total_w * total_h],
        );
        for glyph in &visible {
            let uv = glyph.uv_rect;
            let dst_x0 = ((glyph.pos.x + uv.offset.x).round() as i32 - min_x) as usize;
            let dst_y0 = (uv.offset.y.round() as i32 - min_y) as usize;
            let src_x0 = usize::from(uv.min[0]);
            let src_y0 = usize::from(uv.min[1]);
            let w = usize::from(uv.max[0].saturating_sub(uv.min[0]));
            let h = usize::from(uv.max[1].saturating_sub(uv.min[1]));
            for dy in 0..h {
                for dx in 0..w {
                    let src = atlas[(src_x0 + dx, src_y0 + dy)];
                    let dst = &mut image[(dst_x0 + dx, dst_y0 + dy)];
                    *dst = blend_premultiplied(*dst, src);
                }
            }
        }
        Some(RasterizedGlyph {
            bitmap: GlyphBitmap {
                image,
                offset_px: vec2(min_x as f32, min_y as f32),
                is_color: true,
            },
            advance_px,
        })
    }
}

fn blend_premultiplied(dst: Color32, src: Color32) -> Color32 {
    if dst.a() == 0 {
        return src;
    }
    if src.a() == 0 {
        return dst;
    }
    let inv = 255 - u16::from(src.a());
    let channel = |s: u8, d: u8| (u16::from(s) + (u16::from(d) * inv + 127) / 255).min(255) as u8;
    Color32::from_rgba_premultiplied(
        channel(src.r(), dst.r()),
        channel(src.g(), dst.g()),
        channel(src.b(), dst.b()),
        channel(src.a(), dst.a()),
    )
}

fn has_color_table(bytes: &[u8], index: u32) -> bool {
    let Ok(face) = FontRef::from_index(bytes, index) else {
        return false;
    };
    face.colr().is_ok() || (face.cbdt().is_ok() && face.cblc().is_ok()) || face.sbix().is_ok()
}

fn discover_color_emoji_fonts(mut collection: Collection) -> Vec<FontData> {
    let mut source_cache = SourceCache::new(SourceCacheOptions::default());
    let mut query = collection.query(&mut source_cache);
    query.set_families([QueryFamily::Generic(GenericFamily::Emoji)]);
    let mut seen = Vec::new();
    let mut result = Vec::new();
    query.matches_with(|font| {
        if result.len() >= MAX_EMOJI_FACES {
            return QueryStatus::Stop;
        }
        let key = (font.blob.id(), font.index);
        if seen.contains(&key) || !has_color_table(font.blob.as_ref(), font.index) {
            return QueryStatus::Continue;
        }
        seen.push(key);
        let (blob, _) = font.blob.clone().into_raw_parts();
        result.push(FontData::from_blob(blob, font.index));
        QueryStatus::Continue
    });
    result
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

    #[test]
    fn wants_color_emoji_matches_uts51_presentation_rules() {
        for cluster in [
            "⚡",
            "✅",
            "❌",
            "✨",
            "⭐",
            "⚠\u{fe0f}",
            "❤\u{fe0f}",
            "🚀",
            "👩\u{200d}💻",
            "☝🏻",
            "🇳🇱",
            "1\u{fe0f}\u{20e3}",
            "#\u{fe0f}\u{20e3}",
            "*\u{fe0f}\u{20e3}",
        ] {
            assert!(wants_color_emoji(cluster), "{cluster:?}");
        }
        for cluster in [
            "",
            "a",
            "1",
            "#",
            "*",
            "⚠",
            "⚡\u{fe0e}",
            "😀\u{fe0e}",
            "1\u{fe0f}",
            "a\u{fe0f}",
            "♥",
            "✔",
            "©",
            "─",
            "⣿",
        ] {
            assert!(!wants_color_emoji(cluster), "{cluster:?}");
        }
    }

    #[test]
    fn emoji_discovery_rejects_monochrome_faces_and_handles_empty_collection() {
        let temp = crate::storage::tests::Temp::new();
        let bundled = FontDefinitions::default();
        std::fs::write(temp.0.join("hack.ttf"), bundled.font_data["Hack"].bytes()).unwrap();
        std::fs::write(temp.0.join("cantarell.otf"), CANTARELL_REGULAR).unwrap();

        assert!(!has_color_table(bundled.font_data["Hack"].bytes(), 0));
        assert!(!has_color_table(HACK_BOLD, 0));
        assert!(!has_color_table(CANTARELL_REGULAR, 0));
        assert!(!has_color_table(b"not a font", 0));

        let mut collection = Collection::new(fontique::CollectionOptions {
            system_fonts: false,
            shared: false,
        });
        collection.load_fonts_from_paths([&temp.0]);
        assert!(discover_color_emoji_fonts(collection).is_empty());

        let mut empty = EmojiEngine::new(Vec::new());
        assert!(!empty.covers("⚡"));
        assert!(empty.rasterize("⚡", 16.0).is_none());
        for bad_size in [0.0, -4.0, f32::NAN, f32::INFINITY, MAX_EMOJI_PX + 1.0] {
            assert!(empty.rasterize("⚡", bad_size).is_none());
        }
    }

    #[test]
    fn system_emoji_rasterizer_renders_bmp_and_vs16_in_color_across_ui_and_terminal() {
        let faces = discover_color_emoji_fonts(Collection::new(Default::default()));
        if faces.is_empty() {
            return;
        }
        let ctx = egui::Context::default();
        let custom = SystemFonts::load()
            .read("DejaVu Sans Mono")
            .ok()
            .map(|regular| (regular, None));
        ctx.set_fonts(definitions(custom));
        ctx.add_glyph_rasterizer(emoji_rasterizer_from_state(EmojiState::Ready(Box::new(
            EmojiEngine::new(faces),
        ))));

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                let font = FontId::new(16.0, family.clone());
                // Verify both orders of bare ⚠ and ⚠️ in the same family so
                // neither poisons epaint's per-char family cache.
                let sample =
                    "⚠ ⚠\u{fe0f} ⚠ ⚡ ⚡\u{fe0e} ✅ ❌ ✨ ⭐ 🚀 1\u{fe0f}\u{20e3} 1\u{fe0f}";
                let galley = painter.layout_no_wrap(sample.into(), font, Color32::WHITE);
                let visible: Vec<_> = galley.rows[0]
                    .row
                    .glyphs
                    .iter()
                    .filter(|g| g.chr != ' ' && !g.uv_rect.is_nothing())
                    .collect();
                let expected = [
                    ('⚠', false),
                    ('⚠', true),
                    ('⚠', false),
                    ('⚡', true),
                    ('⚡', false),
                    ('✅', true),
                    ('❌', true),
                    ('✨', true),
                    ('⭐', true),
                    ('🚀', true),
                    ('1', true),
                    ('1', false),
                ];
                assert_eq!(visible.len(), expected.len(), "{family:?}: {visible:?}");
                for (glyph, (ch, is_color)) in visible.iter().zip(expected) {
                    assert_eq!(
                        (glyph.chr, glyph.is_color),
                        (ch, is_color),
                        "{family:?} glyph {:?}",
                        glyph.chr
                    );
                }
            }
        });
        output.textures_delta.clear();
    }
}
