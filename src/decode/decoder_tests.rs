//! Tests for the reusable [`Decoder`].
use super::*;
use crate::{BitDepth, Encoder};

fn sample(w: u32, h: u32, ch: usize, seed: u8) -> Vec<u8> {
    (0..w as usize * h as usize * ch)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn png(enc: &mut Encoder, w: u32, h: u32, ct: ColorType, seed: u8) -> Vec<u8> {
    let px = sample(w, h, ct.channels() as usize, seed);
    enc.encode(&px, w, h, ct, BitDepth::Eight).unwrap()
}

#[test]
fn reuse_across_formats_and_sizes_matches_free_functions() {
    let mut enc = Encoder::new();
    let cases = [
        (64, 48, ColorType::Rgba),
        (3, 5, ColorType::Gray),
        (200, 17, ColorType::Rgb),
        (1, 1, ColorType::Rgba),
        (33, 90, ColorType::Gray),
        (8, 8, ColorType::Rgb),
    ];
    let mut dec = Decoder::new();
    let mut dst = vec![9u8; 7];
    for (i, &(w, h, ct)) in cases.iter().enumerate() {
        let data = png(&mut enc, w, h, ct, i as u8);
        let expected = decode(&data).unwrap();
        let got = dec.decode(&data).unwrap();
        assert_eq!(got, expected, "decode case {i}");

        let (ew, eh, erg) = decode_rgba(&data).unwrap();
        let dims = dec.decode_rgba_into(&data, &mut dst).unwrap();
        assert_eq!(dims, (ew, eh));
        assert_eq!(dst, erg, "rgba_into case {i}");
    }
}

#[test]
fn rgba_into_reuses_destination_and_clears_on_error() {
    let mut enc = Encoder::new();
    let big = png(&mut enc, 64, 64, ColorType::Rgb, 1);
    let mut dec = Decoder::new();
    let mut dst = Vec::new();
    dec.decode_rgba_into(&big, &mut dst).unwrap();
    assert_eq!(dst.len(), 64 * 64 * 4);
    let small = png(&mut enc, 2, 2, ColorType::Gray, 2);
    dec.decode_rgba_into(&small, &mut dst).unwrap();
    assert_eq!(dst.len(), 16);
    assert!(dec.decode_rgba_into(b"not a png", &mut dst).is_err());
    assert!(dst.is_empty());
    // Decoder still works after an error.
    dec.decode_rgba_into(&small, &mut dst).unwrap();
    assert_eq!(dst.len(), 16);
}

#[test]
fn with_max_bytes_rejects_and_allows() {
    let mut enc = Encoder::new();
    let data = png(&mut enc, 10, 10, ColorType::Rgba, 3); // 400 bytes decoded
    let mut tight = Decoder::new().with_max_bytes(399);
    assert!(matches!(
        tight.decode(&data),
        Err(Error::LimitExceeded { .. })
    ));
    let mut dst = Vec::new();
    assert!(matches!(
        tight.decode_rgba_into(&data, &mut dst),
        Err(Error::LimitExceeded { .. })
    ));
    let mut exact = Decoder::new().with_max_bytes(400);
    assert_eq!(exact.decode(&data).unwrap().pixels().len(), 400);
    // Values above the crate cap are clamped, not honored.
    let huge = Decoder::new().with_max_bytes(usize::MAX);
    assert_eq!(huge.max_bytes, MAX_DECODED_BYTES);
}

#[test]
fn compact_conversion_matches_direct_rgba() {
    let mut enc = Encoder::new();
    for color in [
        ColorType::Gray,
        ColorType::Rgb,
        ColorType::GrayAlpha,
        ColorType::Rgba,
    ] {
        let data = png(&mut enc, 5, 4, color, 4);
        let image = decode(&data).unwrap();
        let ptr = image.pixels().as_ptr();
        let rgba = image.into_rgba8().unwrap();
        if color == ColorType::Rgba {
            assert_eq!(ptr, rgba.as_ptr());
        }
        assert_eq!(rgba, decode_rgba(&data).unwrap().2);
    }
}

#[test]
fn rgba_expansion_respects_limit() {
    // Header-only Gray8 16384x16384: 256 MiB decoded, 1 GiB as RGBA.
    let mut hdr = Vec::new();
    hdr.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    hdr.extend_from_slice(&13u32.to_be_bytes());
    let mut body = b"IHDR".to_vec();
    body.extend_from_slice(&16384u32.to_be_bytes());
    body.extend_from_slice(&16384u32.to_be_bytes());
    body.extend_from_slice(&[8, 0, 0, 0, 0]);
    hdr.extend_from_slice(&body);
    hdr.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
    let mut dst = Vec::new();
    assert!(matches!(
        Decoder::new().decode_rgba_into(&hdr, &mut dst),
        Err(Error::LimitExceeded { .. })
    ));
    assert!(matches!(
        decode_rgba(&hdr),
        Err(Error::LimitExceeded { .. })
    ));
}

#[test]
fn tiny_rgba_accepted_at_exact_limit() {
    let mut enc = Encoder::new();
    let data = png(&mut enc, 1, 1, ColorType::Rgba, 7);
    let mut dec = Decoder::new().with_max_bytes(4);
    assert_eq!(dec.decode(&data).unwrap().pixels().len(), 4);
    let mut dst = Vec::new();
    assert_eq!(dec.decode_rgba_into(&data, &mut dst).unwrap(), (1, 1));
    assert_eq!(dst.len(), 4);
}

#[test]
fn long_axes_roundtrip() {
    let mut enc = Encoder::new();
    for (w, h) in [(16385, 1), (1, 16385), (40000, 1), (3, 70000)] {
        for ct in [ColorType::Gray, ColorType::Rgb, ColorType::Rgba] {
            let ch = ct.channels() as usize;
            let pixels = sample(w, h, ch, 17);
            let data = enc.encode(&pixels, w, h, ct, BitDepth::Eight).unwrap();
            assert_eq!(dimensions(&data).unwrap(), (w, h));
            let image = decode(&data).unwrap();
            assert_eq!(image.color_type(), ct);
            assert_eq!(image.pixels(), pixels);
            let (rw, rh, rgba) = decode_rgba(&data).unwrap();
            assert_eq!((rw, rh), (w, h));
            let expected = pixels.chunks_exact(ch).flat_map(|p| match *p {
                [g] => [g, g, g, 255],
                [r, g, b] => [r, g, b, 255],
                [r, g, b, a] => [r, g, b, a],
                _ => unreachable!(),
            });
            assert!(rgba.into_iter().eq(expected));
        }
    }
}

#[test]
fn rgba_budget_checked_before_inflate_when_compact_fits() {
    for ct in [ColorType::Gray, ColorType::Rgb] {
        let data = png(&mut Encoder::new(), 10, 10, ct, 7);
        let mut dec = Decoder::new().with_max_bytes(399);
        let mut dst = vec![1; 400];
        assert!(matches!(
            dec.decode_rgba_into(&data, &mut dst),
            Err(Error::LimitExceeded {
                what: "RGBA output"
            })
        ));
        assert!(dst.is_empty());
        assert_eq!(dec.filtered.capacity(), 0);
        assert_eq!(dec.decode(&data).unwrap().color_type(), ct);
        assert_eq!(
            dec.with_max_bytes(400)
                .decode_rgba_into(&data, &mut dst)
                .unwrap(),
            (10, 10)
        );
    }
}
