//! Bounded PNG decoder using flate2 with zlib-rs for inflation and crc32fast for chunk CRCs.
//!
//! Supports 1/2/4/8/16-bit Grayscale, RGB, Indexed (`PLTE` + `tRNS`), GrayAlpha, and RGBA
//! (both non-interlaced and Adam7 interlaced), enforcing `MAX_DECODED_BYTES` before
//! allocating scanline or pixel buffers.

#[cfg(target_arch = "x86_64")]
use crate::simd_intrinsics::__m128i;
use std::borrow::Cow;
use std::iter::zip;

use crate::{ColorType, DecodedImage, Error, MAX_DECODED_BYTES, inflate_zlib_into};

fn chunk_err(reason: &'static str) -> Error {
    Error::InvalidChunk { reason }
}

const PNG_SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_PNG_DIM: u32 = i32::MAX as u32;

const ADAM7_X0: [u32; 7] = [0, 4, 0, 2, 0, 1, 0];
const ADAM7_Y0: [u32; 7] = [0, 0, 4, 0, 2, 0, 1];
const ADAM7_XSTEP: [u32; 7] = [8, 8, 4, 4, 2, 2, 1];
const ADAM7_YSTEP: [u32; 7] = [8, 8, 8, 4, 4, 2, 2];

#[derive(Clone, Copy)]
struct Ihdr {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    interlace: u8,
}

impl Ihdr {
    fn sample_channels(self) -> usize {
        match self.color_type {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 0,
        }
    }

    fn bits_per_pixel(self) -> usize {
        self.sample_channels() * (self.bit_depth as usize)
    }

    fn filter_bpp(self) -> usize {
        self.bits_per_pixel().div_ceil(8).max(1)
    }
}

#[inline(always)]
pub(crate) fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a = a as i32;
    let b = b as i32;
    let c = c as i32;
    let da = b - c;
    let db = a - c;
    let pa = da.abs();
    let pb = db.abs();
    let pc = (da + db).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn paeth_step_sse2(a: __m128i, b: __m128i, c: __m128i) -> __m128i {
    use crate::simd_intrinsics::*;
    // SAFETY: SSE2 is guaranteed on x86_64.
    unsafe {
        // Baseline SSE2: abs(x) = max(x, -x) in 4x i16 lanes.
        let da = _mm_sub_epi16(b, c);
        let db = _mm_sub_epi16(a, c);
        let dc = _mm_add_epi16(da, db);
        let zero = _mm_setzero_si128();
        let pa = _mm_max_epi16(da, _mm_sub_epi16(zero, da));
        let pb = _mm_max_epi16(db, _mm_sub_epi16(zero, db));
        let pc = _mm_max_epi16(dc, _mm_sub_epi16(zero, dc));

        // Exact PNG tie-breaking: pa <= pb && pa <= pc -> a; else pb <= pc -> b; else c.
        let min_ab = _mm_min_epi16(pa, pb);
        let min_abc = _mm_min_epi16(min_ab, pc);
        let mask_a = _mm_cmpeq_epi16(pa, min_abc);
        let mask_b = _mm_andnot_si128(mask_a, _mm_cmpeq_epi16(pb, min_abc));
        let mask_ab = _mm_or_si128(mask_a, mask_b);
        _mm_or_si128(
            _mm_or_si128(_mm_and_si128(mask_a, a), _mm_and_si128(mask_b, b)),
            _mm_andnot_si128(mask_ab, c),
        )
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn unfilter_sub4_sse2(row: &mut [u8]) {
    use crate::simd_intrinsics::*;
    // SAFETY: SSE2 is guaranteed on x86_64; each 4-byte chunk is in-bounds of `row`.
    unsafe {
        let mut a = _mm_setzero_si128();
        for chunk in row.as_chunks_mut::<4>().0 {
            let cur = _mm_cvtsi32_si128(i32::from_ne_bytes(*chunk));
            a = _mm_add_epi8(a, cur);
            chunk.copy_from_slice(&_mm_cvtsi128_si32(a).to_ne_bytes());
        }
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn unfilter_avg4_sse2(row: &mut [u8], prev: &[u8]) {
    use crate::simd_intrinsics::*;
    // SAFETY: SSE2 is guaranteed on x86_64; `row` and `prev` are zipped in 4-byte chunks.
    unsafe {
        let zero = _mm_setzero_si128();
        let mut a = zero;
        for (rc, pc) in zip(row.as_chunks_mut::<4>().0, prev.as_chunks::<4>().0) {
            let b = _mm_unpacklo_epi8(_mm_cvtsi32_si128(i32::from_ne_bytes(*pc)), zero);
            let cur = _mm_unpacklo_epi8(_mm_cvtsi32_si128(i32::from_ne_bytes(*rc)), zero);
            let avg = _mm_srli_epi16::<1>(_mm_add_epi16(a, b));
            let sum = _mm_add_epi8(cur, avg);
            a = _mm_and_si128(sum, _mm_set1_epi16(0x00FF));
            let packed = _mm_packus_epi16(a, zero);
            rc.copy_from_slice(&_mm_cvtsi128_si32(packed).to_ne_bytes());
        }
    }
}

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128"),
    all(
        target_arch = "aarch64",
        target_endian = "little",
        target_feature = "neon"
    )
))]
#[inline(always)]
fn load_px_u32<const BPP: usize>(px: &[u8]) -> u32 {
    const { assert!(BPP == 3 || BPP == 4) };
    if BPP == 4 {
        u32::from_ne_bytes([px[0], px[1], px[2], px[3]])
    } else {
        u32::from_ne_bytes([px[0], px[1], px[2], 0])
    }
}

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128"),
    all(
        target_arch = "aarch64",
        target_endian = "little",
        target_feature = "neon"
    )
))]
#[inline(always)]
fn store_px_u32<const BPP: usize>(dst: &mut [u8], val: u32) {
    const { assert!(BPP == 3 || BPP == 4) };
    let out = val.to_ne_bytes();
    dst[..BPP].copy_from_slice(&out[..BPP]);
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn unfilter_paeth_sse2<const BPP: usize>(row: &mut [u8], prev: &[u8]) {
    use crate::simd_intrinsics::*;
    // SAFETY: SSE2 is guaranteed on x86_64; `row` and `prev` are zipped in `BPP`-byte chunks.
    unsafe {
        let zero = _mm_setzero_si128();
        let mask_ff = _mm_set1_epi16(0x00FF);
        let mut a = zero;
        let mut c = zero;
        for (rc, pc) in zip(row.as_chunks_mut::<BPP>().0, prev.as_chunks::<BPP>().0) {
            let b = _mm_unpacklo_epi8(_mm_cvtsi32_si128(load_px_u32::<BPP>(pc) as i32), zero);
            let cur = _mm_unpacklo_epi8(_mm_cvtsi32_si128(load_px_u32::<BPP>(rc) as i32), zero);
            let pred = paeth_step_sse2(a, b, c);
            a = _mm_and_si128(_mm_add_epi16(cur, pred), mask_ff);
            c = b;
            let packed = _mm_packus_epi16(a, zero);
            store_px_u32::<BPP>(rc, _mm_cvtsi128_si32(packed) as u32);
        }
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_endian = "little",
    target_feature = "neon"
))]
#[inline(always)]
fn paeth_step_neon(
    a: std::arch::aarch64::int16x4_t,
    b: std::arch::aarch64::int16x4_t,
    c: std::arch::aarch64::int16x4_t,
) -> std::arch::aarch64::int16x4_t {
    use std::arch::aarch64::*;
    // SAFETY: Compiled only when `target_feature = "neon"` is enabled on `aarch64`.
    unsafe {
        let da = vsub_s16(b, c);
        let db = vsub_s16(a, c);
        let pa = vabs_s16(da);
        let pb = vabs_s16(db);
        let pc = vabs_s16(vadd_s16(da, db));
        let min_abc = vmin_s16(vmin_s16(pa, pb), pc);
        let mask_a = vceq_s16(pa, min_abc);
        let mask_b = vceq_s16(pb, min_abc);
        vbsl_s16(mask_a, a, vbsl_s16(mask_b, b, c))
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_endian = "little",
    target_feature = "neon"
))]
// Little-endian only: `vcreate_u8` / `vget_lane_u32` lane order assumes LE byte order (#26).
fn unfilter_paeth_neon<const BPP: usize>(row: &mut [u8], prev: &[u8]) {
    use std::arch::aarch64::*;
    // SAFETY: Compiled only when `target_feature = "neon"` is enabled on `aarch64`;
    // `row` and `prev` are zipped in `BPP`-byte chunks.
    unsafe {
        let mut a = vdup_n_s16(0);
        let mut c = vdup_n_s16(0);
        let mask_ff = vdup_n_s16(0x00FF);
        for (rc, pc) in zip(row.as_chunks_mut::<BPP>().0, prev.as_chunks::<BPP>().0) {
            let b_u8 = vcreate_u8(load_px_u32::<BPP>(pc) as u64);
            let cur_u8 = vcreate_u8(load_px_u32::<BPP>(rc) as u64);
            let b = vreinterpret_s16_u16(vget_low_u16(vmovl_u8(b_u8)));
            let cur = vreinterpret_s16_u16(vget_low_u16(vmovl_u8(cur_u8)));
            let pred = paeth_step_neon(a, b, c);
            a = vand_s16(vadd_s16(cur, pred), mask_ff);
            c = b;
            let packed = vqmovun_s16(vcombine_s16(a, a));
            store_px_u32::<BPP>(rc, vget_lane_u32(vreinterpret_u32_u8(packed), 0));
        }
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod wasm {
    use super::{load_px_u32, store_px_u32, zip};
    use core::arch::wasm32::*;

    pub(super) fn sub4(row: &mut [u8]) {
        let (blocks, tail) = row.as_chunks_mut::<16>();
        let zero = u8x16_splat(0);
        let mut left = zero;
        for block in blocks {
            // SAFETY: Each block is exactly 16 bytes and the accesses allow unaligned pointers.
            unsafe {
                let x = v128_load(block.as_ptr().cast());
                // Four parallel channel prefix sums, shifting by one then two pixels.
                let x = u8x16_add(x, i32x4_shuffle::<3, 4, 5, 6>(zero, x));
                let x = u8x16_add(x, i32x4_shuffle::<0, 1, 4, 5>(zero, x));
                let out = u8x16_add(x, left);
                v128_store(block.as_mut_ptr().cast(), out);
                left = u32x4_splat(u32x4_extract_lane::<3>(out));
            }
        }
        for pixel in tail.as_chunks_mut::<4>().0 {
            left = u8x16_add(left, u32x4_splat(u32::from_ne_bytes(*pixel)));
            *pixel = u32x4_extract_lane::<0>(left).to_ne_bytes();
        }
    }

    pub(super) fn avg4(row: &mut [u8], prev: &[u8]) {
        let mut a = u8x16_splat(0);
        for (rc, pc) in zip(row.as_chunks_mut::<4>().0, prev.as_chunks::<4>().0) {
            let b = u32x4_splat(u32::from_ne_bytes(*pc));
            // WASM rounds up. Subtract the low bit of the sum for PNG's floor.
            let odd = v128_and(v128_xor(a, b), u8x16_splat(1));
            let avg = u8x16_sub(u8x16_avgr(a, b), odd);
            a = u8x16_add(u32x4_splat(u32::from_ne_bytes(*rc)), avg);
            *rc = u32x4_extract_lane::<0>(a).to_ne_bytes();
        }
    }

    pub(super) fn paeth<const BPP: usize>(row: &mut [u8], prev: &[u8]) {
        let mut a = i16x8_splat(0);
        let mut c = a;
        for (rc, pc) in zip(row.as_chunks_mut::<BPP>().0, prev.as_chunks::<BPP>().0) {
            let b = u16x8_extend_low_u8x16(u32x4_splat(load_px_u32::<BPP>(pc)));
            let da = i16x8_sub(b, c);
            let db = i16x8_sub(a, c);
            let pa = i16x8_abs(da);
            let pb = i16x8_abs(db);
            let pc = i16x8_abs(i16x8_add(da, db));
            let min = i16x8_min(i16x8_min(pa, pb), pc);
            // Select a last so it wins every tie, then b over c.
            let bc = v128_bitselect(b, c, i16x8_eq(pb, min));
            let pred = v128_bitselect(a, bc, i16x8_eq(pa, min));
            let cur = u32x4_splat(load_px_u32::<BPP>(rc));
            let out = u8x16_add(cur, u8x16_narrow_i16x8(pred, pred));
            store_px_u32::<BPP>(rc, u32x4_extract_lane::<0>(out));
            a = u16x8_extend_low_u8x16(out);
            c = b;
        }
    }
}

#[inline(always)]
pub(crate) fn unfilter_sub_n<const BPP: usize>(row: &mut [u8]) {
    let mut acc = [0u8; BPP];
    for c in row.as_chunks_mut::<BPP>().0 {
        for k in 0..BPP {
            acc[k] = acc[k].wrapping_add(c[k]);
            c[k] = acc[k];
        }
    }
}

#[inline(always)]
fn unfilter_avg_first_n<const BPP: usize>(row: &mut [u8]) {
    let mut acc = [0u8; BPP];
    for c in row.as_chunks_mut::<BPP>().0 {
        for k in 0..BPP {
            acc[k] = c[k].wrapping_add(acc[k] >> 1);
            c[k] = acc[k];
        }
    }
}

#[inline(always)]
pub(crate) fn unfilter_avg_n<const BPP: usize>(row: &mut [u8], prev: &[u8]) {
    let mut acc = [0u16; BPP];
    for (rc, pc) in zip(row.as_chunks_mut::<BPP>().0, prev.as_chunks::<BPP>().0) {
        for k in 0..BPP {
            let v = rc[k].wrapping_add(((acc[k] + pc[k] as u16) >> 1) as u8);
            rc[k] = v;
            acc[k] = v as u16;
        }
    }
}

#[inline(always)]
fn unfilter_paeth_scalar_n<const BPP: usize>(row: &mut [u8], prev: &[u8]) {
    let mut a = [0u8; BPP];
    let mut c = [0u8; BPP];
    for (rc, pc) in zip(row.as_chunks_mut::<BPP>().0, prev.as_chunks::<BPP>().0) {
        for k in 0..BPP {
            let b = pc[k];
            let v = rc[k].wrapping_add(paeth_predictor(a[k], b, c[k]));
            rc[k] = v;
            a[k] = v;
            c[k] = b;
        }
    }
}

fn unfilter_sub(row: &mut [u8], bpp: usize) {
    match bpp {
        1 => unfilter_sub_n::<1>(row),
        3 => unfilter_sub_n::<3>(row),
        4 => {
            #[cfg(target_arch = "x86_64")]
            unfilter_sub4_sse2(row);
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            wasm::sub4(row);
            #[cfg(not(any(
                target_arch = "x86_64",
                all(target_arch = "wasm32", target_feature = "simd128")
            )))]
            unfilter_sub_n::<4>(row);
        }
        _ => {
            for i in bpp..row.len() {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
    }
}

fn unfilter_avg(row: &mut [u8], prev: &[u8], bpp: usize) {
    if prev.is_empty() {
        match bpp {
            1 => unfilter_avg_first_n::<1>(row),
            3 => unfilter_avg_first_n::<3>(row),
            4 => unfilter_avg_first_n::<4>(row),
            _ => {
                for i in bpp..row.len() {
                    row[i] = row[i].wrapping_add(row[i - bpp] >> 1);
                }
            }
        }
        return;
    }

    match bpp {
        1 => unfilter_avg_n::<1>(row, prev),
        3 => unfilter_avg_n::<3>(row, prev),
        4 => {
            #[cfg(target_arch = "x86_64")]
            unfilter_avg4_sse2(row, prev);
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            wasm::avg4(row, prev);
            #[cfg(not(any(
                target_arch = "x86_64",
                all(target_arch = "wasm32", target_feature = "simd128")
            )))]
            unfilter_avg_n::<4>(row, prev);
        }
        _ => {
            let head = bpp.min(row.len());
            for i in 0..head {
                row[i] = row[i].wrapping_add(prev[i] >> 1);
            }
            for i in head..row.len() {
                row[i] = row[i].wrapping_add(((row[i - bpp] as u16 + prev[i] as u16) >> 1) as u8);
            }
        }
    }
}

fn unfilter_paeth(row: &mut [u8], prev: &[u8], bpp: usize) {
    // Row 0 (`prev` empty): `b = c = 0`, so `paeth_predictor(a, 0, 0) == a` (identical to Sub).
    if prev.is_empty() {
        unfilter_sub(row, bpp);
        return;
    }

    match bpp {
        1 => unfilter_paeth_scalar_n::<1>(row, prev),
        3 => {
            #[cfg(target_arch = "x86_64")]
            unfilter_paeth_sse2::<3>(row, prev);
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            wasm::paeth::<3>(row, prev);
            #[cfg(all(
                target_arch = "aarch64",
                target_endian = "little",
                target_feature = "neon"
            ))]
            unfilter_paeth_neon::<3>(row, prev);
            #[cfg(not(any(
                target_arch = "x86_64",
                all(target_arch = "wasm32", target_feature = "simd128"),
                all(
                    target_arch = "aarch64",
                    target_endian = "little",
                    target_feature = "neon"
                )
            )))]
            unfilter_paeth_scalar_n::<3>(row, prev);
        }
        4 => {
            #[cfg(target_arch = "x86_64")]
            unfilter_paeth_sse2::<4>(row, prev);
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            wasm::paeth::<4>(row, prev);
            #[cfg(all(
                target_arch = "aarch64",
                target_endian = "little",
                target_feature = "neon"
            ))]
            unfilter_paeth_neon::<4>(row, prev);
            #[cfg(not(any(
                target_arch = "x86_64",
                all(target_arch = "wasm32", target_feature = "simd128"),
                all(
                    target_arch = "aarch64",
                    target_endian = "little",
                    target_feature = "neon"
                )
            )))]
            unfilter_paeth_scalar_n::<4>(row, prev);
        }
        _ => {
            let head = bpp.min(row.len());
            for i in 0..head {
                row[i] = row[i].wrapping_add(prev[i]);
            }
            for i in head..row.len() {
                row[i] = row[i].wrapping_add(paeth_predictor(row[i - bpp], prev[i], prev[i - bpp]));
            }
        }
    }
}

fn unfilter_scanline(filter: u8, row: &mut [u8], prev: &[u8], bpp: usize) -> Result<(), Error> {
    match filter {
        0 => Ok(()),
        1 => {
            unfilter_sub(row, bpp);
            Ok(())
        }
        2 => {
            if !prev.is_empty() {
                for (dst, &up) in row.iter_mut().zip(prev.iter()) {
                    *dst = dst.wrapping_add(up);
                }
            }
            Ok(())
        }
        3 => {
            unfilter_avg(row, prev, bpp);
            Ok(())
        }
        4 => {
            unfilter_paeth(row, prev, bpp);
            Ok(())
        }
        other => Err(Error::InvalidFilterType(other)),
    }
}

/// Read dimensions from a PNG prefix of at least 29 bytes (through the IHDR
/// payload). Check the header CRC when all 33 bytes are present. Later chunks
/// are only checked by the full decoder.
pub fn dimensions(src: &[u8]) -> Result<(u32, u32), Error> {
    let ihdr = read_ihdr(src)?;
    Ok((ihdr.width, ihdr.height))
}

fn read_ihdr(src: &[u8]) -> Result<Ihdr, Error> {
    read_ihdr_limited(src, MAX_DECODED_BYTES)
}

fn read_ihdr_limited(src: &[u8], max_bytes: usize) -> Result<Ihdr, Error> {
    let Some(prefix) = src.first_chunk::<29>() else {
        return Err(Error::Truncated { what: "header" });
    };
    if prefix[..8] != PNG_SIG {
        return Err(Error::InvalidSignature);
    }
    if prefix[8..12] != 13u32.to_be_bytes() || &prefix[12..16] != b"IHDR" {
        return Err(Error::InvalidHeader {
            reason: "expected 13-byte IHDR as first chunk",
        });
    }
    if let Some(crc) = src[29..].first_chunk::<4>()
        && crc32fast::hash(&prefix[12..]) != u32::from_be_bytes(*crc)
    {
        return Err(Error::CrcMismatch { chunk: *b"IHDR" });
    }
    validate_ihdr(&prefix[16..], max_bytes)
}

fn validate_ihdr(data: &[u8], max_bytes: usize) -> Result<Ihdr, Error> {
    if data.len() != 13 {
        return Err(Error::InvalidHeader {
            reason: "invalid IHDR length",
        });
    }
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let bit_depth = data[8];
    let color_type = data[9];
    let compression = data[10];
    let filter = data[11];
    let interlace = data[12];

    if width == 0 || height == 0 || width > MAX_PNG_DIM || height > MAX_PNG_DIM {
        return Err(Error::InvalidDimensions { width, height });
    }
    let valid_combo = matches!(
        (color_type, bit_depth),
        (0, 1 | 2 | 4 | 8 | 16) | (2, 8 | 16) | (3, 1 | 2 | 4 | 8) | (4, 8 | 16) | (6, 8 | 16)
    );
    if !valid_combo {
        return Err(Error::UnsupportedFormat {
            color_type,
            bit_depth,
        });
    }
    if compression != 0 || filter != 0 || interlace > 1 {
        return Err(Error::InvalidHeader {
            reason: "unsupported compression, filter or interlace method",
        });
    }
    // Header-level bound using the smallest output layout this color type can
    // decode to (Gray -> 1 channel, RGB/Indexed -> 3, GrayAlpha/RGBA -> 4).
    // Whether `tRNS` widens the output to RGBA is unknown until later chunks,
    // so `decode_png_image` re-checks the exact size before allocating.
    let min_out_channels: usize = match color_type {
        0 => 1,
        2 | 3 => 3,
        _ => 4,
    };
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(min_out_channels))
        .filter(|&b| b > 0 && b <= max_bytes)
        .ok_or(Error::LimitExceeded {
            what: "decoded output",
        })?;

    Ok(Ihdr {
        width,
        height,
        bit_depth,
        color_type,
        interlace,
    })
}

// Each nonempty pass row has at least one pixel. Even with Adam7, each
// pixel occurs once and costs at most twice its output bytes (16-bit
// samples) plus one filter byte. Packed samples need at most one byte each.
const MAX_FILTERED_BYTES: usize = 3 * MAX_DECODED_BYTES;

fn max_idat_bytes(filtered: usize, ihdr: &Ihdr) -> usize {
    // Allow a stored block and a sync flush per scanline, in addition to
    // deflate expansion and fixed framing slack. Adam7 has at most seven
    // pass rows per image row. Keep an absolute ceiling on IDAT collection.
    let rows = (ihdr.height as usize).saturating_mul(if ihdr.interlace == 0 { 1 } else { 7 });
    filtered
        .saturating_add(filtered / 8)
        .saturating_add(rows.saturating_mul(12))
        .saturating_add(1024)
        .min(MAX_FILTERED_BYTES)
}

// The bit count can exceed usize on 32-bit targets even for a valid row.
// IHDR validation bounds width by MAX_DECODED_BYTES and bpp by 64.
fn scanline_bytes(width: usize, bpp_bits: usize) -> usize {
    (width as u64 * bpp_bits as u64).div_ceil(8) as usize
}

/// Exact size of the inflated (filtered) IDAT data implied by the header.
fn expected_filtered_bytes(ihdr: &Ihdr) -> Result<usize, Error> {
    let bpp_bits = ihdr.bits_per_pixel();
    if ihdr.interlace == 0 {
        pass_filtered_bytes(ihdr.width, ihdr.height, bpp_bits)
    } else {
        let mut sum = Some(0usize);
        for p in 0..7 {
            let pw = ihdr
                .width
                .saturating_sub(ADAM7_X0[p])
                .div_ceil(ADAM7_XSTEP[p]);
            let ph = ihdr
                .height
                .saturating_sub(ADAM7_Y0[p])
                .div_ceil(ADAM7_YSTEP[p]);
            sum = sum.and_then(|acc| acc.checked_add(pass_filtered_bytes(pw, ph, bpp_bits)?));
        }
        sum
    }
    .filter(|&b| b > 0 && b <= MAX_FILTERED_BYTES)
    .ok_or(Error::LimitExceeded {
        what: "filtered scanline buffer",
    })
}

fn pass_filtered_bytes(pw: u32, ph: u32, bpp_bits: usize) -> Option<usize> {
    if pw == 0 || ph == 0 {
        return Some(0);
    }
    let row_bytes = scanline_bytes(pw as usize, bpp_bits);
    (ph as usize).checked_mul(row_bytes.checked_add(1)?)
}

#[inline(always)]
fn read_packed_sample(row: &[u8], x: usize, bit_depth: u8) -> u8 {
    match bit_depth {
        1 => (row[x >> 3] >> (7 - (x & 7))) & 1,
        2 => (row[x >> 2] >> (6 - ((x & 3) << 1))) & 3,
        4 => (row[x >> 1] >> (4 - ((x & 1) << 2))) & 0x0F,
        8 => row[x],
        _ => 0,
    }
}

/// Expand one unfiltered indexed scanline through `lut` into `dst` (`ch` is 3
/// for RGB output, 4 for RGBA). Returns `false` if any index is `>= pal_len`.
fn expand_indexed_row(
    row: &[u8],
    dst: &mut [u8],
    lut: &[[u8; 4]; 256],
    pal_len: usize,
    bit_depth: u8,
    ch: usize,
) -> bool {
    let mut max_idx = 0usize;
    macro_rules! fill {
        ($idx:expr) => {{
            let mut idx_iter = $idx;
            if ch == 4 {
                for d in dst.as_chunks_mut::<4>().0 {
                    let i = idx_iter.next().unwrap_or(0) as usize;
                    max_idx = max_idx.max(i);
                    *d = lut[i];
                }
            } else {
                for d in dst.as_chunks_mut::<3>().0 {
                    let i = idx_iter.next().unwrap_or(0) as usize;
                    max_idx = max_idx.max(i);
                    let e = lut[i];
                    *d = [e[0], e[1], e[2]];
                }
            }
        }};
    }
    if bit_depth == 8 {
        fill!(row.iter().copied());
    } else {
        let px = dst.len() / ch;
        fill!((0..px).map(|x| read_packed_sample(row, x, bit_depth)));
    }
    pal_len > max_idx
}

#[inline(always)]
fn scale_subbyte_gray(val: u8, bit_depth: u8) -> u8 {
    match bit_depth {
        1 => val * 255,
        2 => val * 85,
        4 => val * 17,
        _ => val,
    }
}

fn next_chunk<'a>(chunks: &mut &'a [u8]) -> Result<(&'a [u8; 4], &'a [u8]), Error> {
    let Some((len, rest)) = chunks.split_first_chunk::<4>() else {
        return Err(Error::Truncated {
            what: "stream (missing IEND)",
        });
    };
    let raw_len = u32::from_be_bytes(*len);
    if raw_len > crate::MAX_PNG_CHUNK_LEN as u32 {
        return Err(Error::InvalidChunk {
            reason: "chunk length exceeds 31-bit limit (2^31 - 1)",
        });
    }
    let len = raw_len as usize;
    let truncated = || Error::Truncated { what: "chunk" };
    let (kind, rest) = rest.split_first_chunk::<4>().ok_or_else(truncated)?;
    if !kind.iter().all(u8::is_ascii_alphabetic) {
        return Err(Error::InvalidChunk {
            reason: "chunk type must be 4 ASCII letters",
        });
    }
    let (payload, rest) = rest.split_at_checked(len).ok_or_else(truncated)?;
    let (crc, rest) = rest.split_first_chunk::<4>().ok_or_else(truncated)?;
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(kind);
    hasher.update(payload);
    if hasher.finalize() != u32::from_be_bytes(*crc) {
        return Err(Error::CrcMismatch { chunk: *kind });
    }
    *chunks = rest;
    Ok((kind, payload))
}

/// Decode a PNG payload into a compact 8-bit [`DecodedImage`].
///
/// Output is [`ColorType::Gray`], [`ColorType::Rgb`] (RGB or opaque Indexed), or
/// [`ColorType::Rgba`].
/// GrayAlpha and any image with effective `tRNS` transparency become RGBA;
/// 16-bit samples keep their high byte; sub-8-bit gray is scaled to 8 bits.
pub fn decode_png_image(src: &[u8]) -> Result<DecodedImage, Error> {
    Decoder::new().decode(src)
}

enum OutputMode {
    Compact,
    Rgba8,
}

/// Shared decode path. `max_bytes` (clamped to [`MAX_DECODED_BYTES`]) bounds the
/// decoded output; `filtered` is reusable inflate/scanline scratch and `pixels`
/// is a reusable output buffer (resized and zeroed here).
fn decode_core(
    src: &[u8],
    max_bytes: usize,
    filtered: &mut Vec<u8>,
    pixels: &mut Vec<u8>,
    mode: OutputMode,
) -> Result<(u32, u32, ColorType), Error> {
    let max_bytes = max_bytes.min(MAX_DECODED_BYTES);
    let ihdr = read_ihdr_limited(src, max_bytes)?;
    if matches!(mode, OutputMode::Rgba8) {
        check_rgba_size(ihdr, max_bytes)?;
    }
    let expected_filtered = expected_filtered_bytes(&ihdr)?;
    let max_idat = max_idat_bytes(expected_filtered, &ihdr);
    let mut chunks = src.get(33..).ok_or(Error::Truncated { what: "IHDR CRC" })?;

    enum IdatState<'a> {
        Before,
        Reading(Cow<'a, [u8]>),
        Closed(Cow<'a, [u8]>),
    }

    let mut palette: Option<Vec<[u8; 3]>> = None;
    let mut trns = None;
    let mut state = IdatState::Before;
    let mut last_idat_start = 0;
    let compressed_idat = loop {
        let (kind, payload) = next_chunk(&mut chunks)?;
        match kind {
            b"IHDR" => return Err(chunk_err("duplicate IHDR chunk")),
            b"PLTE" => {
                if palette.is_some() {
                    return Err(chunk_err("duplicate PLTE chunk"));
                }
                if !matches!(state, IdatState::Before) {
                    return Err(chunk_err("misplaced PLTE chunk"));
                }
                if trns.is_some() {
                    return Err(chunk_err("tRNS chunk before PLTE chunk"));
                }
                if matches!(ihdr.color_type, 0 | 4) {
                    return Err(chunk_err("PLTE chunk in grayscale PNG"));
                }
                if payload.is_empty() || !payload.len().is_multiple_of(3) || payload.len() > 768 {
                    return Err(chunk_err("invalid PLTE chunk length"));
                }
                // Indexed images cannot address more than 2^bit_depth entries;
                // for RGB/RGBA the chunk is a suggested palette of 1..=256 entries.
                if ihdr.color_type == 3 && payload.len() / 3 > 1 << ihdr.bit_depth {
                    return Err(chunk_err(
                        "PLTE chunk has more entries than bit depth allows",
                    ));
                }
                palette = Some(payload.as_chunks::<3>().0.to_vec());
            }
            b"tRNS" => {
                if trns.is_some() {
                    return Err(chunk_err("duplicate tRNS chunk"));
                }
                if !matches!(state, IdatState::Before) {
                    return Err(chunk_err("misplaced tRNS chunk"));
                }
                let valid_len = match ihdr.color_type {
                    0 => payload.len() == 2,
                    2 => payload.len() == 6,
                    3 => {
                        // One alpha byte per palette entry; fewer (even none) is
                        // allowed and leaves the remaining entries opaque.
                        let Some(pal) = &palette else {
                            return Err(chunk_err("tRNS chunk before PLTE chunk"));
                        };
                        payload.len() <= pal.len()
                    }
                    _ => return Err(chunk_err("tRNS chunk in PNG with alpha channel")),
                };
                if !valid_len {
                    return Err(chunk_err("invalid tRNS chunk length"));
                }
                trns = Some(payload.to_vec());
            }
            b"IDAT" => match &mut state {
                IdatState::Closed(_) => {
                    return Err(chunk_err("non-consecutive IDAT chunks"));
                }
                IdatState::Before => {
                    if payload.len() > max_idat {
                        return Err(Error::LimitExceeded {
                            what: "compressed IDAT",
                        });
                    }
                    state = IdatState::Reading(Cow::Borrowed(payload));
                }
                IdatState::Reading(data) => {
                    if !payload.is_empty() {
                        last_idat_start = data.len();
                    }
                    let total = data.len().saturating_add(payload.len());
                    if total > max_idat {
                        return Err(Error::LimitExceeded {
                            what: "compressed IDAT",
                        });
                    }
                    match data {
                        Cow::Borrowed(first) => {
                            let mut buf = Vec::with_capacity(total);
                            buf.extend_from_slice(first);
                            buf.extend_from_slice(payload);
                            *data = Cow::Owned(buf);
                        }
                        Cow::Owned(buf) => buf.extend_from_slice(payload),
                    }
                }
            },
            b"IEND" => {
                if !payload.is_empty() {
                    return Err(chunk_err("non-empty IEND chunk"));
                }
                match state {
                    IdatState::Reading(data) | IdatState::Closed(data) => break data,
                    IdatState::Before => return Err(chunk_err("missing IDAT chunk")),
                }
            }
            _ if kind[0] & 0x20 == 0 => {
                return Err(Error::UnsupportedCriticalChunk { chunk: *kind });
            }
            _ => {
                if let IdatState::Reading(data) = state {
                    state = IdatState::Closed(data);
                }
            }
        }
    };
    if ihdr.color_type == 3 && palette.is_none() {
        return Err(chunk_err("indexed PNG missing PLTE chunk"));
    }
    let has_trns = trns.as_ref().is_some_and(|t| match ihdr.color_type {
        3 => t.iter().any(|&a| a < 255),
        // Chunk parsing only keeps an exact-length gray (2) or RGB (6) key.
        _ => true,
    });
    let out_color = match (mode, ihdr.color_type) {
        (OutputMode::Compact, 0) if !has_trns => ColorType::Gray,
        (OutputMode::Compact, 2 | 3) if !has_trns => ColorType::Rgb,
        _ => ColorType::Rgba,
    };
    let w = ihdr.width as usize;
    let h = ihdr.height as usize;
    let ch = out_color.channels() as usize;
    let out_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(ch))
        .filter(|&b| b <= max_bytes)
        .ok_or(Error::LimitExceeded {
            what: "decoded output",
        })?;

    let bpp_bits = ihdr.bits_per_pixel();

    // `max_bytes` was already enforced against the header, so the inflate cap
    // here is the exact filtered size: more data than the header implies is a
    // corrupt stream (like a short one), not a size-limit violation. Inflation
    // still stops one byte past the cap, keeping decompression bombs bounded.
    let consumed = match inflate_zlib_into(&compressed_idat, expected_filtered, filtered) {
        Err(Error::LimitExceeded { .. }) => {
            return Err(Error::CorruptStream {
                reason: "inflated IDAT exceeds the size implied by the header",
            });
        }
        r => r?,
    };
    // Unused bytes are allowed only in the IDAT where the zlib stream ends.
    if consumed <= last_idat_start {
        return Err(Error::CorruptStream {
            reason: "trailing IDAT after zlib stream",
        });
    }
    if filtered.len() != expected_filtered {
        return Err(Error::CorruptStream {
            reason: "inflated IDAT length does not match header",
        });
    }

    pixels.clear();
    pixels.resize(out_len, 0);
    let filter_bpp = ihdr.filter_bpp();

    // Like libpng, Pillow and `png`, only the low `bit_depth` bits of a gray or
    // RGB `tRNS` key are significant; compare against the masked key so
    // out-of-range high bits don't silently disable transparency.
    let key_mask = u16::MAX >> (16 - ihdr.bit_depth);
    let trns_key = |t: &[u8], i: usize| u16::from_be_bytes([t[i], t[i + 1]]) & key_mask;
    let trns_gray_key = trns
        .as_deref()
        .filter(|_| ihdr.color_type == 0)
        .map(|t| trns_key(t, 0));
    let trns_rgb_key = trns
        .as_deref()
        .filter(|_| ihdr.color_type == 2)
        .map(|t| [trns_key(t, 0), trns_key(t, 2), trns_key(t, 4)]);

    let write_pixel = |pixels: &mut [u8],
                       dst_x: usize,
                       dst_y: usize,
                       row: &[u8],
                       src_x: usize|
     -> Result<(), Error> {
        let out_off = (dst_y * w + dst_x) * ch;
        match (ihdr.color_type, ihdr.bit_depth) {
            (0, 8) => {
                let g = row[src_x];
                if ch == 1 {
                    pixels[out_off] = g;
                } else {
                    let a = if trns_gray_key == Some(g as u16) {
                        0
                    } else {
                        255
                    };
                    pixels[out_off..out_off + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (0, 1 | 2 | 4) => {
                let raw = read_packed_sample(row, src_x, ihdr.bit_depth);
                let g = scale_subbyte_gray(raw, ihdr.bit_depth);
                if ch == 1 {
                    pixels[out_off] = g;
                } else {
                    let a = if trns_gray_key == Some(raw as u16) {
                        0
                    } else {
                        255
                    };
                    pixels[out_off..out_off + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (0, 16) => {
                let v16 = u16::from_be_bytes([row[src_x * 2], row[src_x * 2 + 1]]);
                let g = (v16 >> 8) as u8;
                if ch == 1 {
                    pixels[out_off] = g;
                } else {
                    let a = if trns_gray_key == Some(v16) { 0 } else { 255 };
                    pixels[out_off..out_off + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (2, 8) => {
                let off = src_x * 3;
                let (r, g, b) = (row[off], row[off + 1], row[off + 2]);
                if ch == 3 {
                    pixels[out_off..out_off + 3].copy_from_slice(&[r, g, b]);
                } else {
                    let a = if trns_rgb_key == Some([r as u16, g as u16, b as u16]) {
                        0
                    } else {
                        255
                    };
                    pixels[out_off..out_off + 4].copy_from_slice(&[r, g, b, a]);
                }
            }
            (2, 16) => {
                let off = src_x * 6;
                let r16 = u16::from_be_bytes([row[off], row[off + 1]]);
                let g16 = u16::from_be_bytes([row[off + 2], row[off + 3]]);
                let b16 = u16::from_be_bytes([row[off + 4], row[off + 5]]);
                let (r, g, b) = ((r16 >> 8) as u8, (g16 >> 8) as u8, (b16 >> 8) as u8);
                if ch == 3 {
                    pixels[out_off..out_off + 3].copy_from_slice(&[r, g, b]);
                } else {
                    let a = if trns_rgb_key == Some([r16, g16, b16]) {
                        0
                    } else {
                        255
                    };
                    pixels[out_off..out_off + 4].copy_from_slice(&[r, g, b, a]);
                }
            }
            (3, bd) => {
                let idx = read_packed_sample(row, src_x, bd) as usize;
                let pal = palette.as_deref().unwrap_or(&[]);
                let [r, g, b] = *pal.get(idx).ok_or(Error::CorruptStream {
                    reason: "palette index out of range",
                })?;
                if ch == 3 {
                    pixels[out_off..out_off + 3].copy_from_slice(&[r, g, b]);
                } else {
                    let a = trns
                        .as_deref()
                        .and_then(|t| t.get(idx).copied())
                        .unwrap_or(255);
                    pixels[out_off..out_off + 4].copy_from_slice(&[r, g, b, a]);
                }
            }
            (4, 8) => {
                let off = src_x * 2;
                let (g, a) = (row[off], row[off + 1]);
                pixels[out_off..out_off + 4].copy_from_slice(&[g, g, g, a]);
            }
            (4, 16) => {
                let off = src_x * 4;
                let g = row[off];
                let a = row[off + 2];
                pixels[out_off..out_off + 4].copy_from_slice(&[g, g, g, a]);
            }
            (6, 8) => {
                let off = src_x * 4;
                pixels[out_off..out_off + 4].copy_from_slice(&row[off..off + 4]);
            }
            (6, 16) => {
                let off = src_x * 8;
                pixels[out_off..out_off + 4].copy_from_slice(&[
                    row[off],
                    row[off + 2],
                    row[off + 4],
                    row[off + 6],
                ]);
            }
            _ => unreachable!(),
        }
        Ok(())
    };

    // 256-entry RGBA table for indexed images; entries past the palette stay
    // zero and are rejected by a once-per-row range check.
    let pal_len = palette.as_deref().map_or(0, |p| p.len());
    let mut lut = [[0u8; 4]; 256];
    if ihdr.color_type == 3 {
        let trns_a = trns.as_deref().unwrap_or(&[]);
        for (i, (entry, rgb)) in lut
            .iter_mut()
            .zip(palette.as_deref().unwrap_or(&[]))
            .enumerate()
        {
            *entry = [
                rgb[0],
                rgb[1],
                rgb[2],
                trns_a.get(i).copied().unwrap_or(255),
            ];
        }
    }

    let mut fpos = 0usize;
    if ihdr.interlace == 0 {
        let row_bytes = scanline_bytes(w, bpp_bits);
        let stride = 1 + row_bytes;
        for y in 0..h {
            let cur_start = fpos + 1;
            let cur_end = cur_start + row_bytes;
            let filter = filtered[fpos];
            if y == 0 {
                unfilter_scanline(filter, &mut filtered[cur_start..cur_end], &[], filter_bpp)?;
            } else {
                let prev_start = fpos - row_bytes;
                let (before, cur_and_after) = filtered.split_at_mut(cur_start);
                let prev = &before[prev_start..prev_start + row_bytes];
                unfilter_scanline(filter, &mut cur_and_after[..row_bytes], prev, filter_bpp)?;
            }
            let row = &filtered[cur_start..cur_end];
            let dst = &mut pixels[y * w * ch..(y + 1) * w * ch];
            match (ihdr.color_type, ihdr.bit_depth, ch) {
                (6, 8, 4) | (2, 8, 3) | (0, 8, 1) => dst.copy_from_slice(row),
                (2, 8, 4) if !has_trns => {
                    for (d, &[r, g, b]) in zip(dst.as_chunks_mut::<4>().0, row.as_chunks::<3>().0) {
                        *d = [r, g, b, 255];
                    }
                }
                (0, 8, 4) if !has_trns => {
                    for (d, &g) in zip(dst.as_chunks_mut::<4>().0, row) {
                        *d = [g, g, g, 255];
                    }
                }
                (3, depth, _) => {
                    if !expand_indexed_row(row, dst, &lut, pal_len, depth, ch) {
                        return Err(Error::CorruptStream {
                            reason: "palette index out of range",
                        });
                    }
                }
                (4, 8, 4) => {
                    for (d, &[g, a]) in zip(dst.as_chunks_mut::<4>().0, row.as_chunks::<2>().0) {
                        *d = [g, g, g, a];
                    }
                }
                _ => {
                    for x in 0..w {
                        write_pixel(pixels, x, y, row, x)?;
                    }
                }
            }
            fpos += stride;
        }
    } else {
        for pass in 0..7 {
            let x0 = ADAM7_X0[pass] as usize;
            let y0 = ADAM7_Y0[pass] as usize;
            let xstep = ADAM7_XSTEP[pass] as usize;
            let ystep = ADAM7_YSTEP[pass] as usize;
            if x0 >= w || y0 >= h {
                continue;
            }
            let pw = (w - x0).div_ceil(xstep);
            let ph = (h - y0).div_ceil(ystep);
            let row_bytes = scanline_bytes(pw, bpp_bits);
            let stride = 1 + row_bytes;
            for py in 0..ph {
                let cur_start = fpos + 1;
                let cur_end = cur_start + row_bytes;
                let filter = filtered[fpos];
                if py == 0 {
                    unfilter_scanline(filter, &mut filtered[cur_start..cur_end], &[], filter_bpp)?;
                } else {
                    let prev_start = fpos - row_bytes;
                    let (before, cur_and_after) = filtered.split_at_mut(cur_start);
                    let prev = &before[prev_start..prev_start + row_bytes];
                    unfilter_scanline(filter, &mut cur_and_after[..row_bytes], prev, filter_bpp)?;
                }
                let row = &filtered[cur_start..cur_end];
                let dst_y = y0 + py * ystep;
                for px in 0..pw {
                    write_pixel(pixels, x0 + px * xstep, dst_y, row, px)?;
                }
                fpos += stride;
            }
        }
    }

    Ok((ihdr.width, ihdr.height, out_color))
}

/// Check the RGBA budget before reading chunks or inflating IDAT.
fn check_rgba_size(ihdr: Ihdr, max_bytes: usize) -> Result<(), Error> {
    let rgba = (ihdr.width as u64)
        .checked_mul(ihdr.height as u64)
        .and_then(|p| p.checked_mul(4));
    match rgba {
        Some(n) if n <= max_bytes as u64 => Ok(()),
        _ => Err(Error::LimitExceeded {
            what: "RGBA output",
        }),
    }
}

/// Convenience wrapper decoding any PNG into RGBA8 `(width, height, rgba_bytes)`.
pub fn decode_png_rgba(src: &[u8]) -> Result<(u32, u32, Vec<u8>), Error> {
    let mut rgba = Vec::new();
    let (width, height) = Decoder::new().decode_rgba_into(src, &mut rgba)?;
    Ok((width, height, rgba))
}

/// Alias for [`decode_png_image`].
pub fn decode(png: &[u8]) -> Result<DecodedImage, Error> {
    decode_png_image(png)
}

/// Alias for [`decode_png_rgba`].
pub fn decode_rgba(png: &[u8]) -> Result<(u32, u32, Vec<u8>), Error> {
    decode_png_rgba(png)
}

/// Reusable PNG decoder, the counterpart of [`Encoder`](crate::Encoder).
///
/// Keeps inflate/scanline scratch between calls. Reuse the destination with
/// [`Decoder::decode_rgba_into`] to avoid repeated output allocations. Output is identical to [`decode_png_image`] /
/// [`decode_png_rgba`].
///
/// The decoded-output limit defaults to [`MAX_DECODED_BYTES`] (256 MiB) and can
/// be lowered with [`Decoder::with_max_bytes`]; values above the default are
/// clamped to it.
///
/// ```
/// use pnjet::{ColorType, BitDepth, Decoder, Encoder};
///
/// let mut enc = Encoder::new();
/// let png = enc.encode(&[1, 2, 3, 4, 5, 6], 2, 1, ColorType::Rgb, BitDepth::Eight)?;
///
/// let mut dec = Decoder::new();
/// let img = dec.decode(&png)?;
/// assert_eq!((img.width(), img.height()), (2, 1));
///
/// // Reuse the decoder and an RGBA buffer across calls.
/// let mut rgba = Vec::new();
/// assert_eq!(dec.decode_rgba_into(&png, &mut rgba)?, (2, 1));
/// assert_eq!(rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
///
/// // Reject images whose decoded size exceeds a custom limit.
/// let mut small = Decoder::new().with_max_bytes(4);
/// assert!(small.decode(&png).is_err());
/// # Ok::<(), pnjet::Error>(())
/// ```
#[derive(Debug)]
pub struct Decoder {
    max_bytes: usize,
    filtered: Vec<u8>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// Create a decoder with the default 256 MiB decoded-size limit.
    pub fn new() -> Self {
        Self {
            max_bytes: MAX_DECODED_BYTES,
            filtered: Vec::new(),
        }
    }

    /// Set the maximum decoded output size in bytes (clamped to [`MAX_DECODED_BYTES`]).
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes.min(MAX_DECODED_BYTES);
        self
    }

    /// Decode a PNG like [`decode_png_image`], reusing internal inflate scratch.
    pub fn decode(&mut self, png: &[u8]) -> Result<DecodedImage, Error> {
        let mut pixels = Vec::new();
        let (width, height, color_type) = decode_core(
            png,
            self.max_bytes,
            &mut self.filtered,
            &mut pixels,
            OutputMode::Compact,
        )?;
        Ok(DecodedImage {
            width,
            height,
            color_type,
            pixels,
        })
    }

    /// Decode a PNG into RGBA8, replacing the contents of `dst` and reusing its
    /// allocation. Returns `(width, height)`. On error `dst` is left cleared.
    pub fn decode_rgba_into(&mut self, png: &[u8], dst: &mut Vec<u8>) -> Result<(u32, u32), Error> {
        dst.clear();
        match decode_core(
            png,
            self.max_bytes,
            &mut self.filtered,
            dst,
            OutputMode::Rgba8,
        ) {
            Ok((width, height, _)) => Ok((width, height)),
            Err(err) => {
                dst.clear();
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod decoder_tests;

#[cfg(test)]
mod unfilter_tests;

#[cfg(test)]
mod framing_tests;

#[cfg(test)]
mod parity_tests;

#[cfg(test)]
mod compat_tests;

#[cfg(test)]
mod filtered_limit_tests {
    use super::*;

    fn ihdr(width: u32, height: u32, bit_depth: u8, color_type: u8, interlace: u8) -> Ihdr {
        Ihdr {
            width,
            height,
            bit_depth,
            color_type,
            interlace,
        }
    }

    #[test]
    fn valid_256_mib_images_pass_filtered_check() {
        for (w, h, depth, ct) in [
            (8192, 8192, 8, 6),   // RGBA8
            (16384, 16384, 8, 0), // Gray8
            (8192, 4096, 16, 6),  // RGBA16
            (16384, 8192, 16, 2), // RGB16 (3 out channels = 384 MiB? rejected earlier)
        ] {
            let ih = ihdr(w, h, depth, ct, 0);
            let out = (w as usize) * (h as usize);
            let ch = if ct == 0 {
                1
            } else if ct == 2 {
                3
            } else {
                4
            };
            if out * ch > MAX_DECODED_BYTES {
                continue;
            }
            assert!(
                expected_filtered_bytes(&ih).is_ok(),
                "{w}x{h} depth {depth} ct {ct}"
            );
            let ih = ihdr(w, h, depth, ct, 1);
            assert!(expected_filtered_bytes(&ih).is_ok(), "interlaced {w}x{h}");
        }
    }

    #[test]
    fn rgba16_at_limit_exceeds_old_cap_but_passes() {
        let ih = ihdr(8192, 8192, 16, 6, 0);
        // 8192*8192*4 = 256 MiB output; filtered is ~512 MiB.
        assert!(expected_filtered_bytes(&ih).unwrap() > MAX_DECODED_BYTES);
    }

    #[test]
    fn filtered_bound_matches_worst_case() {
        let n = MAX_DECODED_BYTES as u32;
        for interlace in [0, 1] {
            let tall = ihdr(1, n, 16, 0, interlace);
            let size = expected_filtered_bytes(&tall).unwrap();
            assert_eq!(size, 3 * MAX_DECODED_BYTES);
            assert!(max_idat_bytes(size, &tall) < 1 << 30);
            let wide = ihdr(n, 1, 16, 0, interlace);
            let filters = if interlace == 0 { 1 } else { 4 };
            assert_eq!(
                expected_filtered_bytes(&wide).unwrap(),
                2 * MAX_DECODED_BYTES + filters
            );
        }
    }
}
