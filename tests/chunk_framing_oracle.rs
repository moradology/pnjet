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

use pnjet::{decode_png_image, decode_png_rgba, encode_filtered_png};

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
    let base = encode_filtered_png(2, 2, 2, &[0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12]);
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
    let base = encode_filtered_png(2, 2, 2, &[0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12]);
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
        [0xE0, b'a', b'b', b'c'],
        [0xFF, 0xFF, 0xFF, 0xFF],
        [b't', b'E', b'X', 0x7F],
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
        let mut kind = [b't', b'E', b'X', b't'];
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
    let base = encode_filtered_png(2, 2, 2, &[0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12]);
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
