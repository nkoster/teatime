//! Opt-in Linux terminal renderer. Regular ASCII is preloaded. Shaped
//! clusters use the remaining slots, never overwriting an in-flight tile.
mod display;
mod gpu;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use display::{Display, Mask, Settings};
use eframe::{
    egui::{self, Color32, FontData, FontFamily, FontId, Rect, Vec2, pos2, vec2},
    glow,
};
use read_fonts::{FontRef, TableProvider};

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Glyph {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

#[repr(C)]
struct Request {
    size: i32,
    hint: i32,
    mask: i32,
    tile: i32,
    stride: i32,
    bold: i32,
    italic: i32,
}

#[repr(C)]
#[derive(Default)]
struct Metrics {
    advance: i32,
    ascent: i32,
    descent: i32,
    count: i32,
}

unsafe extern "C" {
    fn teatime_raster(
        font: *const u8,
        length: usize,
        index: u32,
        request: *const Request,
        text: *const u8,
        bytes: usize,
        metrics: *mut Metrics,
        glyphs: *mut Glyph,
        slots: usize,
        pixels: *mut u8,
        capacity: usize,
    ) -> i32;
}

const GLYPHS: usize = (b'~' - b'!' + 1) as usize;
const MAX_EM: i32 = 128;
pub(super) const MAX_TEXT: usize = 64;
const MAX_SIDE: usize = 2048;

struct Raster {
    glyphs: [Glyph; GLYPHS],
    image: egui::ColorImage,
    metrics: Metrics,
}

impl Raster {
    fn bounds(&self) -> Rect {
        let mut bounds = Rect::NOTHING;
        for g in &self.glyphs[..self.metrics.count as usize] {
            if g.width > 0 && g.height > 0 {
                bounds = bounds.union(Rect::from_min_size(
                    pos2(g.left as f32, -g.top as f32),
                    vec2(g.width as f32, g.height as f32),
                ));
            }
        }
        bounds
    }
}

#[derive(Clone, Copy)]
struct Rasterizer {
    size: i32,
    settings: Settings,
    gamma: f32,
}

impl Rasterizer {
    fn tile(self) -> usize {
        ((self.size * 3 + 127) / 128) as usize
    }

    fn raster(
        self,
        font: &FontData,
        columns: usize,
        text: &str,
        bold: bool,
        italic: bool,
    ) -> Result<Raster, String> {
        if !(1..=MAX_EM * 64).contains(&self.size)
            || text.len() > MAX_TEXT
            || !(4..=24).contains(&columns)
        {
            return Err("unsupported terminal raster dimensions".into());
        }
        let side = self.tile() * columns;
        if side > MAX_SIDE {
            return Err("terminal atlas exceeds texture limit".into());
        }
        let mut pixels = vec![0; side * side * 4];
        let mut glyphs = [Glyph::default(); GLYPHS];
        let mut metrics = Metrics::default();
        let request = Request {
            size: self.size,
            hint: self.settings.hint as i32,
            mask: self.settings.mask as i32,
            tile: self.tile() as i32,
            stride: side as i32,
            bold: i32::from(bold),
            italic: i32::from(italic),
        };
        // SAFETY: the C adapter borrows both slices only during this call.
        // It checks both capacities before writing the 94 preloaded glyphs
        // or at most 16 shaped glyphs, and validates every bitmap's extent.
        let error = unsafe {
            teatime_raster(
                font.bytes().as_ptr(),
                font.bytes().len(),
                font.index,
                &request,
                text.as_ptr(),
                text.len(),
                &mut metrics,
                glyphs.as_mut_ptr(),
                glyphs.len(),
                pixels.as_mut_ptr(),
                pixels.len(),
            )
        };
        if error != 0 {
            return Err(format!("FreeType raster error {error}"));
        }
        if self.gamma != 1.0 {
            let lut: [u8; 256] = std::array::from_fn(|i| {
                ((i as f32 / 255.0).powf(self.gamma) * 255.0).round() as u8
            });
            for value in &mut pixels {
                *value = lut[*value as usize];
            }
        }
        let image = egui::ColorImage::from_rgba_premultiplied([side, side], &pixels);
        Ok(Raster {
            glyphs,
            image,
            metrics,
        })
    }
}

struct Cluster {
    start: usize,
    glyphs: Vec<Glyph>,
    bounds: Rect,
}

// Even failed lookups have a fixed budget. Group by width and style so a
// cache hit can borrow the cell string without allocating a composite key.
struct Shaped {
    texture: egui::TextureHandle,
    next: usize,
    entries: [HashMap<String, Option<Arc<Cluster>>>; 8],
}

struct Atlas {
    texture: egui::TextureHandle,
    glyphs: [Glyph; GLYPHS],
    columns: usize,
    rasterizer: Rasterizer,
    cell: Vec2,
    baseline: f32,
    font: Arc<FontData>,
    bold: Option<Arc<FontData>>,
    shaped: Mutex<Shaped>,
    // Same tiles and miss budget as shaped. Hits need neither lock nor hash.
    styled: [[OnceLock<Option<Arc<Cluster>>>; GLYPHS]; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    size: i32,
    height: i32,
    settings: Settings,
}

struct Cached {
    font: Arc<FontData>,
    bold: Option<Arc<FontData>>,
    key: Key,
    atlas: Option<Arc<Atlas>>,
}

pub(super) struct Renderer {
    pipeline: Arc<gpu::Pipeline>,
    display: Display,
    atlases: Atlases,
}

struct Atlases {
    gamma: f32,
    cache: Vec<Cached>,
}

impl Renderer {
    pub(super) fn from_env(gl: &glow::Context) -> Option<Self> {
        let requested = match std::env::var("TEATIME_TEXT_RENDERER").ok()?.as_str() {
            "freetype" => Some(Mask::Gray),
            "freetype-auto" => None,
            "freetype-rgb" => Some(Mask::Rgb),
            "freetype-bgr" => Some(Mask::Bgr),
            _ => return None,
        };
        let gamma = std::env::var("TEATIME_TEXT_GAMMA")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|g| (0.5..=2.0).contains(g))
            .unwrap_or(1.0);
        let pipeline = gpu::Pipeline::new(gl)
            .inspect_err(|e| eprintln!("teatime: using egui for terminal text: {e}"))
            .ok()?;
        Some(Self {
            pipeline: Arc::new(pipeline),
            display: Display::new(requested),
            atlases: Atlases {
                gamma,
                cache: Vec::new(),
            },
        })
    }

    pub(super) fn destroy(self, gl: &glow::Context) {
        self.pipeline.destroy(gl);
    }

    pub(super) fn batch(
        &mut self,
        ctx: &egui::Context,
        size: f32,
        line_height: f32,
        opacity: f32,
    ) -> Option<Batch> {
        let (font, bold) = ctx.fonts(|fonts| {
            let defs = fonts.definitions();
            let first = |family| {
                defs.font_data
                    .get(defs.families.get(&family)?.first()?)
                    .cloned()
            };
            Some((
                first(FontFamily::Monospace)?,
                first(super::fonts::bold_id(size).family),
            ))
        })?;
        let scale = ctx.pixels_per_point();
        let em = size * scale;
        let key = Key {
            height: (em * line_height).round() as i32,
            size: (em * 64.).round() as i32,
            settings: self.display.settings(ctx, opacity),
        };
        let atlas = self.atlases.get(ctx, font, bold, key)?;
        Some(Batch {
            pipeline: self.pipeline.clone(),
            atlas,
            scale,
            bytes: Vec::new(),
        })
    }
}

impl Atlases {
    fn get(
        &mut self,
        ctx: &egui::Context,
        font: Arc<FontData>,
        bold: Option<Arc<FontData>>,
        key: Key,
    ) -> Option<Arc<Atlas>> {
        if let Some(hit) = self.cache.iter().find(|c| {
            Arc::ptr_eq(&font, &c.font)
                && key == c.key
                && match (&bold, &c.bold) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                }
        }) {
            return hit.atlas.clone();
        }
        // Keep at most two physical sizes across all panes and windows.
        // Cache failures too, so we don't retry a broken font on every frame.
        if self.cache.len() == 2 {
            self.cache.remove(0);
        }
        let atlas = self
            .load(ctx, font.clone(), bold.clone(), key)
            .inspect_err(|e| eprintln!("teatime: using egui for terminal text: {e}"))
            .ok()
            .map(Arc::new);
        self.cache.push(Cached {
            font,
            bold,
            key,
            atlas: atlas.clone(),
        });
        atlas
    }

    fn load(
        &self,
        ctx: &egui::Context,
        font: Arc<FontData>,
        bold: Option<Arc<FontData>>,
        key: Key,
    ) -> Result<Atlas, String> {
        let Key {
            size,
            height,
            settings,
        } = key;
        if !(1..=MAX_EM * 64).contains(&size) || height < 1 {
            return Err("unsupported physical font size".into());
        }
        let mut rasterizer = Rasterizer {
            size,
            settings,
            gamma: self.gamma,
        };
        let columns = (ctx.input(|i| i.max_texture_side).min(MAX_SIDE) / rasterizer.tile()).min(24);
        if columns < 10 {
            return Err("terminal atlas exceeds texture limit".into());
        }
        let r = match rasterizer.raster(&font, columns, "", false, false) {
            Err(_) if settings.mask != Mask::Gray => {
                rasterizer.settings.mask = Mask::Gray;
                rasterizer.raster(&font, columns, "", false, false)?
            }
            result => result?,
        };
        let Metrics {
            advance,
            ascent,
            descent,
            ..
        } = r.metrics;
        let tile = rasterizer.tile() as i32;
        if !(1..=tile).contains(&advance)
            || !(1..=tile).contains(&ascent)
            || !(0..=tile).contains(&descent)
        {
            return Err("invalid terminal metrics".into());
        }
        let baseline = ascent + (height - ascent - descent) / 2;
        let texture = ctx.load_texture("terminal coverage", r.image, egui::TextureOptions::NEAREST);
        Ok(Atlas {
            styled: std::array::from_fn(|_| std::array::from_fn(|_| OnceLock::new())),
            shaped: Mutex::new(Shaped {
                texture: texture.clone(),
                next: GLYPHS,
                entries: Default::default(),
            }),
            texture,
            glyphs: r.glyphs,
            rasterizer,
            columns,
            cell: vec2(advance as f32, height as f32),
            baseline: baseline as f32,
            font,
            bold,
        })
    }
}

fn origin(index: usize, columns: usize, tile: usize) -> [usize; 2] {
    [index % columns * tile, index / columns * tile]
}

impl Atlas {
    fn shape(
        &self,
        ctx: &egui::Context,
        text: &str,
        bold: bool,
        italic: bool,
        span: Vec2,
    ) -> Option<Raster> {
        let raster = |font: &FontData, synthetic| {
            if !font.tweak.coords.as_ref().is_empty() {
                return None;
            }
            let mut r = self.rasterizer;
            // LCD filtering can widen a glyph by two pixels. Retry without
            // the fringe, then fit oversized ink by rasterizing at a smaller em.
            for _ in 0..3 {
                let raster = r.raster(font, 4, text, synthetic, italic).ok()?;
                let bounds = raster.bounds();
                if !bounds.is_positive() {
                    return None;
                }
                let fit = (span / bounds.size()).min_elem();
                if fit >= 1. {
                    return Some(raster);
                }
                if r.settings.mask == Mask::Gray {
                    r.size = (r.size as f32 * fit).floor() as i32;
                }
                r.settings.mask = Mask::Gray;
            }
            None
        };
        if bold && let Some(face) = &self.bold {
            if !face.tweak.coords.as_ref().is_empty() {
                return None; // Keep egui's variable weight coordinates.
            }
            if let Some(r) = raster(face, false) {
                return Some(r);
            }
        }
        if let Some(r) = raster(&self.font, bold) {
            return Some(r);
        }
        // Ask the existing provider for a fallback. Only try a face that
        // covers the whole cell. Color bitmap fonts stay with egui.
        let fallback = ctx.fonts_mut(|fonts| {
            let id = FontId::monospace(self.rasterizer.size as f32 / 64.);
            if !fonts.has_glyphs(&id, text) {
                return None;
            }
            let defs = fonts.definitions();
            defs.families
                .get(&FontFamily::Monospace)?
                .iter()
                .skip(1)
                .filter_map(|name| defs.font_data.get(name).map(Arc::as_ref))
                .chain(
                    fonts
                        .discovered_fonts()
                        .iter()
                        .rev()
                        .take(32)
                        .map(|f| &f.data),
                )
                .find(|f| {
                    let Some(cmap) = FontRef::from_index(f.bytes(), f.index)
                        .ok()
                        .and_then(|face| face.cmap().ok())
                    else {
                        return false;
                    };
                    let Some((_, _, map)) = cmap.best_subtable() else {
                        return false;
                    };
                    text.chars()
                        .all(|c| map.map_codepoint(c).is_some_and(|id| id.to_u32() != 0))
                })
                .cloned()
        })?;
        raster(&fallback, bold)
    }

    fn insert(&self, cache: &mut Shaped, raster: Raster) -> Option<Cluster> {
        let count = raster.metrics.count as usize;
        if cache.next + count > self.columns * self.columns {
            return None;
        }
        let glyphs = raster.glyphs[..count].to_vec();
        let bounds = raster.bounds();
        if !bounds.is_positive() {
            return None;
        }
        let start = cache.next;
        let tile = self.rasterizer.tile();
        for (i, g) in glyphs.iter().enumerate() {
            if g.width == 0 || g.height == 0 {
                continue;
            }
            let image = raster.image.region_by_pixels(
                origin(i, 4, raster.image.width() / 4),
                [g.width as usize, g.height as usize],
            );
            cache.texture.set_partial(
                origin(start + i, self.columns, tile),
                image,
                egui::TextureOptions::NEAREST,
            );
        }
        cache.next += count;
        Some(Cluster {
            start,
            glyphs,
            bounds,
        })
    }

    fn append(
        &self,
        ctx: &egui::Context,
        text: &str,
        rect: Rect,
        style: Style,
        bytes: &mut Vec<u8>,
    ) -> bool {
        let Style {
            bold,
            italic,
            color,
        } = style;
        if !bold
            && !italic
            && let [ch @ b'!'..=b'~'] = text.as_bytes()
        {
            let i = (ch - b'!') as usize;
            let g = self.glyphs[i];
            if g.width == 0 || g.height == 0 {
                return false;
            }
            self.emit(bytes, i, g, rect.min + vec2(0., self.baseline), rect, color);
            return true;
        }
        if text.is_empty()
            || text.len() > MAX_TEXT
            || text.contains(['\u{200d}', '\u{fe0f}'])
            || super::fonts::wants_color_emoji(text)
        {
            return false;
        }
        let index = 4 * usize::from(rect.width() > self.cell.x)
            + 2 * usize::from(bold)
            + usize::from(italic);
        let lookup = || {
            let mut cache = self.shaped.lock().ok()?;
            if let Some(hit) = cache.entries[index].get(text) {
                return hit.clone();
            }
            if cache.next >= self.columns * self.columns || cache.entries[index].len() >= 512 {
                return None;
            }
            let cluster = self
                .shape(ctx, text, bold, italic, rect.size())
                .and_then(|r| self.insert(&mut cache, r))
                .map(Arc::new);
            cache.entries[index].insert(text.to_owned(), cluster.clone());
            cluster
        };
        let shaped;
        let cluster = if (1..=3).contains(&index)
            && let [ch @ b'!'..=b'~'] = text.as_bytes()
        {
            self.styled[index - 1][(ch - b'!') as usize].get_or_init(lookup)
        } else {
            shaped = lookup();
            &shaped
        };
        let Some(cluster) = cluster else {
            return false;
        };
        let bounds = cluster.bounds;
        if bounds.width() > rect.width() || bounds.height() > rect.height() {
            return false;
        }
        let mut pen = rect.min + vec2(0., self.baseline);
        pen.x = pen
            .x
            .clamp(rect.left() - bounds.left(), rect.right() - bounds.right());
        pen.y = pen
            .y
            .clamp(rect.top() - bounds.top(), rect.bottom() - bounds.bottom());
        for (i, g) in cluster.glyphs.iter().enumerate() {
            self.emit(bytes, cluster.start + i, *g, pen, rect, color);
        }
        true
    }

    fn emit(
        &self,
        bytes: &mut Vec<u8>,
        i: usize,
        g: Glyph,
        pen: egui::Pos2,
        rect: Rect,
        color: Color32,
    ) {
        let [u, v] = origin(i, self.columns, self.rasterizer.tile());
        let top_left = pen + vec2(g.left as f32, -g.top as f32);
        let clipped = rect.intersect(Rect::from_min_size(
            top_left,
            vec2(g.width as f32, g.height as f32),
        ));
        if !clipped.is_positive() {
            return;
        }
        let offset = clipped.min - top_left;
        for value in [
            clipped.left(),
            clipped.top(),
            u as f32 + offset.x,
            v as f32 + offset.y,
            clipped.width(),
            clipped.height(),
        ] {
            bytes.extend(value.to_ne_bytes());
        }
        bytes.extend(color.to_array());
    }
}

#[derive(Clone, Copy)]
pub(super) struct Style {
    pub color: Color32,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone)]
pub(super) struct Batch {
    pipeline: Arc<gpu::Pipeline>,
    atlas: Arc<Atlas>,
    scale: f32,
    bytes: Vec<u8>,
}

impl Batch {
    pub(super) fn cell_pixels(&self) -> Vec2 {
        self.atlas.cell
    }

    pub(super) fn push(
        &mut self,
        ctx: &egui::Context,
        text: &str,
        rect: Rect,
        style: Style,
    ) -> bool {
        self.atlas.append(
            ctx,
            text,
            (rect * self.scale).round(),
            style,
            &mut self.bytes,
        )
    }

    pub(super) fn texture_id(&self) -> egui::TextureId {
        self.atlas.texture.id()
    }

    pub(super) fn take_instances(&mut self) -> Option<Arc<Vec<u8>>> {
        (!self.bytes.is_empty()).then(|| Arc::new(std::mem::take(&mut self.bytes)))
    }

    pub(super) fn paint(&self, painter: &egui::Painter, instances: Arc<Vec<u8>>) {
        self.pipeline
            .paint(painter, self.atlas.texture.clone(), instances);
    }
}

#[cfg(test)]
mod tests;
