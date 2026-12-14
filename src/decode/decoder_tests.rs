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
        let expected = decode_png_image(&data).unwrap();
        let got = dec.decode(&data).unwrap();
        assert_eq!(got, expected, "decode case {i}");

        let (ew, eh, erg) = decode_png_rgba(&data).unwrap();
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
fn root_aliases_match() {
    let mut enc = Encoder::new();
    let data = png(&mut enc, 5, 4, ColorType::Rgb, 4);
    assert_eq!(decode(&data).unwrap(), decode_png_image(&data).unwrap());
    assert_eq!(decode_rgba(&data).unwrap(), decode_png_rgba(&data).unwrap());
}
