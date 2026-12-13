use super::*;
use crate::encode_filtered_png;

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
        assert_eq!(decode_png_image(&insert(at, b"aBCD")).unwrap().pixels, [42]);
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
