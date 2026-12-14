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
fn rejects_trailing_bytes_after_idat_zlib_stream() {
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
    let err = decode_png_image(&single_idat_trailing).unwrap_err();
    assert!(err.to_string().contains("trailing"), "{err}");
    assert!(decode_png_rgba(&single_idat_trailing).is_err());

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
    let err = decode_png_image(&concat_zlib_png).unwrap_err();
    assert!(err.to_string().contains("trailing"), "{err}");

    // 4. Direct inflate_zlib with exact-cap output and a trailing byte.
    let err = crate::inflate_zlib(&extended, 2).unwrap_err();
    assert!(err.to_string().contains("trailing"), "{err}");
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
