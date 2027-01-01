use super::*;
use display::Hint;

fn hack() -> Arc<FontData> {
    egui::FontDefinitions::default().font_data["Hack"].clone()
}

fn raster(font: &FontData, size: i32, mask: Mask, gamma: f32) -> Result<Raster, String> {
    Rasterizer {
        size,
        settings: Settings {
            mask,
            hint: Hint::Light,
        },
        gamma,
    }
    .raster(font, 10, "", false, false)
}

#[test]
fn coverage_modes_and_gamma_preserve_metrics() {
    let font = hack();
    let gray = raster(&font, 1195, Mask::Gray, 1.).unwrap();
    let darker = raster(&font, 1195, Mask::Gray, 0.8).unwrap();
    let rgb = raster(&font, 1195, Mask::Rgb, 1.).unwrap();
    let bgr = raster(&font, 1195, Mask::Bgr, 1.).unwrap();
    assert!(
        gray.image
            .pixels()
            .iter()
            .all(|p| p.r() == p.g() && p.g() == p.b())
    );
    assert!(rgb.image.pixels().iter().any(|p| p.r() != p.b()));
    for (a, b) in rgb.image.pixels().iter().zip(bgr.image.pixels()) {
        assert_eq!([a.r(), a.g(), a.b()], [b.b(), b.g(), b.r()]);
    }
    assert!(
        gray.image
            .pixels()
            .iter()
            .zip(darker.image.pixels())
            .any(|(a, b)| a.r() > 0 && b.r() > a.r())
    );
    for r in [&gray, &darker, &rgb, &bgr] {
        assert_eq!(
            (r.metrics.advance, r.metrics.ascent, r.metrics.descent),
            (
                gray.metrics.advance,
                gray.metrics.ascent,
                gray.metrics.descent
            )
        );
        let tile = (r.image.width() / 10) as i32;
        assert!(
            r.glyphs
                .iter()
                .all(|g| (1..=tile).contains(&g.width) && (1..=tile).contains(&g.height))
        );
    }
}

#[test]
fn raster_rejects_bad_faces_and_oversized_requests() {
    let font = hack();
    for size in [0, -1, MAX_EM * 64 + 1, i32::MAX] {
        assert!(raster(&font, size, Mask::Gray, 1.).is_err());
    }
    let mut bad = (*font).clone();
    bad.index = 1;
    assert!(raster(&bad, 1024, Mask::Rgb, 1.).is_err());
    assert!(raster(&FontData::from_static(b"bad"), 1024, Mask::Gray, 1.).is_err());
    let r = Rasterizer {
        size: 1024,
        settings: Settings::default(),
        gamma: 1.,
    };
    for text in [
        "",
        "abcdefghijklmnopq",
        &"X".repeat(MAX_TEXT + 1),
        "\u{10ffff}",
    ] {
        assert!(r.raster(&font, 4, text, false, false).is_err());
    }
}

fn key(scale: f32, mask: Mask) -> Key {
    Key {
        size: (16. * scale * 64.) as i32,
        height: (16. * scale * 1.3).round() as i32,
        settings: Settings {
            hint: Hint::Light,
            mask,
        },
    }
}

fn atlases() -> Atlases {
    Atlases {
        gamma: 1.,
        cache: Vec::new(),
    }
}

#[test]
fn atlas_reuse_tracks_font_hinting_and_display_with_bounded_eviction() {
    let ctx = egui::Context::default();
    let mut cache = atlases();
    let font = hack();
    let mut k = key(1., Mask::Rgb);
    let first = cache.get(&ctx, font.clone(), None, k).unwrap();
    assert!(Arc::ptr_eq(
        &first,
        &cache.get(&ctx, font.clone(), None, k).unwrap()
    ));
    for mask in [Mask::Gray, Mask::Bgr] {
        k.settings.mask = mask;
        let other = cache.get(&ctx, font.clone(), None, k).unwrap();
        assert_eq!(first.cell, other.cell);
        assert_ne!(first.texture.id(), other.texture.id());
    }
    for hint in [Hint::None, Hint::Light, Hint::Medium, Hint::Full] {
        k.settings.hint = hint;
        let other = cache.get(&ctx, font.clone(), None, k).unwrap();
        assert_eq!(other.rasterizer.settings.hint, hint);
        assert_eq!(cache.cache.len(), 2);
    }
    let a = cache.get(&ctx, font.clone(), None, k).unwrap();
    let b = cache.get(&ctx, Arc::new((*font).clone()), None, k).unwrap();
    assert_ne!(a.texture.id(), b.texture.id());
    assert_eq!(cache.cache.len(), 2);
}

fn check_ink(bytes: &[u8], rect: Rect) -> &[[u8; 28]] {
    let (instances, remainder) = bytes.as_chunks();
    assert!(remainder.is_empty());
    assert!(!instances.is_empty());
    for instance in instances {
        let at = |i: usize| f32::from_ne_bytes(instance[i..i + 4].try_into().unwrap());
        let ink = Rect::from_min_size(pos2(at(0), at(4)), vec2(at(16), at(20)));
        assert!(rect.contains_rect(ink), "{ink:?} in {rect:?}");
    }
    instances
}

#[test]
fn harfbuzz_preserves_cell_spans_through_scale_and_palette_changes() {
    let ctx = egui::Context::default();
    let mut cache = atlases();
    let font = hack();
    let defs = super::super::fonts::definitions(None);
    let bold = defs.font_data["terminal-bold"].clone();
    let mut output = ctx.run_pass(Default::default(), |ctx| {
        for scale in [1., 1.25, 1.5, 2., 1.] {
            for mask in [Mask::Gray, Mask::Rgb] {
                let k = key(scale, mask);
                let atlas = cache.get(ctx, font.clone(), Some(bold.clone()), k).unwrap();
                assert_eq!(atlas.cell.y, k.height as f32);
                for (text, bold, italic) in [
                    ("i", true, false),
                    ("i", false, true),
                    ("i", true, true),
                    ("e\u{301}", false, false),
                    ("x\u{301}", false, false),
                ] {
                    let rect =
                        Rect::from_min_size(pos2(7. * atlas.cell.x, 5. * atlas.cell.y), atlas.cell);
                    let mut positions = None;
                    for color in [Color32::WHITE, Color32::BLACK] {
                        let mut bytes = Vec::new();
                        assert!(
                            atlas.append(
                                ctx,
                                text,
                                rect,
                                Style {
                                    bold,
                                    italic,
                                    color
                                },
                                &mut bytes
                            ),
                            "{text} at {scale} {mask:?}"
                        );
                        let coords = check_ink(&bytes, rect)
                            .iter()
                            .flat_map(|b| &b[..24])
                            .copied()
                            .collect::<Vec<_>>();
                        assert_eq!(&coords, positions.get_or_insert(coords.clone()));
                    }
                }
                let composed = atlas
                    .shape(ctx, "e\u{301}", false, false, atlas.cell)
                    .unwrap();
                assert_eq!(composed.metrics.count, 1);
                let cluster = atlas
                    .shape(ctx, "x\u{301}", false, false, atlas.cell)
                    .unwrap();
                assert_eq!(cluster.metrics.count, 2);
                let mut bytes = Vec::new();
                let style = Style {
                    color: Color32::WHITE,
                    bold: false,
                    italic: false,
                };
                for text in [
                    "⚡",
                    "✅",
                    "❌",
                    "✨",
                    "⭐",
                    "⚠\u{fe0f}",
                    "🚀",
                    "👩\u{200d}💻",
                    "☝🏻",
                    "1\u{fe0f}\u{20e3}",
                    "\u{10ffff}",
                ] {
                    assert!(!atlas.append(
                        ctx,
                        text,
                        Rect::from_min_size(pos2(0., 0.), atlas.cell * vec2(2., 1.)),
                        style,
                        &mut bytes
                    ));
                }
                assert!(bytes.is_empty());
            }
        }
    });
    output.textures_delta.clear();
}

#[test]
#[ignore = "requires TEATIME_CJK_FONT with an outline face covering 界"]
fn wide_cluster_uses_a_fallback_face_without_moving_the_next_column() {
    let path = std::env::var_os("TEATIME_CJK_FONT").unwrap();
    let mut defs = egui::FontDefinitions::default();
    let font = defs.font_data["Hack"].clone();
    let fallback = FontData::from_owned(std::fs::read(path).unwrap());
    defs.font_data.insert("CJK".into(), Arc::new(fallback));
    defs.families
        .get_mut(&FontFamily::Monospace)
        .unwrap()
        .insert(1, "CJK".into());
    let ctx = egui::Context::default();
    ctx.set_fonts(defs);
    let mut cache = atlases();
    let mut output = ctx.run_pass(Default::default(), |ctx| {
        for scale in [1., 1.25, 1.5, 2.] {
            let atlas = cache
                .get(ctx, font.clone(), None, key(scale, Mask::Gray))
                .unwrap();
            assert!(
                atlas
                    .rasterizer
                    .raster(&font, 4, "界", false, false)
                    .is_err()
            );
            let style = Style {
                color: Color32::WHITE,
                bold: false,
                italic: false,
            };
            let mut bytes = Vec::new();
            let rect = Rect::from_min_size(pos2(7., 13.), atlas.cell * vec2(2., 1.));
            assert!(atlas.append(ctx, "界", rect, style, &mut bytes));
            check_ink(&bytes, rect);
            let next = Rect::from_min_size(rect.right_top(), atlas.cell);
            bytes.clear();
            assert!(atlas.append(ctx, "X", next, style, &mut bytes));
            check_ink(&bytes, next);
        }
    });
    output.textures_delta.clear();
}

#[test]
fn atlas_exhaustion_preserves_cached_masks_and_falls_back_atomically() {
    let ctx = egui::Context::default();
    let atlas = atlases()
        .get(&ctx, hack(), None, key(1., Mask::Gray))
        .unwrap();
    let style = Style {
        color: Color32::WHITE,
        bold: true,
        italic: false,
    };
    let rect = Rect::from_min_size(pos2(0., 0.), atlas.cell);
    let mut first = Vec::new();
    assert!(atlas.append(&ctx, "i", rect, style, &mut first));
    atlas.shaped.lock().unwrap().next = atlas.columns * atlas.columns;
    let mut bytes = Vec::new();
    assert!(!atlas.append(&ctx, "b", rect, style, &mut bytes));
    assert!(bytes.is_empty());
    assert!(atlas.append(&ctx, "i", rect, style, &mut bytes));
    assert_eq!(bytes, first);
}

#[test]
fn styled_ascii_reuses_tiles_without_consulting_the_cluster_map() {
    let ctx = egui::Context::default();
    let atlas = atlases()
        .get(&ctx, hack(), None, key(1., Mask::Gray))
        .unwrap();
    let rect = Rect::from_min_size(pos2(0., 0.), atlas.cell);
    let mut tiles = Vec::new();
    for (bold, italic) in [(true, false), (false, true), (true, true)] {
        let style = Style {
            bold,
            italic,
            color: Color32::WHITE,
        };
        let mut first = Vec::new();
        assert!(atlas.append(&ctx, "i", rect, style, &mut first));
        let tile = check_ink(&first, rect)[0][8..16].to_vec();
        assert!(!tiles.contains(&tile));
        tiles.push(tile);

        // A map miss would allocate another tile. The flat entry should
        // supply the original coordinates and accept the current color.
        let index = 2 * usize::from(bold) + usize::from(italic);
        atlas.shaped.lock().unwrap().entries[index].clear();
        let mut second = Vec::new();
        let style = Style {
            color: Color32::RED,
            ..style
        };
        assert!(atlas.append(&ctx, "i", rect, style, &mut second));
        assert_eq!(&first[..24], &second[..24]);
        assert_eq!(&second[24..], &Color32::RED.to_array());
    }
    assert_eq!(atlas.shaped.lock().unwrap().next, GLYPHS + 3);
}
