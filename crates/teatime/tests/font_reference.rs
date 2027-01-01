#![cfg(all(feature = "gui", target_os = "linux"))]

use std::{
    env,
    fs::File,
    io::{BufRead, BufReader, Cursor, Seek},
};

use image::{DynamicImage, ImageDecoder, RgbImage, codecs::png::PngDecoder};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct Reference {
    text: String,
    cell_width_px: u32,
    cell_height_px: u32,
    baseline_px: u32,
    font: Font,
    rgb8_sha256: String,
}

#[derive(Deserialize)]
struct Font {
    sha256: String,
    size_pt: u32,
    dpi: u32,
    size_26_6_px: u32,
}

fn reference() -> Reference {
    serde_json::from_str(include_str!("fixtures/fonts/terminator.json")).unwrap()
}

fn decode(png: impl BufRead + Seek) -> RgbImage {
    let decoder = PngDecoder::new(png).unwrap();
    assert_eq!(
        decoder.dimensions(),
        (396, 23),
        "expected a single unscaled row"
    );
    let image = DynamicImage::from_decoder(decoder).unwrap();
    match image {
        DynamicImage::ImageRgb8(rgb) => rgb,
        DynamicImage::ImageRgba8(ref rgba) if rgba.pixels().all(|pixel| pixel[3] == 255) => {
            image.into_rgb8()
        }
        _ => panic!("expected opaque 8-bit RGB or RGBA"),
    }
}

fn original() -> RgbImage {
    let image = decode(Cursor::new(include_bytes!("fixtures/fonts/terminator.png")));
    assert_eq!(
        format!("{:x}", Sha256::digest(image.as_raw())),
        reference().rgb8_sha256
    );
    image
}

fn differing_channels(expected: &RgbImage, actual: &RgbImage) -> usize {
    assert_eq!(expected.dimensions(), actual.dimensions());
    expected
        .as_raw()
        .iter()
        .zip(actual.as_raw())
        .filter(|(a, b)| a != b)
        .count()
}

#[test]
fn terminator_row_matches_study() {
    let row = reference();
    let image = original();
    assert_eq!(row.text, "## Dit is termeniator font rendering");
    assert_eq!(row.text.len() as u32 * row.cell_width_px, image.width());
    assert_eq!(row.cell_height_px, image.height());
    assert_eq!(row.baseline_px, 18);
    let font = row.font;
    assert_eq!((font.size_pt, font.dpi), (14, 96));
    assert_eq!(font.size_26_6_px, (font.size_pt * font.dpi * 64 + 36) / 72);
    assert_eq!(
        image.pixels().filter(|pixel| pixel.0 != [0; 3]).count(),
        2464
    );
}

#[test]
fn comparison_detects_one_channel_at_the_last_pixel() {
    let expected = original();
    let mut actual = expected.clone();
    assert_eq!(differing_channels(&expected, &actual), 0);
    *actual.as_mut().last_mut().unwrap() ^= 1;
    assert_eq!(differing_channels(&expected, &actual), 1);
}

#[test]
#[ignore = "requires TEATIME_REFERENCE_FONT and TEATIME_CAPTURE_PNG"]
fn compare_capture() {
    let mut font = File::open(env::var_os("TEATIME_REFERENCE_FONT").unwrap()).unwrap();
    let mut hash = Sha256::new();
    std::io::copy(&mut font, &mut hash).unwrap();
    assert_eq!(format!("{:x}", hash.finalize()), reference().font.sha256);
    let png = File::open(env::var_os("TEATIME_CAPTURE_PNG").unwrap()).unwrap();
    assert_eq!(
        differing_channels(&original(), &decode(BufReader::new(png))),
        0,
        "differing RGB channels"
    );
}
