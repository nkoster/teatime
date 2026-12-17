use std::{
    collections::BTreeSet,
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
use fontdb::{Style, Weight};

const MAX_FONT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const HACK_BOLD: &[u8] = include_bytes!("../../fonts/Hack-Bold.ttf");
const TERMINAL_BOLD: &str = "terminal-bold";

pub(super) fn bold_id(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(TERMINAL_BOLD.into()))
}

pub(super) fn definitions(custom: Option<(FontData, Option<FontData>)>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    if let Some(bundled_sans) = fonts.font_data.get("Ubuntu-Light") {
        let mut ui_sans = bundled_sans.as_ref().clone();
        // Fit vertical stems to the pixel grid for small UI labels.
        ui_sans.tweak.hinting_target = HintingTarget::Smooth(SmoothHinting {
            preserve_linear_metrics: false,
            ..SmoothHinting::default()
        });
        let name = "ui-sans".to_owned();
        fonts.font_data.insert(name.clone(), Arc::new(ui_sans));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, name);
    }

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
    let weight = f32::from(Weight::BOLD.0).min(axis.range.max);
    if !axis.range.contains(axis.default)
        || weight <= axis.default
        || weight < f32::from(Weight::SEMIBOLD.0)
    {
        return None;
    }
    let mut bold = regular.clone();
    bold.tweak.coords.push(b"wght", weight);
    Some(bold)
}

pub(super) struct SystemFonts {
    database: fontdb::Database,
    pub(super) families: Vec<String>,
}

impl SystemFonts {
    pub(super) fn load() -> Self {
        let mut database = fontdb::Database::new();
        database.load_system_fonts();
        Self::from_database(database)
    }

    pub(super) fn from_database(mut database: fontdb::Database) -> Self {
        let unsupported = database
            .faces()
            .filter(|face| {
                let fontdb::Source::File(path) = &face.source else {
                    return true;
                };
                !face.monospaced
                    || !path.is_absolute()
                    || !path
                        .metadata()
                        .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_FONT_FILE_BYTES)
            })
            .map(|face| face.id)
            .collect::<Vec<_>>();
        for id in unsupported {
            database.remove_face(id);
        }

        let mut families = database
            .faces()
            .filter_map(|face| face.families.first())
            .map(|(name, _)| name)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        families.sort_by_cached_key(|family| family.to_lowercase());

        Self { database, families }
    }

    pub(super) fn read(&self, family: &str) -> io::Result<egui::FontData> {
        let id = self.database.query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            ..Default::default()
        });
        match id.and_then(|id| self.database.face_source(id)) {
            Some((fontdb::Source::File(path), index)) => read_font(&path, index),
            _ => Err(io::Error::other(format!(
                "No supported font found for {family}."
            ))),
        }
    }

    pub(super) fn static_bold(&self, regular: &FontData) -> Option<FontData> {
        use ttf_parser::name_id::{FAMILY, TYPOGRAPHIC_FAMILY};

        let face = ttf_parser::Face::parse(regular.bytes(), regular.index).ok()?;
        let style = if face.is_oblique() {
            Style::Oblique
        } else if face.is_italic() {
            Style::Italic
        } else {
            Style::Normal
        };
        let names: Vec<_> = face
            .names()
            .into_iter()
            .filter(|name| matches!(name.name_id, TYPOGRAPHIC_FAMILY | FAMILY))
            .filter_map(|name| name.to_string())
            .collect();
        let width = face.width().to_number();
        let weight = face.weight().to_number();
        let candidate = self
            .database
            .faces()
            .filter(|candidate| {
                candidate.style == style
                    && candidate.stretch.to_number() == width
                    && candidate.weight >= Weight::SEMIBOLD
                    && candidate.weight.0 > weight
                    && candidate
                        .families
                        .iter()
                        .any(|(name, _)| names.contains(name))
            })
            .min_by_key(|candidate| candidate.weight.0.abs_diff(Weight::BOLD.0))?;
        let fontdb::Source::File(path) = &candidate.source else {
            return None;
        };
        read_font(path, candidate.index).ok()
    }
}

pub(super) fn read_font(path: &Path, index: u32) -> io::Result<egui::FontData> {
    if !path.is_absolute() {
        return Err(io::Error::other("enter an absolute font path"));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("font must be a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FONT_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FONT_FILE_BYTES {
        return Err(io::Error::other("font file exceeds 16 MiB"));
    }
    let font = ttf_parser::Face::parse(&bytes, index)
        .map_err(|error| io::Error::other(error.to_string()))?;
    if !font.is_monospaced() {
        return Err(io::Error::other("choose a monospaced font"));
    }
    Ok(egui::FontData::from_blob(Arc::new(bytes), index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_selection_uses_a_heavier_face_from_the_same_family() {
        let temp = crate::storage::tests::Temp::new();
        let regular = FontDefinitions::default().font_data["Hack"].clone();
        let regular_path = temp.0.join("regular.ttf");
        let bold_path = temp.0.join("bold.ttf");
        std::fs::write(&regular_path, regular.bytes()).unwrap();
        std::fs::write(&bold_path, HACK_BOLD).unwrap();
        let mut database = fontdb::Database::new();
        database.load_font_file(&regular_path).unwrap();

        let regular_only = SystemFonts::from_database(database.clone());
        assert!(regular_only.static_bold(&regular).is_none());
        database.load_font_file(&bold_path).unwrap();
        let fonts = SystemFonts::from_database(database);
        let selected = fonts.static_bold(&regular).unwrap();
        assert_eq!(selected.bytes(), HACK_BOLD);
        assert_eq!(fonts.read("Hack").unwrap().bytes(), regular.bytes());
    }
}
