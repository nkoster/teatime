//! Opt-in Linux terminal renderer. A fixed alphabet bounds both raster work
//! and GPU storage. Other cells keep their existing egui layout and fallback.
mod gpu;

use std::sync::Arc;

use eframe::{
    egui::{self, Color32, FontData, FontFamily, Pos2, Vec2, vec2},
    glow,
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Glyph {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

unsafe extern "C" {
    fn teatime_raster(
        font: *const u8,
        length: usize,
        index: u32,
        size: i32,
        lcd: i32,
        tile: i32,
        stride: i32,
        advance: *mut i32,
        ascent: *mut i32,
        descent: *mut i32,
        glyphs: *mut Glyph,
        pixels: *mut u8,
        capacity: usize,
    ) -> i32;
}

const GLYPHS: usize = (b'~' - b'!' + 1) as usize;
const MAX_EM: i32 = 128;

struct Raster {
    glyphs: [Glyph; GLYPHS],
    image: egui::ColorImage,
    tile: i32,
    width: i32,
    ascent: i32,
    descent: i32,
}

fn raster(font: &FontData, size: i32, lcd: bool, gamma: f32) -> Result<Raster, String> {
    if !(1..=MAX_EM * 64).contains(&size) {
        return Err("unsupported physical font size".into());
    }
    let tile = (size * 3 + 127) / 128;
    let side = (tile * 10) as usize;
    let mut pixels = vec![0; side * side * 4];
    let mut glyphs = [Glyph::default(); GLYPHS];
    let (mut width, mut ascent, mut descent) = (0, 0, 0);
    // SAFETY: the shim reads only this borrowed font and writes at most 94
    // metrics and 10 x 10 RGBA tiles. It retains no pointers after returning.
    let error = unsafe {
        teatime_raster(
            font.bytes().as_ptr(),
            font.bytes().len(),
            font.index,
            size,
            i32::from(lcd),
            tile,
            side as i32,
            &mut width,
            &mut ascent,
            &mut descent,
            glyphs.as_mut_ptr(),
            pixels.as_mut_ptr(),
            pixels.len(),
        )
    };
    if error != 0 {
        return Err(format!("FreeType raster error {error}"));
    }
    if !(1..=tile).contains(&width)
        || !(1..=tile).contains(&ascent)
        || !(0..=tile).contains(&descent)
    {
        return Err("invalid terminal metrics".into());
    }
    if gamma != 1.0 {
        let lut: [u8; 256] =
            std::array::from_fn(|i| ((i as f32 / 255.0).powf(gamma) * 255.0).round() as u8);
        for value in &mut pixels {
            *value = lut[*value as usize];
        }
    }
    let image = egui::ColorImage::from_rgba_premultiplied([side, side], &pixels);
    Ok(Raster {
        glyphs,
        image,
        tile,
        width,
        ascent,
        descent,
    })
}

struct Atlas {
    texture: egui::TextureHandle,
    glyphs: [Glyph; GLYPHS],
    tile: i32,
    cell: Vec2,
    baseline: f32,
}

struct Cached {
    font: Arc<FontData>,
    size: i32,
    height: i32,
    lcd: bool,
    atlas: Option<Arc<Atlas>>,
}

pub(super) struct Renderer {
    pipeline: gpu::Pipeline,
    atlases: Atlases,
}

struct Atlases {
    lcd: bool,
    gamma: f32,
    cache: Vec<Cached>,
}

impl Renderer {
    pub(super) fn from_env(gl: &glow::Context) -> Option<Self> {
        let lcd = match std::env::var("TEATIME_TEXT_RENDERER").ok()?.as_str() {
            "freetype" => false,
            "freetype-rgb" => true,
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
            pipeline,
            atlases: Atlases {
                lcd,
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
        let font = ctx.fonts(|fonts| {
            let defs = fonts.definitions();
            let name = defs.families.get(&FontFamily::Monospace)?.first()?;
            defs.font_data.get(name).cloned()
        })?;
        let scale = ctx.pixels_per_point();
        let atlas = self
            .atlases
            .get(ctx, font, size * scale, line_height, opacity)?;
        Some(Batch {
            pipeline: self.pipeline,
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
        em: f32,
        line_height: f32,
        opacity: f32,
    ) -> Option<Arc<Atlas>> {
        let height = (em * line_height).round() as i32;
        let size = (em * 64.).round() as i32;
        let lcd = self.lcd && opacity == 1.0;
        if let Some(hit) = self.cache.iter().find(|c| {
            Arc::ptr_eq(&font, &c.font) && (size, height, lcd) == (c.size, c.height, c.lcd)
        }) {
            return hit.atlas.clone();
        }
        // Keep at most two physical sizes across all panes and windows.
        // Cache failures too, so we don't retry a broken font on every frame.
        if self.cache.len() == 2 {
            self.cache.remove(0);
        }
        let atlas = self
            .load(ctx, &font, size, height, lcd)
            .inspect_err(|e| eprintln!("teatime: using egui for terminal text: {e}"))
            .ok()
            .map(Arc::new);
        self.cache.push(Cached {
            font,
            size,
            height,
            lcd,
            atlas: atlas.clone(),
        });
        atlas
    }

    fn load(
        &self,
        ctx: &egui::Context,
        font: &FontData,
        size: i32,
        height: i32,
        lcd: bool,
    ) -> Result<Atlas, String> {
        let r = match raster(font, size, lcd, self.gamma) {
            Err(_) if lcd => raster(font, size, false, self.gamma)?,
            result => result?,
        };
        if r.image.width() > ctx.input(|i| i.max_texture_side) {
            return Err("terminal atlas exceeds texture limit".into());
        }
        let baseline = r.ascent + (height - r.ascent - r.descent) / 2;
        let texture = ctx.load_texture("terminal coverage", r.image, egui::TextureOptions::NEAREST);
        Ok(Atlas {
            texture,
            glyphs: r.glyphs,
            tile: r.tile,
            cell: vec2(r.width as f32, height as f32),
            baseline: baseline as f32,
        })
    }
}

#[derive(Clone)]
pub(super) struct Batch {
    pipeline: gpu::Pipeline,
    atlas: Arc<Atlas>,
    scale: f32,
    bytes: Vec<u8>,
}

impl Batch {
    pub(super) fn cell_pixels(&self) -> Vec2 {
        self.atlas.cell
    }

    pub(super) fn push(&mut self, text: &str, pos: Pos2, color: Color32) -> bool {
        let [ch @ b'!'..=b'~'] = text.as_bytes() else {
            return false;
        };
        let i = (ch - b'!') as i32;
        let g = self.atlas.glyphs[i as usize];
        if g.width == 0 || g.height == 0 {
            return false;
        }
        let x = (pos.x * self.scale).round() + g.left as f32;
        let y = (pos.y * self.scale).round() + self.atlas.baseline - g.top as f32;
        let tile = self.atlas.tile;
        for value in [
            x,
            y,
            (i % 10 * tile) as f32,
            (i / 10 * tile) as f32,
            g.width as f32,
            g.height as f32,
        ] {
            self.bytes.extend(value.to_ne_bytes());
        }
        self.bytes.extend(color.to_array());
        true
    }

    pub(super) fn flush(&mut self, painter: &egui::Painter) {
        if !self.bytes.is_empty() {
            self.pipeline.paint(
                painter,
                self.atlas.texture.clone(),
                std::mem::take(&mut self.bytes),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hack() -> Arc<FontData> {
        egui::FontDefinitions::default().font_data["Hack"].clone()
    }

    #[test]
    fn coverage_modes_and_gamma_preserve_metrics() {
        let font = hack();
        let gray = raster(&font, 1195, false, 1.).unwrap();
        let darker = raster(&font, 1195, false, 0.8).unwrap();
        let rgb = raster(&font, 1195, true, 1.).unwrap();
        assert!(
            gray.image
                .pixels()
                .iter()
                .all(|p| p.r() == p.g() && p.g() == p.b())
        );
        assert!(
            rgb.image
                .pixels()
                .iter()
                .any(|p| p.r() != p.g() || p.g() != p.b())
        );
        assert!(
            gray.image
                .pixels()
                .iter()
                .zip(darker.image.pixels())
                .any(|(a, b)| a.r() > 0 && b.r() > a.r())
        );
        for r in [&gray, &darker, &rgb] {
            assert_eq!(
                (r.width, r.ascent, r.descent),
                (gray.width, gray.ascent, gray.descent)
            );
            assert!(
                r.glyphs
                    .iter()
                    .all(|g| (1..=r.tile).contains(&g.width) && (1..=r.tile).contains(&g.height))
            );
        }
    }

    #[test]
    fn raster_rejects_bad_faces_and_oversized_requests() {
        let font = hack();
        for size in [0, -1, MAX_EM * 64 + 1, i32::MAX] {
            assert!(raster(&font, size, false, 1.).is_err());
        }
        let mut bad = (*font).clone();
        bad.index = 1;
        assert!(raster(&bad, 1024, true, 1.).is_err());
        assert!(raster(&FontData::from_static(b"bad"), 1024, false, 1.).is_err());
    }

    #[test]
    fn atlas_reuse_tracks_scale_font_and_opacity_with_bounded_eviction() {
        let ctx = egui::Context::default();
        let mut atlases = Atlases {
            lcd: true,
            gamma: 1.,
            cache: Vec::new(),
        };
        let face = hack();
        let first = atlases.get(&ctx, face.clone(), 16., 1.3, 1.).unwrap();
        let again = atlases.get(&ctx, face.clone(), 16., 1.3, 1.).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        let glass = atlases.get(&ctx, face.clone(), 16., 1.3, 0.88).unwrap();
        assert!(!atlases.cache[1].lcd);
        assert_ne!(first.texture.id(), glass.texture.id());
        assert_eq!(first.cell, glass.cell);
        let scaled = atlases.get(&ctx, face.clone(), 20., 1.3, 1.).unwrap();
        assert_eq!(scaled.cell.y, 26.);
        assert_ne!(first.texture.id(), scaled.texture.id());
        assert_eq!(atlases.cache.len(), 2);
        assert!(Arc::ptr_eq(
            &glass,
            atlases.cache[0].atlas.as_ref().unwrap()
        ));
        let other = atlases
            .get(&ctx, Arc::new((*face).clone()), 20., 1.3, 1.)
            .unwrap();
        assert_ne!(scaled.texture.id(), other.texture.id());
        assert_eq!(atlases.cache.len(), 2);
    }
}
