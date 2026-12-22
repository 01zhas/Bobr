//! Whether bytes are an image which can be shown, checked before the memory for it is taken.

use std::io::Cursor;

use image::{ImageDecoder, ImageFormat, ImageReader, Limits};

/// The longest side and the decoded size the viewer accepts.
pub const MAX_SIDE: u32 = 16_384;
pub const MAX_DECODED: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotAnImage,
    TooLarge { width: u32, height: u32 },
    Damaged(String),
}

/// Reads the header, refuses a size over the limits and then decodes all of it once, so that a
/// damaged file is said to be damaged and not shown in part.
pub fn check(bytes: &[u8]) -> Result<Picture, Refusal> {
    let damaged = |error: image::ImageError| Refusal::Damaged(error.to_string());
    let format = image::guess_format(bytes).map_err(|_| Refusal::NotAnImage)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(damaged)?;
    let (width, height) = decoder.dimensions();
    if width > MAX_SIDE || height > MAX_SIDE || decoder.total_bytes() > MAX_DECODED {
        return Err(Refusal::TooLarge { width, height });
    }
    image::DynamicImage::from_decoder(decoder).map_err(damaged)?;
    Ok(Picture {
        format,
        width,
        height,
    })
}
