#![doc = include_str!("../README.md")]

use std::fmt;
use std::io::Read;

mod decode;
mod encode;
#[cfg(all(kani, target_arch = "x86_64"))]
mod kani_proofs;
#[cfg(target_arch = "x86_64")]
mod simd_intrinsics;

pub use decode::{Decoder, decode, decode_rgba, dimensions};
pub use encode::{
    Encoder, Format, ImageView, empty_transparent_png, encode, encode_filtered, encode_indexed,
};

/// Default upper bound (256 MiB) on decoded PNG buffers.
pub const MAX_DECODED_BYTES: usize = 256 * 1024 * 1024;

/// Maximum PNG chunk payload length per ISO/IEC 15948 §5.3 (`2^31 - 1`).
pub(crate) const MAX_PNG_CHUNK_LEN: usize = 0x7FFF_FFFF;

/// PNG color type (ISO/IEC 15948 §11.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ColorType {
    /// One gray sample per pixel.
    Gray,
    /// Red, green, blue samples.
    Rgb,
    /// One palette index per pixel (`PLTE`, optional `tRNS`).
    Indexed,
    /// Gray and alpha samples.
    GrayAlpha,
    /// Red, green, blue and alpha samples.
    Rgba,
}

impl ColorType {
    /// Number of samples (channels) per pixel.
    pub const fn channels(self) -> u8 {
        match self {
            Self::Gray | Self::Indexed => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }

    pub(crate) const fn png_code(self) -> u8 {
        match self {
            Self::Gray => 0,
            Self::Rgb => 2,
            Self::Indexed => 3,
            Self::GrayAlpha => 4,
            Self::Rgba => 6,
        }
    }
}

/// Bits per sample (or per palette index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BitDepth {
    /// 1 bit per sample.
    One,
    /// 2 bits per sample.
    Two,
    /// 4 bits per sample.
    Four,
    /// 8 bits per sample.
    Eight,
    /// 16 bits per sample, big-endian.
    Sixteen,
}

impl BitDepth {
    /// Number of bits per sample.
    pub const fn bits(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Four => 4,
            Self::Eight => 8,
            Self::Sixteen => 16,
        }
    }
}

/// Decoded 8-bit interleaved image returned by [`decode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    color_type: ColorType,
    pixels: Vec<u8>,
}

impl Image {
    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Output layout: [`ColorType::Gray`], [`ColorType::Rgb`] or [`ColorType::Rgba`].
    ///
    /// Never `GrayAlpha` or `Indexed`: GrayAlpha input expands to RGBA, Indexed
    /// input expands to RGB, and any input with effective `tRNS` transparency
    /// (Gray, RGB, or Indexed) is returned as RGBA.
    pub fn color_type(&self) -> ColorType {
        self.color_type
    }

    /// Channels per pixel: `1` (Gray), `3` (RGB) or `4` (RGBA).
    ///
    /// GrayAlpha input decodes to RGBA, so this is `4` for it (not `2`).
    pub fn channels(&self) -> u8 {
        self.color_type.channels()
    }

    /// Tightly packed row-major 8-bit pixel bytes (`width * height * channels`).
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Return packed RGBA8 pixels, reusing the buffer for RGBA images.
    /// Use [`decode_rgba`] to decode directly when RGBA is the only output needed.
    /// Expansion respects [`MAX_DECODED_BYTES`].
    pub fn into_rgba8(self) -> Result<Vec<u8>, Error> {
        if self.color_type == ColorType::Rgba {
            return Ok(self.pixels);
        }
        let channels = self.channels() as usize;
        let count = self.pixels.len() / channels;
        if count > MAX_DECODED_BYTES / 4 {
            return Err(Error::LimitExceeded {
                what: "RGBA output",
            });
        }
        let mut rgba = Vec::with_capacity(count * 4);
        for pixel in self.pixels.chunks_exact(channels) {
            match *pixel {
                [g] => rgba.extend_from_slice(&[g, g, g, 255]),
                [r, g, b] => rgba.extend_from_slice(&[r, g, b, 255]),
                _ => unreachable!("compact images are Gray, RGB or RGBA"),
            }
        }
        Ok(rgba)
    }

    /// Consume the image and return its pixel buffer.
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }
}

/// Error returned when decoding or encoding a PNG fails.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Invalid argument to a PNG convenience function.
    InvalidInput(&'static str),
    /// Input does not start with the 8-byte PNG signature.
    InvalidSignature,
    /// Input ended before the named structure was complete.
    Truncated {
        /// What was being read, e.g. `"chunk"`.
        what: &'static str,
    },
    /// The `IHDR` chunk is malformed or uses unsupported compression, filter or interlace methods.
    InvalidHeader {
        /// Description of the problem.
        reason: &'static str,
    },
    /// Width or height is zero or above the supported maximum.
    InvalidDimensions {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
    },
    /// Color type and bit depth combination that is invalid or not supported here.
    UnsupportedFormat {
        /// Raw PNG color type code.
        color_type: u8,
        /// Bits per sample.
        bit_depth: u8,
    },
    /// A chunk is malformed, misplaced, duplicated or missing.
    InvalidChunk {
        /// Description of the problem.
        reason: &'static str,
    },
    /// An unknown critical chunk that cannot be safely skipped.
    UnsupportedCriticalChunk {
        /// Four-byte chunk type.
        chunk: [u8; 4],
    },
    /// Chunk CRC does not match its contents.
    CrcMismatch {
        /// Four-byte chunk type.
        chunk: [u8; 4],
    },
    /// Decoded, compressed or inflated size exceeds [`MAX_DECODED_BYTES`] or the size the header implies.
    LimitExceeded {
        /// Which buffer exceeded the limit.
        what: &'static str,
    },
    /// The zlib/deflate stream inside `IDAT` could not be inflated.
    Deflate {
        /// Message from the inflater.
        message: String,
    },
    /// Image data is inconsistent with the header after inflation.
    CorruptStream {
        /// Description of the problem.
        reason: &'static str,
    },
    /// A scanline uses a filter type other than 0–4.
    InvalidFilterType(u8),
    /// A caller-supplied buffer has the wrong length for the image.
    InvalidBufferLength {
        /// Required length in bytes.
        expected: usize,
        /// Supplied length in bytes.
        actual: usize,
    },
    /// A caller-supplied palette or transparency table is invalid.
    InvalidPalette {
        /// Description of the problem.
        reason: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lossy = |c: &[u8; 4]| String::from_utf8_lossy(c).into_owned();
        match self {
            Self::InvalidInput(reason) => write!(f, "invalid input: {reason}"),
            Self::InvalidSignature => f.write_str("invalid PNG signature"),
            Self::Truncated { what } => write!(f, "truncated PNG {what}"),
            Self::InvalidHeader { reason } => write!(f, "invalid PNG header: {reason}"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "PNG dimensions {width}x{height} out of allowed bounds")
            }
            Self::UnsupportedFormat {
                color_type,
                bit_depth,
            } => write!(
                f,
                "unsupported PNG color_type={color_type} bit_depth={bit_depth}"
            ),
            Self::InvalidChunk { reason } => write!(f, "invalid PNG chunk: {reason}"),
            Self::UnsupportedCriticalChunk { chunk } => {
                write!(f, "unsupported critical PNG chunk {}", lossy(chunk))
            }
            Self::CrcMismatch { chunk } => write!(f, "PNG CRC mismatch in chunk {}", lossy(chunk)),
            Self::LimitExceeded { what } => {
                write!(f, "PNG {what} exceeds the size limit")
            }
            Self::Deflate { message } => write!(f, "PNG zlib inflate failed: {message}"),
            Self::CorruptStream { reason } => write!(f, "corrupt PNG image data: {reason}"),
            Self::InvalidFilterType(t) => write!(f, "unsupported PNG row filter {t}"),
            Self::InvalidBufferLength { expected, actual } => {
                write!(
                    f,
                    "buffer length {actual} does not match expected {expected}"
                )
            }
            Self::InvalidPalette { reason } => write!(f, "invalid PNG palette: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

/// Inflate a zlib-wrapped PNG `IDAT` stream into a newly allocated buffer, capped at `max_bytes`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn inflate_zlib(src: &[u8], max_bytes: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    inflate_zlib_into(src, max_bytes, &mut out)?;
    Ok(out)
}

/// Like [`inflate_zlib`] but clears and reuses `out`'s allocation. Returns the compressed bytes consumed.
pub(crate) fn inflate_zlib_into(
    src: &[u8],
    max_bytes: usize,
    out: &mut Vec<u8>,
) -> Result<usize, Error> {
    out.clear();
    let mut dec = flate2::bufread::ZlibDecoder::new(src);
    // Bounded exact reservation: deflate expands at most ~1032x, so tiny
    // crafted inputs can't force a large up-front allocation.
    let reserve = max_bytes.min(src.len().saturating_mul(1032).max(4096));
    out.reserve(reserve);
    let cap = (max_bytes as u64).saturating_add(1);
    dec.by_ref()
        .take(cap)
        .read_to_end(out)
        .map_err(|e| Error::Deflate {
            message: e.to_string(),
        })?;
    if out.len() > max_bytes {
        return Err(Error::LimitExceeded {
            what: "inflated data",
        });
    }
    Ok(dec.total_in() as usize)
}
