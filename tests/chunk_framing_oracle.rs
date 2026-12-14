//! Deterministic PNG chunk-type and `IEND` framing oracle.
//!
//! Reference: PNG Specification (ISO/IEC 15948) §5.3 (chunk type codes restricted to ASCII
//! letters `A-Z` / `a-z`) and §11.2.5 (`IEND` chunk data field must be empty), cross-checked
//! against `libpng` (`imagecodecs 2026.11.11`, `png_check_chunk_name`).
//!
//! Seed: `202612130232` (SplitMix64).
//!
//! Replay:
//! ```text
//! cargo test --locked --test chunk_framing_oracle
//! cargo test --locked --no-default-features --test chunk_framing_oracle
//! ```

use pnjet::{BitDepth, ColorType, Encoder, decode_png_image, decode_png_rgba};

fn encode_filtered_png(width: u32, height: u32, color: ColorType, filtered: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    Encoder::new()
        .encode_prefiltered_into(filtered, width, height, color, BitDepth::Eight, &mut out)
        .unwrap();
    out
}

const SEED: u64 = 202612130232;

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 56) as u8
    }

    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + ((self.next() as usize) % (hi - lo + 1))
    }
}

fn make_chunk(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(payload);
    let mut h = crc32fast::Hasher::new();
    h.update(&kind);
    h.update(payload);
    out.extend_from_slice(&h.finalize().to_be_bytes());
    out
}

fn insert_chunk(base_png: &[u8], at: usize, kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let chunk = make_chunk(kind, payload);
    let mut out = Vec::with_capacity(base_png.len() + chunk.len());
    out.extend_from_slice(&base_png[..at]);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&base_png[at..]);
    out
}

fn with_iend_payload(base_png: &[u8], payload: &[u8]) -> Vec<u8> {
    let iend = make_chunk(*b"IEND", payload);
    let mut out = Vec::with_capacity(base_png.len() - 12 + iend.len());
    out.extend_from_slice(&base_png[..base_png.len() - 12]);
    out.extend_from_slice(&iend);
    out
}

#[test]
fn seeded_valid_ancillary_chunks_are_accepted() {
    let base = encode_filtered_png(
        2,
        2,
        ColorType::Rgb,
        &[0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12],
    );
    let expected = decode_png_image(&base).unwrap();
    let mut rng = SplitMix64(SEED);
    let mut checked = 0usize;

    for _ in 0..100 {
        // First byte lowercase ASCII (ancillary, avoiding reserved `tRNS`), remaining 3 ASCII letters.
        let mut kind = [0u8; 4];
        loop {
            kind[0] = b'a' + (rng.byte() % 26);
            for slot in &mut kind[1..] {
                let letter = rng.byte() % 52;
                *slot = if letter < 26 {
                    b'A' + letter
                } else {
                    b'a' + (letter - 26)
                };
            }
            if &kind != b"tRNS" {
                break;
            }
        }
        let payload_len = rng.range(0, 16);
        let payload: Vec<u8> = (0..payload_len).map(|_| rng.byte()).collect();
        for &at in &[33usize, base.len() - 12] {
            let png = insert_chunk(&base, at, kind, &payload);
            let got = decode_png_image(&png)
                .unwrap_or_else(|e| panic!("valid ancillary {kind:?} at {at} rejected: {e}"));
            assert_eq!(got, expected);
            checked += 1;
        }
    }
    assert_eq!(checked, 200);
}

#[test]
fn seeded_non_alphabetic_chunk_types_are_rejected() {
    let base = encode_filtered_png(
        2,
        2,
        ColorType::Rgb,
        &[0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12],
    );
    let mut rng = SplitMix64(SEED ^ 0x1234_5678_9ABC_DEF0);
    let mut failures = Vec::new();
    let mut total = 0usize;

    // Targeted cases matching libpng rejection: NUL, space, digit, punctuation, non-ASCII.
    let targeted: [[u8; 4]; 8] = [
        *b"t\x00\x00\x00",
        *b" abc",
        *b"t123",
        *b"z-tx",
        *b"a_bc",
        *b"\xE0abc",
        *b"\xFF\xFF\xFF\xFF",
        *b"tEX\x7F",
    ];
    for kind in targeted {
        for &at in &[33usize, base.len() - 12] {
            let png = insert_chunk(&base, at, kind, b"hi");
            total += 1;
            if decode_png_image(&png).is_ok() || decode_png_rgba(&png).is_ok() {
                failures.push(format!("targeted bad chunk type {kind:?} at {at} accepted"));
            }
        }
    }

    // 100 seeded bad chunk types with bit 5 of byte 0 set (so they look ancillary if unchecked)
    // and at least one non-ASCII-letter byte in positions 0..4.
    for _ in 0..100 {
        let mut kind = *b"tEXt";
        let bad_pos = rng.range(0, 3);
        let bad_byte = loop {
            let b = rng.byte();
            if !b.is_ascii_alphabetic() && (bad_pos != 0 || (b & 0x20) != 0) {
                break b;
            }
        };
        kind[bad_pos] = bad_byte;
        for &at in &[33usize, base.len() - 12] {
            let png = insert_chunk(&base, at, kind, b"x");
            total += 1;
            if decode_png_image(&png).is_ok() {
                failures.push(format!("seeded bad chunk type {kind:?} at {at} accepted"));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "chunk-type oracle failed {}/{total} cases; first 5:\n{}",
        failures.len(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn nonempty_iend_chunks_are_rejected() {
    let base = encode_filtered_png(
        2,
        2,
        ColorType::Rgb,
        &[0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12],
    );
    let mut rng = SplitMix64(SEED ^ 0xFEDC_BA98_7654_3210);
    let mut failures = Vec::new();
    let mut total = 0usize;

    for len in [1usize, 2, 4, 8, 16, 64] {
        let payload: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        let png = with_iend_payload(&base, &payload);
        total += 1;
        if decode_png_image(&png).is_ok() || decode_png_rgba(&png).is_ok() {
            failures.push(format!("non-empty IEND len={len} accepted"));
        }
    }

    assert!(
        failures.is_empty(),
        "IEND oracle failed {}/{total} cases:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn seeded_idat_trailing_bytes_after_zlib_stream_are_rejected() {
    // ISO/IEC 15948 §10.1 / §11.2.4: concatenated IDAT chunks must form a single zlib stream
    // with no trailing bytes after the 4-byte Adler-32 trailer.
    let base = encode_filtered_png(
        2,
        2,
        ColorType::Rgb,
        &[0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12],
    );
    assert!(decode_png_image(&base).is_ok());
    let idat_start = 33;
    let idat_len =
        u32::from_be_bytes(base[idat_start..idat_start + 4].try_into().unwrap()) as usize;
    let idat_payload = &base[idat_start + 8..idat_start + 8 + idat_len];
    let iend = &base[base.len() - 12..];
    let mut rng = SplitMix64(SEED ^ 0x55AA_55AA_1234_5678);
    let mut failures = Vec::new();
    let mut total = 0usize;

    // 1. Seeded trailing garbage (1..=16 bytes) appended inside a single IDAT or in a follow-up IDAT.
    for _ in 0..50 {
        let extra_len = rng.range(1, 16);
        let extra: Vec<u8> = (0..extra_len).map(|_| rng.byte()).collect();

        let mut single_payload = idat_payload.to_vec();
        single_payload.extend_from_slice(&extra);
        let mut single_png = base[..idat_start].to_vec();
        single_png.extend_from_slice(&make_chunk(*b"IDAT", &single_payload));
        single_png.extend_from_slice(iend);
        total += 1;
        if decode_png_image(&single_png).is_ok() || decode_png_rgba(&single_png).is_ok() {
            failures.push(format!(
                "single IDAT with {extra_len} trailing byte(s) accepted"
            ));
        }

        let mut split_png = base[..base.len() - 12].to_vec();
        split_png.extend_from_slice(&make_chunk(*b"IDAT", &extra));
        split_png.extend_from_slice(iend);
        total += 1;
        if decode_png_image(&split_png).is_ok() || decode_png_rgba(&split_png).is_ok() {
            failures.push(format!(
                "split IDAT with {extra_len} trailing byte(s) accepted"
            ));
        }
    }

    // 2. Concatenated valid second zlib stream inside IDAT.
    let mut doubled = idat_payload.to_vec();
    doubled.extend_from_slice(idat_payload);
    let mut concat_png = base[..idat_start].to_vec();
    concat_png.extend_from_slice(&make_chunk(*b"IDAT", &doubled));
    concat_png.extend_from_slice(iend);
    total += 1;
    if decode_png_image(&concat_png).is_ok() || decode_png_rgba(&concat_png).is_ok() {
        failures.push("concatenated second zlib stream inside IDAT accepted".into());
    }

    assert!(
        failures.is_empty(),
        "IDAT trailing-bytes oracle failed {}/{total} cases; first 5:\n{}",
        failures.len(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn seeded_chunk_lengths_above_31bit_limit_are_rejected() {
    // ISO/IEC 15948 §5.3: chunk data length must not exceed 2^31 - 1 (0x7FFF_FFFF).
    let base = encode_filtered_png(1, 1, ColorType::Gray, &[0, 42]);
    let mut rng = SplitMix64(SEED ^ 0x8000_0000_0000_0001);
    let mut failures = Vec::new();
    let mut total = 0usize;

    let mut lengths = vec![0x8000_0000u32, 0x8000_0001, 0xFFFF_FFF0, u32::MAX];
    for _ in 0..32 {
        lengths.push((rng.next() as u32) | 0x8000_0000);
    }

    for len in lengths {
        // Tamper the length field of an ancillary chunk inserted right after IHDR.
        let mut png = base[..33].to_vec();
        png.extend_from_slice(&len.to_be_bytes());
        png.extend_from_slice(b"tEXt");
        png.extend_from_slice(&base[33..]);
        total += 1;
        match decode_png_image(&png) {
            Err(e) if e.to_string().contains("31-bit limit") => {}
            other => failures.push(format!(
                "chunk length {len:#010x}: expected 31-bit limit error, got {other:?}"
            )),
        }
        match decode_png_rgba(&png) {
            Err(e) if e.to_string().contains("31-bit limit") => {}
            other => failures.push(format!(
                "rgba chunk length {len:#010x}: expected 31-bit limit error, got {other:?}"
            )),
        }

        // Tamper IHDR length field itself -> `dimensions` must reject non-13-byte IHDR.
        let mut bad_ihdr = base.to_vec();
        bad_ihdr[8..12].copy_from_slice(&len.to_be_bytes());
        total += 1;
        match pnjet::dimensions(&bad_ihdr) {
            Err(e) if e.to_string().contains("expected 13-byte IHDR") => {}
            other => failures.push(format!(
                "IHDR length {len:#010x} in dimensions(): expected 13-byte IHDR error, got {other:?}"
            )),
        }
    }

    // Control: max legal 31-bit length (0x7FFF_FFFF) must fail with truncation, not limit error.
    let mut ctrl = base[..33].to_vec();
    ctrl.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
    ctrl.extend_from_slice(b"tEXt");
    let ctrl_err = decode_png_image(&ctrl).unwrap_err().to_string();
    assert!(
        ctrl_err.contains("truncated PNG chunk"),
        "expected truncated PNG chunk for 0x7FFF_FFFF control, got: {ctrl_err}"
    );

    assert!(
        failures.is_empty(),
        "31-bit chunk-length oracle failed {}/{total} cases; first 5:\n{}",
        failures.len(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Regression oracle for #18: `empty_transparent_png(0)` must not emit an invalid `0x0` PNG
/// (violating ISO/IEC 15948 §11.2.2 and rejected by `decode_png_image`).
#[test]
fn empty_transparent_png_zero_must_not_emit_invalid_png_18() {
    assert!(matches!(
        pnjet::empty_transparent_png(0),
        Err(pnjet::Error::InvalidDimensions { .. })
    ));
}
