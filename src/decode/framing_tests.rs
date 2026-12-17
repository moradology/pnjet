use super::*;
use crate::{BitDepth, Encoder};

fn encode_filtered_png(width: u32, height: u32, color_type: u8, filtered: &[u8]) -> Vec<u8> {
    let color = match color_type {
        0 => ColorType::Gray,
        _ => unreachable!(),
    };
    let mut out = Vec::new();
    Encoder::new()
        .encode_prefiltered_into(filtered, width, height, color, BitDepth::Eight, &mut out)
        .unwrap();
    out
}

#[test]
fn dimensions_checks_framing_and_accepts_a_header_prefix() {
    let png = encode_filtered_png(2, 1, 0, &[0, 42, 43]);
    for n in 0..29 {
        assert!(dimensions(&png[..n]).is_err());
    }
    for n in 29..=33 {
        assert_eq!(dimensions(&png[..n]).unwrap(), (2, 1));
        assert!(decode_png_image(&png[..n]).is_err());
    }
    for i in [0, 7, 11, 12, 15] {
        let mut bad = png[..29].to_vec();
        bad[i] ^= 1;
        assert!(dimensions(&bad).is_err());
    }
    let mut bad = png.to_vec();
    bad[32] ^= 1;
    assert!(dimensions(&bad).is_err());
    assert!(decode_png_image(&bad).is_err());
}

#[test]
fn only_unknown_ancillary_chunks_can_be_skipped() {
    let png = encode_filtered_png(1, 1, 0, &[0, 42]);
    let insert = |at: usize, kind: &[u8; 4]| {
        let mut data = png[..at].to_vec();
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(kind);
        data.extend_from_slice(&crc32fast::hash(kind).to_be_bytes());
        data.extend_from_slice(&png[at..]);
        data
    };
    // Immediately after IHDR and immediately before the 12-byte IEND.
    for at in [33, png.len() - 12] {
        assert_eq!(
            decode_png_image(&insert(at, b"aBCD")).unwrap().pixels(),
            [42]
        );
        let bad = insert(at, b"ABCD");
        assert!(
            decode_png_image(&bad)
                .unwrap_err()
                .to_string()
                .contains("ABCD")
        );
        assert!(decode_png_rgba(&bad).is_err());
    }
}

#[test]
fn rejects_non_alphabetic_chunk_types_and_nonempty_iend() {
    let png = encode_filtered_png(1, 1, 0, &[0, 42]);
    for bad_kind in [b"t\x00\x00\x00", b" abc", b"t123"] {
        let mut data = png[..33].to_vec();
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(bad_kind);
        data.extend_from_slice(&crc32fast::hash(bad_kind).to_be_bytes());
        data.extend_from_slice(&png[33..]);
        assert!(decode_png_image(&data).is_err());
    }

    let mut bad_iend = png[..png.len() - 12].to_vec();
    bad_iend.extend_from_slice(&4u32.to_be_bytes());
    bad_iend.extend_from_slice(b"IEND");
    bad_iend.extend_from_slice(b"ABCD");
    bad_iend.extend_from_slice(&crc32fast::hash(b"IENDABCD").to_be_bytes());
    assert!(decode_png_image(&bad_iend).is_err());
}

#[test]
fn allows_unused_bytes_only_in_final_idat() {
    let png = encode_filtered_png(1, 1, 0, &[0, 42]);
    let idat_start = 33;
    let idat_len = u32::from_be_bytes(png[idat_start..idat_start + 4].try_into().unwrap()) as usize;
    let idat_payload = &png[idat_start + 8..idat_start + 8 + idat_len];
    let iend = &png[png.len() - 12..];

    let make_chunk = |kind: &[u8; 4], payload: &[u8]| {
        let mut chunk = Vec::with_capacity(12 + payload.len());
        chunk.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(payload);
        let mut h = crc32fast::Hasher::new();
        h.update(kind);
        h.update(payload);
        chunk.extend_from_slice(&h.finalize().to_be_bytes());
        chunk
    };

    // 1. Single IDAT with one trailing garbage byte after the zlib trailer.
    let mut extended = idat_payload.to_vec();
    extended.push(0xAA);
    let mut single_idat_trailing = png[..idat_start].to_vec();
    single_idat_trailing.extend_from_slice(&make_chunk(b"IDAT", &extended));
    single_idat_trailing.extend_from_slice(iend);
    assert_eq!(
        decode_png_image(&single_idat_trailing).unwrap(),
        decode_png_image(&png).unwrap()
    );
    assert_eq!(
        decode_png_rgba(&single_idat_trailing).unwrap(),
        decode_png_rgba(&png).unwrap()
    );

    // The trailer can straddle chunks, with padding after its final byte.
    let mut split = png[..idat_start].to_vec();
    split.extend_from_slice(&make_chunk(b"IDAT", &extended[..idat_len - 1]));
    split.extend_from_slice(&make_chunk(b"IDAT", &extended[idat_len - 1..]));
    split.extend_from_slice(iend);
    assert_eq!(
        decode_png_image(&split).unwrap(),
        decode_png_image(&png).unwrap()
    );

    // 2. Second IDAT chunk carrying trailing bytes after a complete first IDAT zlib stream.
    let mut split_idat_trailing = png[..png.len() - 12].to_vec();
    split_idat_trailing.extend_from_slice(&make_chunk(b"IDAT", &[0x00, 0x01]));
    split_idat_trailing.extend_from_slice(iend);
    let err = decode_png_image(&split_idat_trailing).unwrap_err();
    assert!(err.to_string().contains("trailing"), "{err}");

    // 3. Concatenated second valid zlib stream inside IDAT.
    let mut double_zlib = idat_payload.to_vec();
    double_zlib.extend_from_slice(idat_payload);
    let mut concat_zlib_png = png[..idat_start].to_vec();
    concat_zlib_png.extend_from_slice(&make_chunk(b"IDAT", &double_zlib));
    concat_zlib_png.extend_from_slice(iend);
    assert_eq!(
        decode_png_image(&concat_zlib_png).unwrap(),
        decode_png_image(&png).unwrap()
    );

    assert_eq!(crate::inflate_zlib(&extended, 2).unwrap(), [0, 42]);
    // Complete scanlines alone do not establish a valid Adler-32 trailer.
    assert!(crate::inflate_zlib(&idat_payload[..idat_len - 1], 2).is_err());
    extended[idat_len - 1] ^= 1;
    assert!(crate::inflate_zlib(&extended, 2).is_err());
}

#[test]
fn rejects_chunk_lengths_above_31bit_png_limit() {
    let png = encode_filtered_png(1, 1, 0, &[0, 42]);
    for bad_len in [0x8000_0000u32, 0xFFFF_FFFFu32] {
        let mut data = png[..33].to_vec();
        data.extend_from_slice(&bad_len.to_be_bytes());
        data.extend_from_slice(b"tEXt");
        let err = decode_png_image(&data).unwrap_err().to_string();
        assert!(
            err.contains("31-bit limit"),
            "expected 31-bit limit error for {bad_len:#x}, got: {err}"
        );
    }

    // Max legal 31-bit length on a short buffer still reports truncation rather than limit error.
    let mut truncated = png[..33].to_vec();
    truncated.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
    truncated.extend_from_slice(b"tEXt");
    let err = decode_png_image(&truncated).unwrap_err().to_string();
    assert!(
        err.contains("truncated PNG chunk"),
        "expected truncated PNG chunk for 0x7FFF_FFFF, got: {err}"
    );
}

/// Build a 33-byte PNG prefix (signature + IHDR with valid CRC).
fn ihdr_prefix(width: u32, height: u32, bit_depth: u8, color_type: u8) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&width.to_be_bytes());
    data.extend_from_slice(&height.to_be_bytes());
    data.extend_from_slice(&[bit_depth, color_type, 0, 0, 0]);
    let mut crc_in = b"IHDR".to_vec();
    crc_in.extend_from_slice(&data);
    let mut out = PNG_SIG.to_vec();
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(&crc_in);
    out.extend_from_slice(&crc32fast::hash(&crc_in).to_be_bytes());
    out
}

#[test]
fn dimensions_limit_uses_color_type_channels() {
    // 9000x9000 grayscale = 81 MB decoded: valid.
    assert_eq!(
        dimensions(&ihdr_prefix(9000, 9000, 8, 0)).unwrap(),
        (9000, 9000)
    );
    // Same size as RGB (243 MB) still fits; as RGBA (324 MB) does not.
    assert!(dimensions(&ihdr_prefix(9000, 9000, 8, 2)).is_ok());
    assert!(matches!(
        dimensions(&ihdr_prefix(9000, 9000, 8, 6)),
        Err(Error::LimitExceeded { .. })
    ));
    // RGB beyond the byte limit is still rejected.
    assert!(matches!(
        dimensions(&ihdr_prefix(10000, 10000, 8, 2)),
        Err(Error::LimitExceeded { .. })
    ));
}

/// A chunk type and its payload.
type Chunk = (&'static [u8; 4], Vec<u8>);

fn make_chunk(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(12 + payload.len());
    chunk.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    chunk.extend_from_slice(kind);
    chunk.extend_from_slice(payload);
    let mut h = crc32fast::Hasher::new();
    h.update(kind);
    h.update(payload);
    chunk.extend_from_slice(&h.finalize().to_be_bytes());
    chunk
}

/// Zlib stream (one stored block) holding the filtered scanlines of an
/// all-zero `width`×1 image, built by hand so it does not depend on the encoder.
fn zero_row_idat(width: u32, bit_depth: u8, color_type: u8) -> Vec<u8> {
    let channels = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        _ => 4,
    };
    let row_bytes = (width as usize * channels * bit_depth as usize).div_ceil(8);
    let len = (1 + row_bytes) as u16; // filter byte + zero samples
    let mut z = vec![0x78, 0x01, 0x01];
    z.extend_from_slice(&len.to_le_bytes());
    z.extend_from_slice(&(!len).to_le_bytes());
    z.extend(std::iter::repeat_n(0u8, len as usize));
    // Adler-32 of `len` zero bytes: a = 1, b = len.
    z.extend_from_slice(&((u32::from(len) << 16) | 1).to_be_bytes());
    z
}

/// CRC-valid PNG: signature, IHDR, `chunks` verbatim, IEND.
fn png_from_chunks(width: u32, bit_depth: u8, color_type: u8, chunks: &[Chunk]) -> Vec<u8> {
    let mut png = ihdr_prefix(width, 1, bit_depth, color_type);
    for (kind, payload) in chunks {
        png.extend_from_slice(&make_chunk(kind, payload));
    }
    png.extend_from_slice(&make_chunk(b"IEND", &[]));
    png
}

/// Independent PNG validity oracle for `PLTE`/`tRNS` relative to `IHDR` and
/// `IDAT`, written from the W3C PNG specification rather than the decoder:
///
/// - §5.6: `PLTE` and `tRNS` appear at most once and before the first `IDAT`;
///   when both are present `tRNS` follows `PLTE`.
/// - §11.2.3: `PLTE` holds 1..=256 three-byte entries, is required for colour
///   type 3 (where it must not exceed `2^bit_depth` entries), optional for
///   types 2 and 6, and forbidden for types 0 and 4.
/// - §11.3.2.1: `tRNS` is forbidden for types 4 and 6, is one 2-byte sample
///   for type 0, three 2-byte samples for type 2, and for type 3 at most one
///   byte per palette entry ("may contain fewer").
///
/// `chunks` is everything between `IHDR` and `IEND`.
fn spec_allows_plte_trns(color_type: u8, bit_depth: u8, chunks: &[Chunk]) -> bool {
    let position = |kind: &[u8; 4]| chunks.iter().position(|(k, _)| *k == kind);
    let count = |kind: &[u8; 4]| chunks.iter().filter(|(k, _)| *k == kind).count();
    let Some(first_idat) = position(b"IDAT") else {
        return false;
    };
    if count(b"PLTE") > 1 || count(b"tRNS") > 1 {
        return false;
    }
    let plte = position(b"PLTE");
    let trns = position(b"tRNS");
    let mut palette_entries = None;
    if let Some(at) = plte {
        let len = chunks[at].1.len();
        let max_entries = match color_type {
            0 | 4 => return false,
            3 => 1usize << bit_depth,
            _ => 256,
        };
        if at > first_idat || len == 0 || !len.is_multiple_of(3) || len / 3 > max_entries.min(256) {
            return false;
        }
        palette_entries = Some(len / 3);
    } else if color_type == 3 {
        return false;
    }
    if let Some(at) = trns {
        let len = chunks[at].1.len();
        if at > first_idat || plte.is_some_and(|p| p > at) {
            return false;
        }
        let len_ok = match color_type {
            0 => len == 2,
            2 => len == 6,
            3 => palette_entries.is_some_and(|n| len <= n),
            _ => false,
        };
        if !len_ok {
            return false;
        }
    }
    true
}

/// Every chunk layout × `PLTE` length × `tRNS` length × colour type/bit depth
/// as `(color_type, bit_depth, chunks)`. `P`/`T`/`I` are `PLTE`/`tRNS`/`IDAT`.
fn plte_trns_matrix() -> Vec<(u8, u8, Vec<Chunk>)> {
    const FORMATS: [(u8, &[u8]); 5] = [
        (0, &[1, 2, 4, 8, 16]),
        (2, &[8, 16]),
        (3, &[1, 2, 4, 8]),
        (4, &[8, 16]),
        (6, &[8, 16]),
    ];
    // Absent, single, duplicate, swapped and after-IDAT placements.
    const LAYOUTS: [&str; 20] = [
        "I", "PI", "TI", "PTI", "TPI", "PPI", "TTI", "PTTI", "PPTI", "PTPI", "TPTI", "IP", "IT",
        "PIT", "PIP", "TIP", "PTIT", "PTIP", "IPT", "ITP",
    ];
    // Empty, not divisible by 3, 1/2/3/4/5/16/17/255/256 entries, oversized.
    const PLTE_LENS: [usize; 16] = [0, 1, 2, 3, 4, 6, 9, 12, 15, 48, 51, 765, 767, 768, 769, 771];
    // Short/exact/long gray (2) and RGB (6) keys and indexed alpha tables on
    // both sides of every palette size above.
    const TRNS_LENS: [usize; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 16, 17, 18, 255, 256, 257, 300];

    let mut cases = Vec::new();
    for (color_type, depths) in FORMATS {
        for &bit_depth in depths {
            let idat = zero_row_idat(1, bit_depth, color_type);
            for layout in LAYOUTS {
                let plte_lens = if layout.contains('P') {
                    &PLTE_LENS[..]
                } else {
                    &[0]
                };
                let trns_lens = if layout.contains('T') {
                    &TRNS_LENS[..]
                } else {
                    &[0]
                };
                for &plte_len in plte_lens {
                    for &trns_len in trns_lens {
                        let chunks = layout
                            .bytes()
                            .map(|slot| -> Chunk {
                                match slot {
                                    b'P' => (b"PLTE", vec![0x5A; plte_len]),
                                    b'T' => (b"tRNS", vec![0; trns_len]),
                                    _ => (b"IDAT", idat.clone()),
                                }
                            })
                            .collect();
                        cases.push((color_type, bit_depth, chunks));
                    }
                }
            }
        }
    }
    cases
}

#[test]
fn plte_and_trns_validation_matches_spec_oracle() {
    // Set to a directory to export the corpus as `<index>_<ok|bad>.png` for
    // cross-checking against another decoder.
    let dump_dir = std::env::var_os("PNJET_PLTE_TRNS_CORPUS_DIR").map(std::path::PathBuf::from);
    let cases = plte_trns_matrix();
    let (mut accepted, mut rejected) = (0, 0);
    for (i, (color_type, bit_depth, chunks)) in cases.iter().enumerate() {
        let png = png_from_chunks(1, *bit_depth, *color_type, chunks);
        let allowed = spec_allows_plte_trns(*color_type, *bit_depth, chunks);
        if let Some(dir) = &dump_dir {
            let verdict = if allowed { "ok" } else { "bad" };
            std::fs::write(dir.join(format!("{i:05}_{verdict}.png")), &png).unwrap();
        }
        let layout: Vec<String> = chunks
            .iter()
            .map(|(k, p)| format!("{}[{}]", String::from_utf8_lossy(*k), p.len()))
            .collect();
        let label = format!("color type {color_type}, bit depth {bit_depth}, {layout:?}");
        let image = decode_png_image(&png);
        let rgba = decode_png_rgba(&png);
        assert_eq!(image.is_ok(), allowed, "decode_png_image: {label}");
        assert_eq!(rgba.is_ok(), allowed, "decode_png_rgba: {label}");
        match image {
            Ok(_) => accepted += 1,
            Err(err) => {
                assert!(matches!(err, Error::InvalidChunk { .. }), "{label}: {err}");
                rejected += 1;
            }
        }
    }
    // Both verdicts must be well represented or the matrix proves nothing.
    assert!(accepted > 150 && rejected > 10_000, "{accepted}/{rejected}");
}

#[test]
fn rejects_each_invalid_plte_and_trns_combination() {
    let reason = |color_type: u8, bit_depth: u8, layout: &[(&'static [u8; 4], usize)]| {
        let chunks: Vec<Chunk> = layout
            .iter()
            .map(|&(kind, len)| match kind {
                b"IDAT" => (kind, zero_row_idat(1, bit_depth, color_type)),
                _ => (kind, vec![0; len]),
            })
            .collect();
        let png = png_from_chunks(1, bit_depth, color_type, &chunks);
        assert!(!spec_allows_plte_trns(color_type, bit_depth, &chunks));
        assert!(decode_png_rgba(&png).is_err());
        decode_png_image(&png).unwrap_err().to_string()
    };
    let (p, t, i): (&[u8; 4], &[u8; 4], &[u8; 4]) = (b"PLTE", b"tRNS", b"IDAT");
    for (color_type, bit_depth, layout, expected) in [
        (3, 8, &[(p, 3), (p, 3), (i, 0)][..], "duplicate PLTE"),
        (2, 8, &[(p, 3), (p, 3), (i, 0)], "duplicate PLTE"),
        (3, 8, &[(p, 3), (t, 1), (t, 1), (i, 0)], "duplicate tRNS"),
        (0, 8, &[(t, 2), (t, 2), (i, 0)], "duplicate tRNS"),
        (3, 8, &[(p, 3), (i, 0), (p, 3)], "duplicate PLTE"),
        (2, 8, &[(i, 0), (p, 3)], "misplaced PLTE"),
        (0, 8, &[(i, 0), (t, 2)], "misplaced tRNS"),
        (0, 8, &[(p, 3), (i, 0)], "PLTE chunk in grayscale"),
        (4, 8, &[(p, 3), (i, 0)], "PLTE chunk in grayscale"),
        (3, 8, &[(p, 0), (i, 0)], "invalid PLTE chunk length"),
        (3, 8, &[(p, 4), (i, 0)], "invalid PLTE chunk length"),
        (6, 16, &[(p, 771), (i, 0)], "invalid PLTE chunk length"),
        (3, 1, &[(p, 9), (i, 0)], "more entries than bit depth"),
        (3, 2, &[(p, 15), (i, 0)], "more entries than bit depth"),
        (3, 4, &[(p, 51), (i, 0)], "more entries than bit depth"),
        (3, 8, &[(t, 1), (p, 3), (i, 0)], "tRNS chunk before PLTE"),
        (2, 8, &[(t, 6), (p, 3), (i, 0)], "tRNS chunk before PLTE"),
        (3, 8, &[(t, 1), (i, 0)], "tRNS chunk before PLTE"),
        (3, 8, &[(p, 6), (t, 3), (i, 0)], "invalid tRNS chunk length"),
        (0, 8, &[(t, 1), (i, 0)], "invalid tRNS chunk length"),
        (0, 16, &[(t, 3), (i, 0)], "invalid tRNS chunk length"),
        (2, 8, &[(t, 5), (i, 0)], "invalid tRNS chunk length"),
        (2, 16, &[(t, 7), (i, 0)], "invalid tRNS chunk length"),
        (4, 8, &[(t, 2), (i, 0)], "tRNS chunk in PNG with alpha"),
        (6, 8, &[(t, 6), (i, 0)], "tRNS chunk in PNG with alpha"),
        (3, 8, &[(i, 0)], "missing PLTE"),
    ] {
        let err = reason(color_type, bit_depth, layout);
        assert!(
            err.contains(expected),
            "color type {color_type}: {err:?} lacks {expected:?}"
        );
    }
}

#[test]
fn valid_plte_and_trns_still_decode_to_the_right_pixels() {
    let decode = |bit_depth: u8, color_type: u8, extra: &[(&'static [u8; 4], &[u8])]| {
        let mut chunks: Vec<Chunk> = extra.iter().map(|&(k, p)| (k, p.to_vec())).collect();
        chunks.push((b"IDAT", zero_row_idat(1, bit_depth, color_type)));
        assert!(spec_allows_plte_trns(color_type, bit_depth, &chunks));
        let image = decode_png_image(&png_from_chunks(1, bit_depth, color_type, &chunks)).unwrap();
        (image.color_type(), image.pixels().to_vec())
    };
    let plte: &[u8] = &[10, 20, 30, 40, 50, 60];

    // Gray and RGB colour keys: a matching sample becomes transparent.
    assert_eq!(decode(8, 0, &[]), (ColorType::Gray, vec![0]));
    assert_eq!(
        decode(8, 0, &[(b"tRNS", &[0, 0])]),
        (ColorType::Rgba, vec![0; 4])
    );
    assert_eq!(
        decode(16, 0, &[(b"tRNS", &[0, 1])]),
        (ColorType::Rgba, vec![0, 0, 0, 255])
    );
    assert_eq!(
        decode(8, 2, &[(b"tRNS", &[0; 6])]),
        (ColorType::Rgba, vec![0; 4])
    );
    // A suggested palette on truecolour images is accepted and ignored,
    // whatever its size relative to the bit depth.
    assert_eq!(
        decode(8, 2, &[(b"PLTE", &[7; 768])]),
        (ColorType::Rgb, vec![0; 3])
    );
    assert_eq!(
        decode(16, 6, &[(b"PLTE", plte)]),
        (ColorType::Rgba, vec![0; 4])
    );
    assert_eq!(
        decode(8, 2, &[(b"PLTE", plte), (b"tRNS", &[0, 0, 0, 0, 0, 9])]),
        (ColorType::Rgba, vec![0, 0, 0, 255])
    );
    // Indexed: full-size palette for the bit depth, and tRNS tables that are
    // empty, shorter than, or as long as the palette.
    assert_eq!(
        decode(1, 3, &[(b"PLTE", plte)]),
        (ColorType::Rgb, vec![10, 20, 30])
    );
    assert_eq!(
        decode(1, 3, &[(b"PLTE", plte), (b"tRNS", &[])]),
        (ColorType::Rgb, vec![10, 20, 30])
    );
    assert_eq!(
        decode(1, 3, &[(b"PLTE", plte), (b"tRNS", &[77])]),
        (ColorType::Rgba, vec![10, 20, 30, 77])
    );
    assert_eq!(
        decode(1, 3, &[(b"PLTE", plte), (b"tRNS", &[255, 0])]),
        (ColorType::Rgba, vec![10, 20, 30, 255])
    );
}

#[test]
fn dimension_and_output_limits_are_distinct() {
    let max = i32::MAX as u32;
    for n in [0, max + 1, u32::MAX] {
        for (w, h) in [(n, 1), (1, n)] {
            assert!(matches!(
                decode_png_image(&ihdr_prefix(w, h, 1, 0)),
                Err(Error::InvalidDimensions { .. })
            ));
        }
    }
    for (w, h) in [(max, 1), (1, max), (max, max), (65536, 65536)] {
        assert!(matches!(
            decode_png_image(&ihdr_prefix(w, h, 1, 0)),
            Err(Error::LimitExceeded {
                what: "decoded output"
            })
        ));
    }
}
