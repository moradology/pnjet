#![doc = include_str!("../README.md")]

use std::fmt;
use std::io::Read;

pub mod decode;
pub mod encode;

pub use decode::{decode_png_image, decode_png_rgba, dimensions};
pub use encode::{
    empty_transparent_png, encode_filtered_png, encode_filtered_png_depth,
    encode_filtered_png_depth_into, encode_filtered_png_from_scratch, encode_filtered_png_into,
    encode_indexed_png, encode_indexed_png_from_scratch, encode_indexed_png_into,
    filter_sub_ga_row, filter_sub_rgb_row, filter_sub_rgba_row, filter_sub_u8_row,
    prepare_png_scratch,
};

/// Default upper bound (256 MiB) on decoded PNG buffers.
pub const MAX_DECODED_BYTES: usize = 256 * 1024 * 1024;

/// Maximum PNG chunk payload length per ISO/IEC 15948 §5.3 (`2^31 - 1`).
pub(crate) const MAX_PNG_CHUNK_LEN: usize = 0x7FFF_FFFF;

/// Decoded 8-bit interleaved image buffer returned by [`decode_png_image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Output channel count: `1` (Gray), `3` (RGB), or `4` (RGBA). Never `2`:
    /// GrayAlpha input expands to RGBA, and any input with effective `tRNS`
    /// transparency (Gray, RGB, or Indexed) is also returned as RGBA.
    pub channels: u8,
    /// Tightly packed row-major 8-bit pixel bytes (`width * height * channels`).
    pub pixels: Vec<u8>,
}

/// Error returned when decoding a PNG stream fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Malformed PNG structure, CRC mismatch, or invalid header/chunk.
    Png(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Png(msg) => write!(f, "PNG error: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

/// Inflate a zlib-wrapped PNG `IDAT` stream into a newly allocated buffer, capped at `max_bytes`.
pub(crate) fn inflate_zlib(src: &[u8], max_bytes: usize) -> Result<Vec<u8>, Error> {
    let mut dec = flate2::bufread::ZlibDecoder::new(src);
    let mut out = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    dec.by_ref()
        .take(cap)
        .read_to_end(&mut out)
        .map_err(|e| Error::Png(format!("PNG zlib inflate failed: {e}")))?;
    if out.len() > max_bytes {
        return Err(Error::Png(format!(
            "PNG inflated data exceeds {max_bytes}-byte limit"
        )));
    }
    let consumed = dec.total_in();
    if consumed != src.len() as u64 {
        return Err(Error::Png(format!(
            "PNG IDAT has {} trailing byte(s) after zlib stream",
            (src.len() as u64).saturating_sub(consumed)
        )));
    }
    Ok(out)
}
