//! Bounded still-image validation for imports.

use std::io::Cursor;

use image::{ImageFormat, ImageReader, Limits};

use super::AssetError;

/// Maximum width or height accepted from an image decoder.
pub const MAX_ASSET_DIMENSION: u32 = 8_192;
/// Maximum decoded allocation made while validating an imported image.
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum number of pixels in an imported image.
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

/// The image formats an import accepts, each with the file extensions that
/// name it; the first is the one stored files get.
pub(super) const IMPORTABLE_IMAGES: [(ImageFormat, &[&str]); 5] = [
    (ImageFormat::Png, &["png"]),
    (ImageFormat::Jpeg, &["jpg", "jpeg"]),
    (ImageFormat::Gif, &["gif"]),
    (ImageFormat::WebP, &["webp"]),
    (ImageFormat::Bmp, &["bmp"]),
];

pub(super) fn validate_image(bytes: &[u8]) -> Result<(ImageFormat, u32, u32), AssetError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| AssetError::UnsupportedFormat)?;
    let format = reader
        .format()
        .filter(|format| IMPORTABLE_IMAGES.iter().any(|(known, _)| known == format))
        .ok_or(AssetError::UnsupportedFormat)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_ASSET_DIMENSION);
    limits.max_image_height = Some(MAX_ASSET_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| AssetError::Decode(error.to_string()))?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return Err(AssetError::Empty);
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(AssetError::Decode("pixel limit exceeded".into()));
    }
    Ok((format, width, height))
}
