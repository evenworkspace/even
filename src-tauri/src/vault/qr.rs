//! Read a QR code picture (two-step setup) without help from the system.
//! macOS uses Core Image instead.

use zeroize::Zeroizing;

/// The text of the first QR code in a PNG, JPEG or WebP picture.
pub fn decode(bytes: &[u8]) -> Option<Zeroizing<String>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    // A tiny file can claim to be an enormous picture.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    // See-through parts count as white, as they look on screen.
    let mut rgba = img.to_rgba8();
    for p in rgba.pixels_mut() {
        let a = p.0[3] as u32;
        for c in 0..3 {
            p.0[c] = ((p.0[c] as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    let gray = image::DynamicImage::ImageRgba8(rgba).to_luma8();
    // As it is, then with light and dark swapped (dark mode screenshots), then
    // smaller (a photo of a screen has too much detail).
    let mut inverted = gray.clone();
    image::imageops::invert(&mut inverted);
    let half = image::imageops::resize(&gray, (gray.width() / 2).max(1), (gray.height() / 2).max(1), image::imageops::FilterType::Triangle);
    for g in [gray, inverted, half] {
        let mut p = rqrr::PreparedImage::prepare(g);
        for grid in p.detect_grids() {
            if let Ok((_, text)) = grid.decode() {
                if !text.is_empty() {
                    return Some(Zeroizing::new(text));
                }
            }
        }
    }
    None
}
