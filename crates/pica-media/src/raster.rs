//! Raster formats and decoding limits shared by image import and preview.

use std::io::{self, Cursor};

use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbaImage};

/// Maximum width or height accepted by the raster decoder.
pub const MAX_RASTER_DIMENSION: u32 = 8_192;
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

// The first extension of each format is the one used for stored images.
const FORMATS: &[(ImageFormat, &[&str])] = &[
    (ImageFormat::Png, &["png"]),
    (ImageFormat::Jpeg, &["jpg", "jpeg"]),
    (ImageFormat::Gif, &["gif"]),
    (ImageFormat::WebP, &["webp"]),
    (ImageFormat::Bmp, &["bmp"]),
];

/// Whether an extension names one of the supported raster formats.
/// Used for picker filtering. Decoding checks the actual file content.
#[must_use]
pub fn is_raster_extension(extension: &str) -> bool {
    FORMATS.iter().any(|(_, extensions)| {
        extensions
            .iter()
            .any(|name| extension.eq_ignore_ascii_case(name))
    })
}

/// A decoded raster and its detected format's canonical extension.
pub struct RasterImage {
    image: DynamicImage,
    extension: &'static str,
}

impl RasterImage {
    /// The decoded width and height in pixels.
    #[must_use]
    pub fn dimensions(&self) -> (u32, u32) {
        (self.image.width(), self.image.height())
    }

    /// The preferred filename extension for the detected format.
    #[must_use]
    pub fn extension(&self) -> &'static str {
        self.extension
    }

    /// Pixels in straight RGBA, with 8 bits per channel.
    #[must_use]
    pub fn into_rgba8(self) -> RgbaImage {
        self.image.into_rgba8()
    }

    /// Pixels sized to fit a display bound while retaining aspect ratio.
    /// Source pixels already within the bound are moved without resampling.
    #[must_use]
    pub fn into_thumbnail(self, max_width: u32, max_height: u32) -> RgbaImage {
        let (max_width, max_height) = (max_width.max(1), max_height.max(1));
        let (width, height) = self.dimensions();
        if width <= max_width && height <= max_height {
            self.into_rgba8()
        } else {
            self.image.thumbnail(max_width, max_height).into_rgba8()
        }
    }
}

/// Why an image could not be decoded as a supported raster format.
#[derive(Debug, thiserror::Error)]
pub enum RasterDecodeError {
    /// Reading the format signature failed.
    #[error("cannot read image: {0}")]
    Read(#[source] io::Error),
    /// The signature does not match an enabled raster format.
    #[error("unsupported image format")]
    Unsupported,
    /// The image violates decoder limits or has invalid data.
    #[error("cannot decode image: {0}")]
    Decode(String),
    /// A zero-sized image has no useful layout.
    #[error("image has zero width or height")]
    Empty,
}

/// Decodes a supported raster with dimension, allocation, and pixel limits.
/// The caller is responsible for limiting the encoded bytes it reads.
///
/// # Errors
///
/// Returns a format or decoder error if the data cannot be accepted.
pub fn decode_raster(bytes: &[u8]) -> Result<RasterImage, RasterDecodeError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(RasterDecodeError::Read)?;
    let format = reader.format().ok_or(RasterDecodeError::Unsupported)?;
    let extension = FORMATS
        .iter()
        .find_map(|(known, extensions)| (*known == format).then(|| extensions[0]))
        .ok_or(RasterDecodeError::Unsupported)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_RASTER_DIMENSION);
    limits.max_image_height = Some(MAX_RASTER_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|error| RasterDecodeError::Decode(error.to_string()))?;
    let raster = RasterImage { image, extension };
    let (width, height) = raster.dimensions();
    if width == 0 || height == 0 {
        return Err(RasterDecodeError::Empty);
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(RasterDecodeError::Decode("pixel limit exceeded".into()));
    }
    Ok(raster)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_listed_format_decodes_and_has_a_canonical_extension() {
        let source = DynamicImage::ImageRgb8(image::RgbImage::new(2, 3));
        for &(format, extensions) in FORMATS {
            let mut encoded = Cursor::new(Vec::new());
            source
                .write_to(&mut encoded, format)
                .expect("encode fixture");
            let result = decode_raster(encoded.get_ref()).expect("decode fixture");
            assert_eq!(result.extension(), extensions[0]);
            assert_eq!(result.dimensions(), (2, 3));
            assert_eq!(result.into_rgba8().dimensions(), (2, 3));
        }
    }

    #[test]
    fn unlisted_formats_are_outside_the_raster_contract() {
        assert!(matches!(
            decode_raster(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            Err(RasterDecodeError::Unsupported)
        ));
    }
}
