use std::sync::OnceLock;

#[cfg(all(feature = "c-codecs", not(target_arch = "wasm32")))]
use libdeflater::{CompressionLvl, Compressor};

use crate::{BitDepth, ColorType, Error};

const PNG_SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const PNG_IEND: [u8; 12] = [0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82];

/// Length of a PNG with `header_len` bytes before `IDAT` (signature included) and a
/// `zlib_len`-byte stream split into `IDAT` chunks of 12 framing bytes each.
fn png_len(header_len: usize, zlib_len: usize) -> Option<usize> {
    let idat_framing = zlib_len
        .div_ceil(crate::MAX_PNG_CHUNK_LEN)
        .max(1)
        .checked_mul(12)?;
    header_len
        .checked_add(zlib_len)?
        .checked_add(idat_framing)?
        .checked_add(PNG_IEND.len())
}

fn output_too_big() -> Error {
    Error::LimitExceeded {
        what: "encoded output",
    }
}

/// Reserve a PNG of `len` bytes, so output too large for this target is an
/// error instead of a capacity-overflow panic or an allocation abort.
fn reserve_png(out: &mut Vec<u8>, len: Option<usize>) -> Result<(), Error> {
    let len = len.ok_or_else(output_too_big)?;
    out.try_reserve_exact(len.saturating_sub(out.len()))
        .map_err(|_| output_too_big())
}

#[cfg(any(target_arch = "wasm32", test))]
#[inline]
fn stored_png_exact_len(header_len: usize, filtered_len: usize) -> Option<usize> {
    let blocks = filtered_len.div_ceil(65_535).max(1);
    png_len(header_len, filtered_len.checked_add(2 + blocks * 5 + 4)?)
}

#[inline(always)]
fn chunk_len_bytes(len: usize) -> [u8; 4] {
    assert!(
        len <= crate::MAX_PNG_CHUNK_LEN,
        "PNG chunk length {len} exceeds 31-bit limit ({})",
        crate::MAX_PNG_CHUNK_LEN
    );
    (len as u32).to_be_bytes()
}

#[inline(always)]
fn write_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&chunk_len_bytes(data.len()));
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&chunk_type);
    hasher.update(data);
    out.extend_from_slice(&hasher.finalize().to_be_bytes());
}

/// Finalize an `IDAT` payload written immediately after the 8-byte placeholder header at
/// `out[idat_hdr..idat_hdr + 8]`, splitting across consecutive `IDAT` chunks if it exceeds
/// `max_chunk_len`, and append `IEND`.
#[inline]
fn finalize_idat_chunks_with_limit(out: &mut Vec<u8>, idat_hdr: usize, max_chunk_len: usize) {
    assert!(
        (1..=crate::MAX_PNG_CHUNK_LEN).contains(&max_chunk_len),
        "invalid PNG IDAT chunk limit {max_chunk_len}"
    );
    let data_start = idat_hdr + 8;
    assert!(out.len() >= data_start);
    let written = out.len() - data_start;
    if written <= max_chunk_len {
        out[idat_hdr..idat_hdr + 4].copy_from_slice(&chunk_len_bytes(written));
        let crc = crc32fast::hash(&out[idat_hdr + 4..data_start + written]);
        out.extend_from_slice(&crc.to_be_bytes());
        out.extend_from_slice(&PNG_IEND);
        return;
    }

    let num_chunks = written.div_ceil(max_chunk_len);
    #[allow(clippy::expect_used)]
    let extra = (num_chunks - 1)
        .checked_mul(12)
        .and_then(|n| n.checked_add(4))
        .expect("PNG IDAT framing length overflow");
    #[allow(clippy::expect_used)]
    let final_idat_end = out
        .len()
        .checked_add(extra)
        .expect("PNG IDAT framing length overflow");
    out.resize(final_idat_end, 0);

    for j in (1..num_chunks).rev() {
        let src_off = data_start + j * max_chunk_len;
        let chunk_len = (written - j * max_chunk_len).min(max_chunk_len);
        let chunk_hdr = idat_hdr + j * (max_chunk_len + 12);
        let dst_off = chunk_hdr + 8;
        out.copy_within(src_off..src_off + chunk_len, dst_off);
        out[chunk_hdr..chunk_hdr + 4].copy_from_slice(&chunk_len_bytes(chunk_len));
        out[chunk_hdr + 4..chunk_hdr + 8].copy_from_slice(b"IDAT");
        let crc = crc32fast::hash(&out[chunk_hdr + 4..dst_off + chunk_len]);
        out[dst_off + chunk_len..dst_off + chunk_len + 4].copy_from_slice(&crc.to_be_bytes());
    }

    out[idat_hdr..idat_hdr + 4].copy_from_slice(&chunk_len_bytes(max_chunk_len));
    let crc0 = crc32fast::hash(&out[idat_hdr + 4..data_start + max_chunk_len]);
    out[data_start + max_chunk_len..data_start + max_chunk_len + 4]
        .copy_from_slice(&crc0.to_be_bytes());
    out.extend_from_slice(&PNG_IEND);
}

#[inline(always)]
fn finalize_idat_chunks(out: &mut Vec<u8>, idat_hdr: usize) {
    finalize_idat_chunks_with_limit(out, idat_hdr, crate::MAX_PNG_CHUNK_LEN);
}

#[cfg(all(feature = "c-codecs", not(target_arch = "wasm32")))]
#[inline]
fn encode_png_libdeflate(
    compressor: &mut Compressor,
    header_len: usize,
    filtered: &[u8],
    dst: &mut Vec<u8>,
    write_headers: impl FnOnce(&mut Vec<u8>),
) -> Result<(), Error> {
    let bound = compressor.zlib_compress_bound(filtered.len());
    dst.clear();
    reserve_png(dst, png_len(header_len, bound))?;
    dst.extend_from_slice(&PNG_SIG);
    write_headers(dst);

    let idat_hdr = dst.len();
    dst.extend_from_slice(&[0, 0, 0, 0, b'I', b'D', b'A', b'T']);
    let data_start = dst.len();
    dst.resize(data_start + bound, 0);

    #[allow(clippy::expect_used)]
    // invariant: dst slice length equals compressor.zlib_compress_bound(filtered.len())
    let written = compressor
        .zlib_compress(filtered, &mut dst[data_start..data_start + bound])
        .expect("invariant: libdeflate zlib_compress_bound guarantees sufficient space");
    dst.truncate(data_start + written);

    finalize_idat_chunks(dst, idat_hdr);
    Ok(())
}
/// Per-encoder compression state (a reusable `libdeflate` compressor with `c-codecs`).
#[cfg(all(feature = "c-codecs", not(target_arch = "wasm32")))]
struct Deflater(Compressor);

#[cfg(not(all(feature = "c-codecs", not(target_arch = "wasm32"))))]
struct Deflater;

impl Deflater {
    fn new() -> Self {
        #[cfg(all(feature = "c-codecs", not(target_arch = "wasm32")))]
        {
            Self(Compressor::new(CompressionLvl::new(1).unwrap_or_default()))
        }
        #[cfg(not(all(feature = "c-codecs", not(target_arch = "wasm32"))))]
        {
            Self
        }
    }
}

fn png_header_len(plte_trns: Option<(&[u8], Option<&[u8]>)>) -> usize {
    let extra = plte_trns
        .map(|(plte, trns)| 12 + plte.len() + trns.map_or(0, |t| 12 + t.len()))
        .unwrap_or(0);
    PNG_SIG.len() + 25 + extra
}

/// Frame `filtered` PNG scanlines directly into caller-owned `out` (clearing any previous bytes
/// while reusing `out`'s existing heap capacity).
#[inline]
fn encode_png_direct_into(
    #[cfg_attr(
        not(all(feature = "c-codecs", not(target_arch = "wasm32"))),
        allow(unused_variables)
    )]
    deflater: &mut Deflater,
    header_len: usize,
    filtered: &[u8],
    out: &mut Vec<u8>,
    write_headers: impl FnOnce(&mut Vec<u8>),
) -> Result<(), Error> {
    out.clear();
    #[cfg(all(feature = "c-codecs", not(target_arch = "wasm32")))]
    {
        encode_png_libdeflate(&mut deflater.0, header_len, filtered, out, write_headers)
    }
    #[cfg(target_arch = "wasm32")]
    {
        // Browser/WASM tiles stay local in memory and never cross a network, so emit an RFC 1950 /
        // RFC 1951 stored-block zlib stream directly into `out` without allocating a 32 KiB+
        // `flate2`/`zlib-rs` compressor state per tile.
        reserve_png(out, stored_png_exact_len(header_len, filtered.len()))?;
        out.extend_from_slice(&PNG_SIG);
        write_headers(out);

        write_stored_idat(out, filtered);
        Ok(())
    }
    #[cfg(not(any(
        all(feature = "c-codecs", not(target_arch = "wasm32")),
        target_arch = "wasm32"
    )))]
    {
        use std::io::{self, Write};

        /// Appends to a `Vec`, reporting a failed allocation instead of aborting.
        struct TryVec<'a>(&'a mut Vec<u8>);
        impl Write for TryVec<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0
                    .try_reserve(buf.len())
                    .map_err(|_| io::ErrorKind::OutOfMemory)?;
                self.0.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        // An estimate; `TryVec` grows `out` if the stream is larger.
        let zlib_len = filtered.len().checked_add(64);
        reserve_png(out, zlib_len.and_then(|n| png_len(header_len, n)))?;
        out.extend_from_slice(&PNG_SIG);
        write_headers(out);

        let idat_hdr = out.len();
        out.extend_from_slice(&[0, 0, 0, 0, b'I', b'D', b'A', b'T']);
        // Growing `out` is the only step that can fail.
        let mut enc = flate2::write::ZlibEncoder::new(TryVec(out), flate2::Compression::fast());
        enc.write_all(filtered).map_err(|_| output_too_big())?;
        enc.finish().map_err(|_| output_too_big())?;
        // The stream may have outgrown the estimate, so reserve its framing too.
        reserve_png(out, png_len(idat_hdr, out.len() - idat_hdr - 8))?;
        finalize_idat_chunks(out, idat_hdr);
        Ok(())
    }
}
#[cfg(any(target_arch = "wasm32", test))]
#[inline]
fn adler32_slice(data: &[u8]) -> u32 {
    // Adler-32 checksum (mod 65521 deferred every 5552 bytes; max s2 before mod fits in u32).
    const MOD_ADLER: u32 = 65_521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for chunk in data.chunks(5_552) {
        for &b in chunk {
            s1 += b as u32;
            s2 += s1;
        }
        s1 %= MOD_ADLER;
        s2 %= MOD_ADLER;
    }
    (s2 << 16) | s1
}
#[cfg(any(target_arch = "wasm32", test))]
fn write_stored_idat(out: &mut Vec<u8>, filtered: &[u8]) {
    let idat_hdr = out.len();
    out.extend_from_slice(&[0, 0, 0, 0, b'I', b'D', b'A', b'T']);
    write_zlib_stored(out, filtered);
    finalize_idat_chunks(out, idat_hdr);
}

/// Append an RFC 1950 / RFC 1951 uncompressed (stored-block) zlib stream for `data` directly into
/// `out` with zero intermediate heap allocations.
#[cfg(any(target_arch = "wasm32", test))]
fn write_zlib_stored(out: &mut Vec<u8>, data: &[u8]) {
    // Zlib header: CMF = 0x78 (deflate, 32 KiB window), FLG = 0x01 ((0x7801 % 31) == 0).
    out.extend_from_slice(&[0x78, 0x01]);
    if data.is_empty() {
        // Single empty final stored block: BFINAL=1, BTYPE=00, LEN=0, NLEN=0xFFFF.
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let mut rem = data;
        while !rem.is_empty() {
            let chunk_len = rem.len().min(65_535);
            let (chunk, rest) = rem.split_at(chunk_len);
            let bfinal = u8::from(rest.is_empty());
            let len_u16 = chunk_len as u16;
            let nlen_u16 = !len_u16;
            out.push(bfinal);
            out.extend_from_slice(&len_u16.to_le_bytes());
            out.extend_from_slice(&nlen_u16.to_le_bytes());
            out.extend_from_slice(chunk);
            rem = rest;
        }
    }
    out.extend_from_slice(&adler32_slice(data).to_be_bytes());
}
/// Apply PNG Sub filter (`BPP` bytes per pixel, `SHIFT = 16 - BPP`) using AVX2/SSSE3 intrinsics.
///
/// # Safety
/// - The caller must ensure AVX2 (and implied SSSE3) instructions are supported on the current CPU.
///
/// # Panics
/// - Panics if `out.len() < src.len()`.
#[cfg(target_arch = "x86_64")]
#[cfg_attr(not(kani), target_feature(enable = "avx2"))]
pub(crate) unsafe fn filter_sub_avx2<const BPP: usize, const SHIFT: i32>(
    src: &[u8],
    out: &mut [u8],
) {
    use crate::simd_intrinsics::*;
    assert!(
        out.len() >= src.len(),
        "filter_sub_avx2 output buffer too small: {} < {}",
        out.len(),
        src.len()
    );
    let len = src.len();
    let mut i = 0usize;
    // SAFETY: `i + 16 <= len <= out.len()` and `len == src.len()`, so both 16-byte unaligned
    // load/store accesses stay strictly within `src` and `out`. The caller verifies AVX2
    // support before entering this `#[target_feature]` function.
    unsafe {
        let mut prev = _mm_setzero_si128();
        while i + 16 <= len {
            // Kani checks raw pointers against the backing array. Also check the
            // logical slice bounds when the harness passes a shorter prefix.
            #[cfg(kani)]
            assert!(i + 16 <= src.len() && i + 16 <= out.len());
            let cur = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
            let left = _mm_alignr_epi8::<SHIFT>(cur, prev);
            let diff = _mm_sub_epi8(cur, left);
            _mm_storeu_si128(out.as_mut_ptr().add(i) as *mut __m128i, diff);
            prev = cur;
            i += 16;
        }
    }
    while i < len {
        let left = if i >= BPP { src[i - BPP] } else { 0 };
        out[i] = src[i].wrapping_sub(left);
        i += 1;
    }
}

#[inline(always)]
fn filter_sub_row<const BPP: usize, const SHIFT: i32>(src: &[u8], dst_filtered: &mut [u8]) {
    dst_filtered[0] = 1;
    let out = &mut dst_filtered[1..1 + src.len()];
    let len = src.len();

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        use std::arch::aarch64::*;
        let mut i = 0usize;
        // SAFETY: Compiled only when `target_feature = "neon"` is enabled on `aarch64`.
        let mut prev = unsafe { vdupq_n_u8(0) };
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len == src.len() == out.len()`, so 16-byte NEON loads/stores
            // stay strictly in bounds, and `target_feature = "neon"` is enabled at compile time.
            unsafe {
                let cur = vld1q_u8(src.as_ptr().add(i));
                let left = vextq_u8::<SHIFT>(prev, cur);
                let diff = vsubq_u8(cur, left);
                vst1q_u8(out.as_mut_ptr().add(i), diff);
                prev = cur;
            }
            i += 16;
        }
        while i < len {
            let left = if i >= BPP { src[i - BPP] } else { 0 };
            out[i] = src[i].wrapping_sub(left);
            i += 1;
        }
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 availability was verified at runtime above; `out.len() == src.len()`.
            unsafe { filter_sub_avx2::<BPP, SHIFT>(src, out) };
            return;
        }
    }

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        use core::arch::wasm32::*;
        let mut i = 0usize;
        let mut prev = u8x16_splat(0);
        while i + 16 <= len {
            // SAFETY: `i + 16 <= len == src.len() == out.len()`, so the 16-byte unaligned
            // `v128_load`/`v128_store` accesses stay within `src` and `out`; `simd128` is
            // enabled at compile time by the surrounding `cfg`.
            unsafe {
                let cur = v128_load(src.as_ptr().add(i) as *const v128);
                let left = match BPP {
                    1 => i8x16_shuffle::<
                        15,
                        16,
                        17,
                        18,
                        19,
                        20,
                        21,
                        22,
                        23,
                        24,
                        25,
                        26,
                        27,
                        28,
                        29,
                        30,
                    >(prev, cur),
                    2 => i8x16_shuffle::<
                        14,
                        15,
                        16,
                        17,
                        18,
                        19,
                        20,
                        21,
                        22,
                        23,
                        24,
                        25,
                        26,
                        27,
                        28,
                        29,
                    >(prev, cur),
                    3 => i8x16_shuffle::<
                        13,
                        14,
                        15,
                        16,
                        17,
                        18,
                        19,
                        20,
                        21,
                        22,
                        23,
                        24,
                        25,
                        26,
                        27,
                        28,
                    >(prev, cur),
                    4 => i8x16_shuffle::<
                        12,
                        13,
                        14,
                        15,
                        16,
                        17,
                        18,
                        19,
                        20,
                        21,
                        22,
                        23,
                        24,
                        25,
                        26,
                        27,
                    >(prev, cur),
                    _ => unreachable!(),
                };
                let diff = i8x16_sub(cur, left);
                v128_store(out.as_mut_ptr().add(i) as *mut v128, diff);
                prev = cur;
            }
            i += 16;
        }
        while i < len {
            let left = if i >= BPP { src[i - BPP] } else { 0 };
            out[i] = src[i].wrapping_sub(left);
            i += 1;
        }
    }

    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "wasm32", target_feature = "simd128")
    )))]
    {
        let head = BPP.min(len);
        out[..head].copy_from_slice(&src[..head]);
        for i in BPP..len {
            out[i] = src[i].wrapping_sub(src[i - BPP]);
        }
    }
}

/// Apply PNG Sub filter (type = 1) to an RGBA8 scanline (`bpp = 4`) using ARM64 NEON or x86_64 AVX2.
#[inline(always)]
fn filter_sub_rgba_row(src_rgba: &[u8], dst_filtered: &mut [u8]) {
    filter_sub_row::<4, 12>(src_rgba, dst_filtered);
}

/// Apply PNG Sub filter (type = 1) to an opaque RGB8 scanline (`bpp = 3`) using NEON or AVX2.
#[inline(always)]
fn filter_sub_rgb_row(src_rgb: &[u8], dst_filtered: &mut [u8]) {
    filter_sub_row::<3, 13>(src_rgb, dst_filtered);
}

/// Apply PNG Sub filter (type = 1) to an 8-bit indexed/grayscale scanline (`bpp = 1`) using NEON or AVX2.
#[inline(always)]
fn filter_sub_u8_row(src: &[u8], dst_filtered: &mut [u8]) {
    filter_sub_row::<1, 15>(src, dst_filtered);
}

/// Apply PNG Sub filter (type = 1) to a Gray+Alpha (`bpp = 2`) scanline using NEON or AVX2.
#[inline(always)]
fn filter_sub_ga_row(src_ga: &[u8], dst_filtered: &mut [u8]) {
    filter_sub_row::<2, 14>(src_ga, dst_filtered);
}

#[inline(always)]
fn build_ihdr(width: u32, height: u32, bit_depth: u8, color_type: u8) -> [u8; 13] {
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = bit_depth;
    ihdr[9] = color_type;
    ihdr
}
/// Apply PNG Sub filter (type = 1) with any byte-per-pixel count (used for 16-bit samples).
pub(crate) fn filter_sub_scalar_row(src: &[u8], dst_filtered: &mut [u8], bpp: usize) {
    dst_filtered[0] = 1;
    let out = &mut dst_filtered[1..1 + src.len()];
    let head = bpp.min(src.len());
    out[..head].copy_from_slice(&src[..head]);
    for i in bpp..src.len() {
        out[i] = src[i].wrapping_sub(src[i - bpp]);
    }
}

fn check_prefiltered_format(color: ColorType, depth: BitDepth) -> Result<(), Error> {
    use {BitDepth as D, ColorType as C};
    match (color, depth) {
        (C::Gray, D::One | D::Two | D::Four | D::Eight | D::Sixteen)
        | (C::Rgb | C::GrayAlpha | C::Rgba, D::Eight | D::Sixteen) => Ok(()),
        _ => Err(Error::UnsupportedFormat {
            color_type: color.png_code(),
            bit_depth: depth.bits(),
        }),
    }
}

/// Each axis must be in `1..=2^31 - 1` (ISO/IEC 15948 §11.2.2).
///
/// There is deliberately no decoded-size cap here: besides the output, the
/// encoder allocates at most a filtered copy of the caller's pixels (one extra
/// byte per row), and `scanline_layout` checks that arithmetic.
/// [`MAX_DECODED_BYTES`](crate::MAX_DECODED_BYTES) guards decoding of untrusted input.
fn check_dimensions(width: u32, height: u32) -> Result<(), Error> {
    let max = crate::MAX_PNG_CHUNK_LEN as u32;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(Error::InvalidDimensions { width, height });
    }
    Ok(())
}

fn prefiltered_layout(
    width: u32,
    height: u32,
    color: ColorType,
    depth: BitDepth,
) -> Result<(usize, usize), Error> {
    check_prefiltered_format(color, depth)?;
    check_dimensions(width, height)?;
    let bits_per_pixel = color.channels() as usize * depth.bits() as usize;
    let too_big = Error::LimitExceeded { what: "image" };
    let (row_bytes, filtered_len, _) =
        scanline_layout(width as usize, height as usize, bits_per_pixel, usize::MAX)
            .ok_or(too_big)?;
    Ok((row_bytes, filtered_len))
}

fn check_format(color: ColorType, depth: BitDepth) -> Result<(), Error> {
    use {BitDepth as D, ColorType as C};
    match (color, depth) {
        (C::Indexed, D::Eight)
        | (C::Gray | C::Rgb | C::GrayAlpha | C::Rgba, D::Eight | D::Sixteen) => Ok(()),
        _ => Err(Error::UnsupportedFormat {
            color_type: color.png_code(),
            bit_depth: depth.bits(),
        }),
    }
}

/// Validate dimensions and format; return `(bytes_per_pixel, row_bytes, filtered_len)`.
fn layout(
    width: u32,
    height: u32,
    color: ColorType,
    depth: BitDepth,
) -> Result<(usize, usize, usize), Error> {
    check_format(color, depth)?;
    check_dimensions(width, height)?;
    let bpp = color.channels() as usize * (depth.bits() as usize / 8);
    let too_big = Error::LimitExceeded { what: "image" };
    let (row_bytes, filtered_len, _) =
        scanline_layout(width as usize, height as usize, bpp * 8, usize::MAX).ok_or(too_big)?;
    Ok((bpp, row_bytes, filtered_len))
}

/// Checked scanline layout: returns `(row_bytes, filtered_len, raw_len)` where
/// `filtered_len = (row_bytes + 1) * height` and `raw_len = row_bytes * height`.
///
/// Every intermediate value must be `<= max`; production callers pass
/// `usize::MAX`, while tests pass `u32::MAX as usize` to model 32-bit
/// (`wasm32`) targets deterministically on 64-bit hosts. Because
/// `filtered_len >= height`, `filtered_len - height == raw_len` never underflows.
fn scanline_layout(
    width: usize,
    height: usize,
    bits_per_pixel: usize,
    max: usize,
) -> Option<(usize, usize, usize)> {
    let fits = |v: usize| (v <= max).then_some(v);
    let row_bytes = if bits_per_pixel.is_multiple_of(8) {
        width.checked_mul(bits_per_pixel / 8).and_then(fits)?
    } else {
        width
            .checked_mul(bits_per_pixel)
            .and_then(fits)?
            .div_ceil(8)
    };
    let filtered_len = row_bytes
        .checked_add(1)
        .and_then(fits)?
        .checked_mul(height)
        .and_then(fits)?;
    // Vec<u8> allocations are limited to isize::MAX on the modeled target.
    if filtered_len > max / 2 {
        return None;
    }
    let raw_len = row_bytes.checked_mul(height).and_then(fits)?;
    Some((row_bytes, filtered_len, raw_len))
}

fn check_len(expected: usize, actual: usize) -> Result<(), Error> {
    if expected == actual {
        Ok(())
    } else {
        Err(Error::InvalidBufferLength { expected, actual })
    }
}

/// Return palette size, row bytes and filtered length for 8-bit indices.
fn indexed_layout(
    width: u32,
    height: u32,
    palette: &[u8],
    trns: Option<&[u8]>,
) -> Result<(usize, usize, usize), Error> {
    let entries = check_palette(palette, trns)?;
    let (_, row_bytes, filtered_len) = layout(width, height, ColorType::Indexed, BitDepth::Eight)?;
    Ok((entries, row_bytes, filtered_len))
}

/// Validate a `PLTE` payload (`3 * n` bytes, `1 <= n <= 256`) and optional `tRNS`; return `n`.
fn check_palette(palette: &[u8], trns: Option<&[u8]>) -> Result<usize, Error> {
    if palette.is_empty() || !palette.len().is_multiple_of(3) || palette.len() > 768 {
        return Err(Error::InvalidPalette {
            reason: "palette must hold 1 to 256 RGB triples",
        });
    }
    let entries = palette.len() / 3;
    if trns.is_some_and(|t| t.len() > entries) {
        return Err(Error::InvalidPalette {
            reason: "tRNS has more entries than the palette",
        });
    }
    Ok(entries)
}

fn check_filter_bytes(filtered: &[u8], row_bytes: usize) -> Result<(), Error> {
    match filtered
        .chunks_exact(row_bytes + 1)
        .map(|row| row[0])
        .find(|&f| f > 4)
    {
        Some(f) => Err(Error::InvalidFilterType(f)),
        None => Ok(()),
    }
}

/// Layout of tightly packed 8-bit pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Format {
    /// Grayscale.
    Gray8,
    /// Grayscale and alpha.
    GrayAlpha8,
    /// Red, green and blue.
    Rgb8,
    /// Red, green, blue and alpha.
    Rgba8,
}

/// Borrowed pixels for one-shot encoding.
#[derive(Debug, Clone, Copy)]
pub struct ImageView<'a> {
    pixels: &'a [u8],
    width: u32,
    height: u32,
    format: Format,
}

impl<'a> ImageView<'a> {
    /// Borrow packed pixels. Dimensions and length are checked on encode.
    pub fn new(pixels: &'a [u8], width: u32, height: u32, format: Format) -> Self {
        Self {
            pixels,
            width,
            height,
            format,
        }
    }

    /// Borrow packed RGBA8 pixels.
    pub fn rgba8(pixels: &'a [u8], width: u32, height: u32) -> Self {
        Self::new(pixels, width, height, Format::Rgba8)
    }

    /// Encode this view as a PNG.
    pub fn encode(self) -> Result<Vec<u8>, Error> {
        encode(self.pixels, self.width, self.height, self.format)
    }
}

/// Encode tightly packed row-major 8-bit pixels without scanline prefixes.
pub fn encode(pixels: &[u8], width: u32, height: u32, format: Format) -> Result<Vec<u8>, Error> {
    let color = match format {
        Format::Gray8 => ColorType::Gray,
        Format::GrayAlpha8 => ColorType::GrayAlpha,
        Format::Rgb8 => ColorType::Rgb,
        Format::Rgba8 => ColorType::Rgba,
    };
    Encoder::new().encode(pixels, width, height, color, BitDepth::Eight)
}

/// Encode filtered non-indexed scanlines. See [`Encoder::encode_filtered`].
pub fn encode_filtered(
    filtered: &[u8],
    width: u32,
    height: u32,
    color: ColorType,
    depth: BitDepth,
) -> Result<Vec<u8>, Error> {
    Encoder::new().encode_filtered(filtered, width, height, color, depth)
}

/// Encode 8-bit indices with RGB triples and optional per-entry alpha.
pub fn encode_indexed(
    indices: &[u8],
    width: u32,
    height: u32,
    palette: &[u8],
    trns: Option<&[u8]>,
) -> Result<Vec<u8>, Error> {
    Encoder::new().encode_indexed(indices, width, height, palette, trns)
}

/// Encode filtered 8-bit index rows. See [`Encoder::encode_indexed_filtered`].
pub fn encode_indexed_filtered(
    filtered: &[u8],
    width: u32,
    height: u32,
    palette: &[u8],
    trns: Option<&[u8]>,
) -> Result<Vec<u8>, Error> {
    Encoder::new().encode_indexed_filtered(filtered, width, height, palette, trns)
}

/// Reusable PNG encoder for repeated calls and 16-bit samples.
///
/// Sub-filters plain pixels with SIMD where available. The encoder retains
/// scanline scratch and the native libdeflate compressor across calls.
/// Natively, each PNG is compressed into a buffer the encoder keeps and then
/// copied into a returned `Vec` whose capacity equals its length. A call that
/// leaves that buffer above 8 MiB (about a 1024×1024 RGBA image) releases it,
/// so an encoder kept for reuse does not hold a large image's buffer for good.
/// On wasm32 stored blocks are written directly into the returned `Vec`.
///
/// Encoding is not limited by [`MAX_DECODED_BYTES`](crate::MAX_DECODED_BYTES).
/// A larger image encodes to a valid PNG that [`decode`](crate::decode) rejects.
pub struct Encoder {
    filtered: Vec<u8>,
    /// Compressed PNG before it is copied out (unused on wasm32).
    png: Vec<u8>,
    deflater: Deflater,
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder").finish_non_exhaustive()
    }
}

impl Encoder {
    /// Create an encoder with empty scratch state.
    pub fn new() -> Self {
        Self {
            filtered: Vec::new(),
            png: Vec::new(),
            deflater: Deflater::new(),
        }
    }

    /// Encode tightly packed row-major pixels.
    ///
    /// Supports [`ColorType::Gray`], [`ColorType::Rgb`], [`ColorType::GrayAlpha`]
    /// and [`ColorType::Rgba`] at [`BitDepth::Eight`] or [`BitDepth::Sixteen`]
    /// (big-endian samples). Use [`Encoder::encode_indexed`] for palettes.
    ///
    /// # Errors
    ///
    /// [`Error::LimitExceeded`] if the scanlines or the PNG would exceed
    /// `isize::MAX` bytes or cannot be allocated,
    /// [`Error::UnsupportedFormat`], [`Error::InvalidDimensions`], or
    /// [`Error::InvalidBufferLength`] if `pixels.len()` is not
    /// `width * height * bytes_per_pixel`.
    pub fn encode(
        &mut self,
        pixels: &[u8],
        width: u32,
        height: u32,
        color: ColorType,
        depth: BitDepth,
    ) -> Result<Vec<u8>, Error> {
        if color == ColorType::Indexed {
            return Err(Error::UnsupportedFormat {
                color_type: color.png_code(),
                bit_depth: depth.bits(),
            });
        }
        let (bpp, row_bytes, filtered_len) = layout(width, height, color, depth)?;
        // `filtered_len = (row_bytes + 1) * height >= height` (checked in `layout`).
        check_len(filtered_len - height as usize, pixels.len())?;
        self.filter_rows(pixels, row_bytes, filtered_len, bpp)?;
        let ihdr = build_ihdr(width, height, depth.bits(), color.png_code());
        write_png(
            &mut self.deflater,
            &mut self.png,
            &ihdr,
            None,
            &self.filtered,
        )
    }

    /// Encode one 8-bit palette index per pixel with a `PLTE`
    /// chunk (`palette` is packed RGB triples) and optional `tRNS` alpha table.
    ///
    /// # Errors
    ///
    /// [`Error::LimitExceeded`], [`Error::InvalidDimensions`], [`Error::InvalidBufferLength`], or
    /// [`Error::InvalidPalette`] if the palette is malformed, `trns` is longer
    /// than the palette, or an index is outside the palette.
    pub fn encode_indexed(
        &mut self,
        indices: &[u8],
        width: u32,
        height: u32,
        palette: &[u8],
        trns: Option<&[u8]>,
    ) -> Result<Vec<u8>, Error> {
        let (entries, row_bytes, filtered_len) = indexed_layout(width, height, palette, trns)?;
        // `filtered_len = (row_bytes + 1) * height >= height` (checked in `layout`).
        check_len(filtered_len - height as usize, indices.len())?;
        if indices.iter().any(|&i| i as usize >= entries) {
            return Err(Error::InvalidPalette {
                reason: "pixel index outside the palette",
            });
        }
        self.filter_rows(indices, row_bytes, filtered_len, 1)?;
        let ihdr = build_ihdr(width, height, 8, ColorType::Indexed.png_code());
        write_png(
            &mut self.deflater,
            &mut self.png,
            &ihdr,
            Some((palette, trns)),
            &self.filtered,
        )
    }

    /// Compress PNG-filtered 8-bit indices with RGB triples and optional alpha.
    ///
    /// Each row starts with a filter byte followed by `width` bytes. The caller
    /// must ensure reconstructed indices fit the palette. This method passes
    /// the filtered bytes directly to the compressor without unfiltering them.
    ///
    /// # Errors
    ///
    /// As [`Encoder::encode_indexed`] for dimensions, size limits and palette
    /// structure. Returns [`Error::InvalidBufferLength`] unless the length is
    /// `(width + 1) * height`, or [`Error::InvalidFilterType`] for filters above 4.
    pub fn encode_indexed_filtered(
        &mut self,
        filtered: &[u8],
        width: u32,
        height: u32,
        palette: &[u8],
        trns: Option<&[u8]>,
    ) -> Result<Vec<u8>, Error> {
        let (_, row_bytes, filtered_len) = indexed_layout(width, height, palette, trns)?;
        check_len(filtered_len, filtered.len())?;
        check_filter_bytes(filtered, row_bytes)?;
        let ihdr = build_ihdr(width, height, 8, ColorType::Indexed.png_code());
        write_png(
            &mut self.deflater,
            &mut self.png,
            &ihdr,
            Some((palette, trns)),
            filtered,
        )
    }

    /// Compress scanlines that are already PNG-filtered (each row prefixed
    /// with its filter type byte, `0..=4`).
    ///
    /// For callers that choose their own filters. Non-indexed formats only;
    /// see [`Encoder::encode_indexed_filtered`].
    ///
    /// # Errors
    ///
    /// As [`Encoder::encode`], with the expected length
    /// `height * (1 + ceil(width * bits_per_pixel / 8))`, plus
    /// [`Error::InvalidFilterType`] for a row filter byte above 4.
    pub fn encode_filtered(
        &mut self,
        filtered: &[u8],
        width: u32,
        height: u32,
        color: ColorType,
        depth: BitDepth,
    ) -> Result<Vec<u8>, Error> {
        let (row_bytes, filtered_len) = prefiltered_layout(width, height, color, depth)?;
        check_len(filtered_len, filtered.len())?;
        check_filter_bytes(filtered, row_bytes)?;
        let ihdr = build_ihdr(width, height, depth.bits(), color.png_code());
        write_png(&mut self.deflater, &mut self.png, &ihdr, None, filtered)
    }

    /// Sub-filter `pixels` (rows of `row_bytes`) into the scratch buffer.
    fn filter_rows(
        &mut self,
        pixels: &[u8],
        row_bytes: usize,
        filtered_len: usize,
        bpp: usize,
    ) -> Result<(), Error> {
        self.filtered.clear();
        self.filtered
            .try_reserve_exact(filtered_len)
            .map_err(|_| Error::LimitExceeded { what: "image" })?;
        self.filtered.resize(filtered_len, 0);
        let rows = pixels
            .chunks_exact(row_bytes)
            .zip(self.filtered.chunks_exact_mut(row_bytes + 1));
        for (src, dst) in rows {
            match bpp {
                1 => filter_sub_u8_row(src, dst),
                2 => filter_sub_ga_row(src, dst),
                3 => filter_sub_rgb_row(src, dst),
                4 => filter_sub_rgba_row(src, dst),
                _ => filter_sub_scalar_row(src, dst, bpp),
            }
        }
        Ok(())
    }
}

/// An [`Encoder`] releases its compression buffer after a call that leaves it
/// larger than this, which covers a 1024×1024 RGBA image's compression bound.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const MAX_RETAINED_PNG_BUFFER: usize = 8 << 20;

/// Frame `filtered` scanlines behind `IHDR` (and `PLTE`/`tRNS` when indexed),
/// returning a PNG whose capacity equals its length.
///
/// Natively the compressor writes into `scratch`, which is sized for its worst
/// case and kept for the next call, and only the finished PNG is copied out.
/// wasm32 stored blocks have an exact length, so they go straight into the result.
#[cfg_attr(target_arch = "wasm32", allow(clippy::ptr_arg))]
fn write_png(
    deflater: &mut Deflater,
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] scratch: &mut Vec<u8>,
    ihdr: &[u8; 13],
    plte_trns: Option<(&[u8], Option<&[u8]>)>,
    filtered: &[u8],
) -> Result<Vec<u8>, Error> {
    // An empty `tRNS` is invalid per libpng ("tRNS: invalid") and means the
    // same as no `tRNS` (every entry opaque), so omit it.
    let plte_trns = plte_trns.map(|(plte, trns)| (plte, trns.filter(|t| !t.is_empty())));
    let header_len = png_header_len(plte_trns);
    let write_headers = |dst: &mut Vec<u8>| {
        write_chunk(dst, *b"IHDR", ihdr);
        if let Some((plte, trns)) = plte_trns {
            write_chunk(dst, *b"PLTE", plte);
            if let Some(t) = trns {
                write_chunk(dst, *b"tRNS", t);
            }
        }
    };
    #[cfg(target_arch = "wasm32")]
    {
        let mut out = Vec::new();
        encode_png_direct_into(deflater, header_len, filtered, &mut out, write_headers)?;
        Ok(out)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let png = encode_png_direct_into(deflater, header_len, filtered, scratch, write_headers)
            .and_then(|()| {
                let mut out = Vec::new();
                out.try_reserve_exact(scratch.len())
                    .map_err(|_| output_too_big())?;
                out.extend_from_slice(scratch);
                Ok(out)
            });
        if scratch.capacity() > MAX_RETAINED_PNG_BUFFER {
            *scratch = Vec::new();
        }
        png
    }
}

/// Fully transparent `size`×`size` RGBA8 PNG, e.g. for empty/nodata tiles.
///
/// Sizes 256 and 512 are encoded once and cached; other sizes are encoded on
/// every call.
///
/// # Errors
///
/// [`Error::InvalidDimensions`] if `size == 0` (ISO/IEC 15948 §11.2.2 forbids
/// zero-dimension images). [`Error::LimitExceeded`] if the raw `size`×`size`
/// RGBA8 buffer would exceed [`MAX_DECODED_BYTES`](crate::MAX_DECODED_BYTES) or
/// overflow `usize`; no allocation happens before this check.
pub fn empty_transparent_png(size: u32) -> Result<Vec<u8>, Error> {
    let build = |dim: u32| -> Result<Vec<u8>, Error> {
        if dim == 0 {
            return Err(Error::InvalidDimensions {
                width: dim,
                height: dim,
            });
        }
        let d = dim as usize;
        let raw_len = d
            .checked_mul(4)
            .and_then(|row| row.checked_add(1))
            .and_then(|row| row.checked_mul(d))
            .filter(|&n| n <= crate::MAX_DECODED_BYTES + d)
            .ok_or(Error::LimitExceeded {
                what: "decoded output",
            })?;
        let raw = vec![0u8; raw_len];
        Encoder::new().encode_filtered(&raw, dim, dim, ColorType::Rgba, BitDepth::Eight)
    };
    static PNG_256: OnceLock<Vec<u8>> = OnceLock::new();
    static PNG_512: OnceLock<Vec<u8>> = OnceLock::new();
    let cache = match size {
        256 => &PNG_256,
        512 => &PNG_512,
        _ => return build(size),
    };
    if let Some(png) = cache.get() {
        return Ok(png.clone());
    }
    let png = build(size)?;
    Ok(cache.get_or_init(|| png).clone())
}

#[cfg(test)]
mod depth_tests;

#[cfg(test)]
mod filter_sub_tests {
    use super::*;

    fn filter_sub_scalar<const BPP: usize>(src: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(1 + src.len());
        out.push(1);
        for i in 0..src.len() {
            let left = if i >= BPP { src[i - BPP] } else { 0 };
            out.push(src[i].wrapping_sub(left));
        }
        out
    }

    #[test]
    fn filter_sub_simd_matches_scalar_across_bpp_and_lengths() {
        let lengths = [
            0usize, 1, 2, 3, 4, 7, 15, 16, 17, 31, 32, 33, 48, 63, 64, 65, 255, 256, 257,
        ];
        for &len in &lengths {
            let src: Vec<u8> = (0..len)
                .map(|i| ((i.wrapping_mul(73) ^ (i >> 2) ^ 0x5A) & 0xFF) as u8)
                .collect();

            let mut dst = vec![0xEEu8; 1 + len];
            filter_sub_u8_row(&src, &mut dst);
            assert_eq!(dst, filter_sub_scalar::<1>(&src), "bpp=1 len={len}");

            dst.fill(0xEE);
            filter_sub_ga_row(&src, &mut dst);
            assert_eq!(dst, filter_sub_scalar::<2>(&src), "bpp=2 len={len}");

            dst.fill(0xEE);
            filter_sub_rgb_row(&src, &mut dst);
            assert_eq!(dst, filter_sub_scalar::<3>(&src), "bpp=3 len={len}");

            dst.fill(0xEE);
            filter_sub_rgba_row(&src, &mut dst);
            assert_eq!(dst, filter_sub_scalar::<4>(&src), "bpp=4 len={len}");

            #[cfg(target_arch = "x86_64")]
            if std::is_x86_feature_detected!("avx2") {
                let mut avx = vec![0xDDu8; len];
                // SAFETY: AVX2 availability verified above; `avx.len() == src.len()`.
                unsafe { filter_sub_avx2::<1, 15>(&src, &mut avx) };
                assert_eq!(
                    &avx,
                    &filter_sub_scalar::<1>(&src)[1..],
                    "avx2 bpp=1 len={len}"
                );

                avx.fill(0xDD);
                // SAFETY: AVX2 availability verified above; `avx.len() == src.len()`.
                unsafe { filter_sub_avx2::<2, 14>(&src, &mut avx) };
                assert_eq!(
                    &avx,
                    &filter_sub_scalar::<2>(&src)[1..],
                    "avx2 bpp=2 len={len}"
                );

                avx.fill(0xDD);
                // SAFETY: AVX2 availability verified above; `avx.len() == src.len()`.
                unsafe { filter_sub_avx2::<3, 13>(&src, &mut avx) };
                assert_eq!(
                    &avx,
                    &filter_sub_scalar::<3>(&src)[1..],
                    "avx2 bpp=3 len={len}"
                );

                avx.fill(0xDD);
                // SAFETY: AVX2 availability verified above; `avx.len() == src.len()`.
                unsafe { filter_sub_avx2::<4, 12>(&src, &mut avx) };
                assert_eq!(
                    &avx,
                    &filter_sub_scalar::<4>(&src)[1..],
                    "avx2 bpp=4 len={len}"
                );
            }
        }
    }

    #[test]
    fn stored_indexed_png_fits_exact_capacity_with_full_transparency_table() {
        // A one-byte tRNS estimate fits the former 68 KiB pool tier, but 256 entries cross it.
        let filtered = vec![0; (228 + 1) * 300];
        let palette = [0; 3 * 256];
        let alpha = [0; 256];
        let header = png_header_len(Some((&palette, Some(&alpha))));
        assert_eq!(header, 1081);
        let needed = stored_png_exact_len(header, filtered.len()).unwrap();
        assert_eq!(needed, 69_821);

        let mut out = Vec::with_capacity(needed);
        out.extend_from_slice(&PNG_SIG);
        write_chunk(&mut out, *b"IHDR", &build_ihdr(228, 300, 8, 3));
        write_chunk(&mut out, *b"PLTE", &palette);
        write_chunk(&mut out, *b"tRNS", &alpha);
        assert_eq!(out.len(), header);

        write_stored_idat(&mut out, &filtered);
        assert_eq!(out.len(), needed);
        assert_eq!(out.capacity(), needed);
    }

    #[test]
    fn finalize_idat_chunks_splits_oversized_stream_across_valid_idat_chunks() {
        // 8x4 RGBA image (filtered = 4 * (1 + 32) = 132 bytes).
        let width = 8u32;
        let height = 4u32;
        let mut filtered = Vec::with_capacity(height as usize * (1 + width as usize * 4));
        for y in 0..height {
            filtered.push(0); // Filter::None
            for x in 0..width {
                filtered.extend_from_slice(&[
                    (x * 31) as u8,
                    (y * 63) as u8,
                    ((x + y) * 17) as u8,
                    255,
                ]);
            }
        }
        let ihdr = build_ihdr(width, height, 8, 6);

        let mut zlib = Vec::new();
        write_zlib_stored(&mut zlib, &filtered);
        let zlib_len = zlib.len();

        // Test splitting at exact divisor, non-divisor, single-byte, and exact-fit limits.
        for limit in [1usize, 7, 16, zlib_len - 1, zlib_len, zlib_len + 10] {
            let mut png = Vec::new();
            png.extend_from_slice(&PNG_SIG);
            write_chunk(&mut png, *b"IHDR", &ihdr);
            let idat_hdr = png.len();
            png.extend_from_slice(&[0, 0, 0, 0, b'I', b'D', b'A', b'T']);
            png.extend_from_slice(&zlib);
            finalize_idat_chunks_with_limit(&mut png, idat_hdr, limit);

            // Walk emitted chunks after IHDR and verify every IDAT chunk length <= limit.
            let mut pos = 33usize;
            let mut idat_count = 0usize;
            let mut reassembled = Vec::new();
            loop {
                let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
                let kind = &png[pos + 4..pos + 8];
                let payload = &png[pos + 8..pos + 8 + len];
                let crc =
                    u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
                assert_eq!(crc, crc32fast::hash(&png[pos + 4..pos + 8 + len]));
                pos += 12 + len;
                if kind == b"IDAT" {
                    assert!(len <= limit, "IDAT chunk len {len} exceeded limit {limit}");
                    idat_count += 1;
                    reassembled.extend_from_slice(payload);
                } else {
                    assert_eq!(kind, b"IEND");
                    assert_eq!(len, 0);
                    break;
                }
            }
            assert_eq!(pos, png.len());
            assert_eq!(idat_count, zlib_len.div_ceil(limit));
            assert_eq!(reassembled, zlib);

            let decoded = crate::decode(&png).expect("multi-IDAT PNG should decode");
            assert_eq!(
                (decoded.width(), decoded.height(), decoded.color_type()),
                (width, height, ColorType::Rgba)
            );
            let expected_pixels: Vec<u8> = filtered
                .chunks_exact(1 + width as usize * 4)
                .flat_map(|row| &row[1..])
                .copied()
                .collect();
            assert_eq!(decoded.pixels(), expected_pixels);
        }
    }

    #[test]
    #[should_panic(expected = "exceeds 31-bit limit")]
    fn chunk_len_bytes_rejects_above_31bit_limit() {
        let _ = chunk_len_bytes(crate::MAX_PNG_CHUNK_LEN + 1);
    }

    #[test]
    fn empty_transparent_png_rejects_zero_size() {
        assert_eq!(
            empty_transparent_png(0),
            Err(Error::InvalidDimensions {
                width: 0,
                height: 0
            })
        );
    }

    #[test]
    fn empty_transparent_png_rejects_oversized_without_panic_41() {
        for size in [u32::MAX, u32::MAX / 2, 1 << 16, 16_385] {
            assert!(matches!(
                empty_transparent_png(size),
                Err(Error::LimitExceeded { .. } | Error::InvalidDimensions { .. })
            ));
        }
    }

    #[test]
    fn empty_transparent_png_roundtrips_valid_sizes() {
        for size in [1u32, 16, 256, 512] {
            let png = empty_transparent_png(size).unwrap();
            let decoded = crate::decode(&png)
                .unwrap_or_else(|e| panic!("empty_transparent_png({size}) failed to decode: {e}"));
            assert_eq!(
                (decoded.width(), decoded.height(), decoded.channels()),
                (size, size, 4)
            );
            assert_eq!(
                decoded.pixels().len(),
                (size as usize) * (size as usize) * 4
            );
            assert!(
                decoded.pixels().iter().all(|&b| b == 0),
                "empty_transparent_png({size}) must be fully transparent"
            );
        }
    }
}

#[cfg(test)]
mod layout_overflow_tests {
    use super::*;

    const U32_MAX: usize = u32::MAX as usize;

    #[test]
    fn wasm32_rgb8_row_bytes_at_usize_max_errors_instead_of_wrapping() {
        // 1_431_655_765 * 3 == u32::MAX == 32-bit usize::MAX; `row_bytes + 1` would wrap to 0.
        assert_eq!(1_431_655_765usize * 3, U32_MAX);
        assert_eq!(scanline_layout(1_431_655_765, 1, 24, U32_MAX), None);
        assert_eq!(scanline_layout(1_431_655_765, 7, 24, U32_MAX), None);
    }

    #[test]
    fn scanlines_must_fit_isize() {
        for max in [U32_MAX, usize::MAX] {
            let limit = max / 2;
            assert_eq!(
                scanline_layout(limit - 1, 1, 8, max),
                Some((limit - 1, limit, limit - 1))
            );
            assert_eq!(scanline_layout(limit, 1, 8, max), None);
            assert_eq!(scanline_layout(1, limit / 2 + 1, 8, max), None);
        }
    }

    #[test]
    fn reservation_failure_returns_error() {
        assert!(matches!(
            Encoder::new().filter_rows(&[], 1, usize::MAX, 1),
            Err(Error::LimitExceeded { .. })
        ));
        // Output framing past `isize::MAX` (reachable from a 2 GiB buffer on 32-bit targets).
        for len in [png_len(isize::MAX as usize, 1), png_len(1, usize::MAX)] {
            assert!(matches!(
                reserve_png(&mut Vec::new(), len),
                Err(Error::LimitExceeded { .. })
            ));
        }
    }

    #[test]
    fn oversized_rows_error_for_every_bpp() {
        for max in [U32_MAX, usize::MAX] {
            for bpp in [1usize, 3, 4, 6, 8] {
                let width = max / bpp;
                assert_eq!(scanline_layout(width, 1, bpp * 8, max), None);
                // width * bpp overflowing max must also error.
                if bpp > 1 {
                    assert_eq!(scanline_layout(width + 1, 1, bpp * 8, max), None);
                }
            }
        }
    }

    #[test]
    fn sub_byte_rows_and_height_overflow_are_checked() {
        assert_eq!(
            scanline_layout(U32_MAX, 1, 1, U32_MAX),
            Some((
                U32_MAX.div_ceil(8),
                U32_MAX.div_ceil(8) + 1,
                U32_MAX.div_ceil(8)
            ))
        );
        assert_eq!(scanline_layout(U32_MAX, 1, 2, U32_MAX), None);
        assert_eq!(scanline_layout(1, U32_MAX, 8, U32_MAX), None);
        assert_eq!(scanline_layout(1, usize::MAX, 8, usize::MAX), None);
    }

    #[test]
    fn layout_raw_len_equals_filtered_minus_height() {
        for (w, h, bits) in [(1, 1, 8), (37, 5, 24), (1000, 999, 64), (3, 2, 1)] {
            let (rb, f, raw) = scanline_layout(w, h, bits, usize::MAX).unwrap();
            assert_eq!(f, (rb + 1) * h);
            assert_eq!(f.checked_sub(h), Some(raw));
        }
    }

    #[test]
    fn public_layout_rejects_huge_dims_without_panicking() {
        let max = crate::MAX_PNG_CHUNK_LEN as u32;
        for color in [
            ColorType::Gray,
            ColorType::Rgb,
            ColorType::GrayAlpha,
            ColorType::Rgba,
        ] {
            for depth in [BitDepth::Eight, BitDepth::Sixteen] {
                for (w, h) in [(max, max), (1_431_655_765, 1), (1_431_655_765, max)] {
                    let r = layout(w, h, color, depth);
                    if let Ok((bpp, rb, f)) = r {
                        assert_eq!(rb, w as usize * bpp);
                        assert_eq!(f, (rb + 1) * h as usize);
                    }
                    let r = Encoder::new().encode(&[], w, h, color, depth);
                    assert!(r.is_err());
                }
            }
        }
    }
}

#[cfg(test)]
mod encoder_tests {
    use super::*;
    use crate::decode;

    #[test]
    fn encoder_roundtrips_every_format() {
        let mut enc = Encoder::new();
        let (w, h) = (37u32, 5u32);
        for color in [
            ColorType::Gray,
            ColorType::GrayAlpha,
            ColorType::Rgb,
            ColorType::Rgba,
        ] {
            for depth in [BitDepth::Eight, BitDepth::Sixteen] {
                let bps = depth.bits() as usize / 8;
                let len = (w * h) as usize * color.channels() as usize * bps;
                let px: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
                let out = enc.encode(&px, w, h, color, depth).unwrap();
                let img = decode(&out).unwrap();
                assert_eq!((img.width(), img.height()), (w, h));
                // Decoder keeps the high byte of 16-bit samples and expands GrayAlpha.
                let hi: Vec<u8> = px.chunks_exact(bps).map(|s| s[0]).collect();
                let want: Vec<u8> = match color {
                    ColorType::GrayAlpha => hi
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .flat_map(|p| [p[0], p[0], p[0], p[1]])
                        .collect(),
                    _ => hi,
                };
                assert_eq!(img.pixels(), want, "{color:?} {depth:?}");
            }
        }
    }

    #[test]
    fn indexed_roundtrip_and_validation() {
        let mut enc = Encoder::new();
        let plte = [0, 0, 0, 255, 0, 0, 0, 255, 0];
        let idx = [0u8, 1, 2, 1, 0, 2];
        let png = enc.encode_indexed(&idx, 3, 2, &plte, None).unwrap();
        let img = decode(&png).unwrap();
        assert_eq!(img.color_type(), ColorType::Rgb);
        assert_eq!(&img.pixels()[3..6], &[255, 0, 0]);
        let png = enc
            .encode_indexed(&idx, 3, 2, &plte, Some(&[0, 255]))
            .unwrap();
        assert_eq!(decode(&png).unwrap().pixels()[3], 0);

        assert!(matches!(
            enc.encode_indexed(&[3], 1, 1, &plte, None),
            Err(Error::InvalidPalette { .. })
        ));
        assert!(matches!(
            enc.encode_indexed(&[0], 1, 1, &plte[..4], None),
            Err(Error::InvalidPalette { .. })
        ));
        assert!(matches!(
            enc.encode_indexed(&[0], 1, 1, &plte, Some(&[0; 4])),
            Err(Error::InvalidPalette { .. })
        ));
    }

    #[test]
    fn indexed_filtered_roundtrip_and_validation() {
        let palette = [0, 0, 0, 255, 0, 0];
        // Each row reconstructs to [1, 0]. Sub's 255 is a delta.
        let rows = [0, 1, 0, 1, 1, 255, 2, 0, 0, 3, 1, 0, 4, 0, 0];
        let png = encode_indexed_filtered(&rows, 2, 5, &palette, Some(&[0])).unwrap();
        assert_eq!(
            decode(&png).unwrap().pixels(),
            [255, 0, 0, 255, 0, 0, 0, 0].repeat(5)
        );
        let mut enc = Encoder::new();
        assert_eq!(
            enc.encode_indexed_filtered(&[0, 1, 5, 0], 1, 2, &palette, None),
            Err(Error::InvalidFilterType(5))
        );
        assert!(matches!(
            enc.encode_indexed_filtered(&[0, 1], 1, 1, &palette, Some(&[0; 3])),
            Err(Error::InvalidPalette { .. })
        ));
        assert!(matches!(
            enc.encode_indexed_filtered(&[0, 1], 1, 1, &palette[..4], None),
            Err(Error::InvalidPalette { .. })
        ));
    }

    /// Chunk types of a well-framed PNG, in order.
    fn chunk_types(png: &[u8]) -> Vec<[u8; 4]> {
        let mut types = Vec::new();
        let mut pos = PNG_SIG.len();
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            types.push(png[pos + 4..pos + 8].try_into().unwrap());
            pos += 12 + len;
        }
        assert_eq!(pos, png.len());
        types
    }

    #[test]
    fn empty_trns_is_omitted_on_every_indexed_entry_point() {
        let mut enc = Encoder::new();
        let plte = [0, 0, 0, 255, 0, 0, 0, 255, 0];
        let idx = [0u8, 1, 2, 1, 0, 2];
        let want = [*b"IHDR", *b"PLTE", *b"IDAT", *b"IEND"];
        let opaque = enc.encode_indexed(&idx, 3, 2, &plte, None).unwrap();

        let png = enc.encode_indexed(&idx, 3, 2, &plte, Some(&[])).unwrap();
        assert_eq!(chunk_types(&png), want);
        assert_eq!(png, opaque);

        assert_eq!(
            encode_indexed(&idx, 3, 2, &plte, Some(&[])).unwrap(),
            opaque
        );
        // A non-empty table is still written.
        let png = enc.encode_indexed(&idx, 3, 2, &plte, Some(&[0])).unwrap();
        assert_eq!(
            chunk_types(&png),
            [*b"IHDR", *b"PLTE", *b"tRNS", *b"IDAT", *b"IEND"]
        );
    }

    #[test]
    fn rejects_bad_inputs() {
        let mut enc = Encoder::new();
        let err = enc
            .encode(&[0; 5], 2, 1, ColorType::Rgb, BitDepth::Eight)
            .unwrap_err();
        assert_eq!(
            err,
            Error::InvalidBufferLength {
                expected: 6,
                actual: 5
            }
        );
        assert!(matches!(
            enc.encode(&[], 0, 1, ColorType::Gray, BitDepth::Eight),
            Err(Error::InvalidDimensions { .. })
        ));
        assert!(matches!(
            enc.encode(&[0], 1, 1, ColorType::Gray, BitDepth::Four),
            Err(Error::UnsupportedFormat { .. })
        ));
        assert!(matches!(
            enc.encode(&[0], 1, 1, ColorType::Indexed, BitDepth::Eight),
            Err(Error::UnsupportedFormat { .. })
        ));
        assert_eq!(
            enc.encode_filtered(&[5, 0], 1, 1, ColorType::Gray, BitDepth::Eight),
            Err(Error::InvalidFilterType(5))
        );
        let out = enc
            .encode_filtered(&[4, 9], 1, 1, ColorType::Gray, BitDepth::Eight)
            .unwrap();
        assert_eq!(decode(&out).unwrap().pixels(), [9]);
    }

    #[test]
    fn public_encoders_validate_dimensions_and_lengths() {
        use {BitDepth::Eight, ColorType::Gray};
        for (w, h) in [
            (0, 1),
            (1, 0),
            (1 << 31, 1),
            (1, 1 << 31),
            (u32::MAX, u32::MAX),
        ] {
            for result in [
                encode(&[], w, h, Format::Gray8),
                ImageView::rgba8(&[], w, h).encode(),
                encode_filtered(&[], w, h, Gray, Eight),
                encode_indexed(&[], w, h, &[0; 3], None),
                encode_indexed_filtered(&[], w, h, &[0; 3], None),
            ] {
                assert_eq!(
                    result,
                    Err(Error::InvalidDimensions {
                        width: w,
                        height: h
                    })
                );
            }
        }
        for n in [1, 3] {
            for result in [
                encode(&vec![0; n], 2, 1, Format::Gray8),
                encode_indexed(&vec![0; n], 2, 1, &[0; 3], None),
                encode_indexed_filtered(&vec![0; n], 1, 1, &[0; 3], None),
                encode_filtered(&vec![0; n], 1, 1, Gray, Eight),
            ] {
                assert_eq!(
                    result,
                    Err(Error::InvalidBufferLength {
                        expected: 2,
                        actual: n
                    })
                );
            }
        }
        // Over the decoder's limit once expanded to RGBA, but valid to encode.
        for (result, expected) in [
            (encode(&[], 1 << 27, 1, Format::GrayAlpha8), 1 << 28),
            (
                encode_indexed(&[], 70_000_000, 1, &[0; 3], Some(&[0])),
                70_000_000,
            ),
            (
                encode_indexed_filtered(&[], 70_000_000, 1, &[0; 3], Some(&[0])),
                70_000_001,
            ),
        ] {
            assert_eq!(
                result,
                Err(Error::InvalidBufferLength {
                    expected,
                    actual: 0
                })
            );
        }
        assert!(matches!(
            encode_filtered(
                &[],
                i32::MAX as u32,
                i32::MAX as u32,
                ColorType::Rgba,
                BitDepth::Sixteen,
            ),
            Err(Error::LimitExceeded { .. })
        ));
    }

    #[test]
    fn encodes_images_above_decoder_limit() {
        // Transparent indices decode to RGBA, so these 64 MiB of indices are just
        // over MAX_DECODED_BYTES once decoded. 0.2.0 refused to encode them.
        let (w, h) = (8193u32, 8192u32);
        assert!(w as usize * h as usize * 4 > crate::MAX_DECODED_BYTES);
        let rows = vec![0; (w as usize + 1) * h as usize];
        let png = encode_indexed_filtered(&rows, w, h, &[0; 3], Some(&[0])).unwrap();
        // The compressor's 64 MiB reservation is not kept for a small PNG.
        assert_eq!(png.capacity(), png.len());
        assert!(matches!(decode(&png), Err(Error::LimitExceeded { .. })));
        // pnjet's decoder cannot be raised past its limit, so inflate the stream.
        assert_eq!(png[16..24], [w.to_be_bytes(), h.to_be_bytes()].concat());
        let mut idat = Vec::new();
        let mut pos = PNG_SIG.len();
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let chunk = &png[pos + 4..pos + 8 + len];
            let crc = &png[pos + 8 + len..pos + 12 + len];
            assert_eq!(crc, crc32fast::hash(chunk).to_be_bytes());
            if chunk.starts_with(b"IDAT") {
                idat.extend_from_slice(&chunk[4..]);
            }
            pos += 12 + len;
        }
        assert_eq!(crate::inflate_zlib(&idat, rows.len()).unwrap(), rows);
    }

    #[test]
    fn encoder_releases_large_png_buffer() {
        let mut enc = Encoder::new();
        // Over 8 MiB of rows, so the compression buffer outgrows the cap.
        let (w, h) = (4096u32, 2049u32);
        assert!((w as usize + 1) * h as usize > MAX_RETAINED_PNG_BUFFER);
        let rows = vec![0; (w as usize + 1) * h as usize];
        let png = enc.encode_filtered(&rows, w, h, ColorType::Gray, BitDepth::Eight);
        assert_eq!(decode(&png.unwrap()).unwrap().width(), w);
        assert_eq!(enc.png.capacity(), 0);
        // A small image still encodes, and natively its buffer is kept for reuse.
        let png = enc
            .encode_filtered(&[0, 7], 1, 1, ColorType::Gray, BitDepth::Eight)
            .unwrap();
        assert_eq!(decode(&png).unwrap().pixels(), [7]);
        assert_eq!(png.capacity(), png.len());
        assert_eq!(enc.png.capacity() > 0, cfg!(not(target_arch = "wasm32")));
    }

    #[test]
    fn filtered_formats_and_row_boundaries() {
        use {BitDepth::*, ColorType::*};
        for color in [Gray, GrayAlpha, Rgb, Rgba, Indexed] {
            for depth in [One, Two, Four, Eight, Sixteen] {
                let stride =
                    1 + (9 * usize::from(color.channels()) * usize::from(depth.bits())).div_ceil(8);
                let mut rows = vec![0; stride * 2];
                let result = encode_filtered(&rows, 9, 2, color, depth);
                if color == Indexed || (color != Gray && depth.bits() < 8) {
                    assert!(matches!(result, Err(Error::UnsupportedFormat { .. })));
                    continue;
                }
                assert_eq!(decode(&result.unwrap()).unwrap().width(), 9);
                rows[stride] = 255;
                assert_eq!(
                    encode_filtered(&rows, 9, 2, color, depth),
                    Err(Error::InvalidFilterType(255))
                );
            }
        }
    }

    #[test]
    fn indexed_palette_bounds() {
        for palette in [&[][..], &[0; 2], &[0; 769], &[0; 771]] {
            assert!(matches!(
                encode_indexed(&[0], 1, 1, palette, None),
                Err(Error::InvalidPalette { .. })
            ));
        }
        let png = encode_indexed(&[255], 1, 1, &[7; 768], Some(&[1; 256])).unwrap();
        assert_eq!(decode(&png).unwrap().pixels(), [7, 7, 7, 1]);
    }
}
