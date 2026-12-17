//! Regressions from the libpng / Pillow / `png` differential oracle (issue #53).

use std::io::Write;

use super::*;

fn chunk(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc = crc32fast::Hasher::new();
    crc.update(kind);
    crc.update(payload);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
    out
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

/// Unfiltered (filter type 0) scanlines for a `w`×`h` grid of samples
/// (`channels` per pixel), packed at `bit_depth`, optionally Adam7-interlaced.
fn filtered_scanlines(
    w: u32,
    h: u32,
    channels: usize,
    bit_depth: u8,
    interlace: bool,
    samples: &[u16],
) -> Vec<u8> {
    let bd = bit_depth as usize;
    let mut out = Vec::new();
    let mut emit_row = |xs: &[u32], y: u32| {
        out.push(0);
        let mut bits: Vec<u8> = Vec::new();
        let mut acc = 0u32;
        let mut n = 0usize;
        for &x in xs {
            for c in 0..channels {
                let s = samples[(y * w + x) as usize * channels + c];
                if bd == 16 {
                    bits.extend_from_slice(&s.to_be_bytes());
                } else {
                    acc = (acc << bd) | u32::from(s);
                    n += bd;
                    if n == 8 {
                        bits.push(acc as u8);
                        (acc, n) = (0, 0);
                    }
                }
            }
        }
        if n > 0 {
            bits.push((acc << (8 - n)) as u8);
        }
        out.extend_from_slice(&bits);
    };
    if interlace {
        for p in 0..7 {
            let xs: Vec<u32> = (ADAM7_X0[p]..w).step_by(ADAM7_XSTEP[p] as usize).collect();
            if xs.is_empty() {
                continue;
            }
            for y in (ADAM7_Y0[p]..h).step_by(ADAM7_YSTEP[p] as usize) {
                emit_row(&xs, y);
            }
        }
    } else {
        let xs: Vec<u32> = (0..w).collect();
        for y in 0..h {
            emit_row(&xs, y);
        }
    }
    out
}

fn build_png(
    w: u32,
    h: u32,
    bit_depth: u8,
    color_type: u8,
    interlace: bool,
    pre_idat: &[Vec<u8>],
    idat: &[u8],
) -> Vec<u8> {
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[bit_depth, color_type, 0, 0, u8::from(interlace)]);
    let mut png = PNG_SIG.to_vec();
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    for c in pre_idat {
        png.extend_from_slice(c);
    }
    png.extend_from_slice(&chunk(b"IDAT", idat));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

/// Gray (1/2/4/8/16) and RGB (8/16) `tRNS` keys with bits above the image bit
/// depth: libpng, Pillow and `png` compare only the low `bit_depth` bits.
#[test]
fn trns_key_is_masked_to_bit_depth() {
    // (color_type, bit_depth, tRNS payload, masked key per channel)
    let cases: &[(u8, u8, &[u8], &[u16])] = &[
        (0, 1, &[0x00, 0x03], &[1]),
        (0, 1, &[0xFF, 0xFE], &[0]),
        (0, 2, &[0x00, 0x06], &[2]),
        (0, 2, &[0xAB, 0xCD], &[1]),
        (0, 4, &[0x00, 0x11], &[1]),
        (0, 4, &[0x12, 0x3F], &[15]),
        (0, 8, &[0x01, 0x01], &[1]),
        (0, 8, &[0xFF, 0x80], &[0x80]),
        (0, 16, &[0x01, 0x01], &[0x0101]),
        (2, 8, &[0x01, 0x01, 0x00, 0x02, 0x00, 0x03], &[1, 2, 3]),
        (2, 8, &[0xFF, 0x01, 0x80, 0x02, 0x7F, 0x03], &[1, 2, 3]),
        (
            2,
            16,
            &[0x01, 0x01, 0x00, 0x02, 0x00, 0x03],
            &[0x0101, 2, 3],
        ),
    ];
    let (w, h) = (11u32, 9u32);
    for &(ct, bd, trns, key) in cases {
        let channels = key.len();
        let max = u16::MAX >> (16 - bd);
        // Deterministic samples spanning the full range, with the key planted
        // at a few positions (including every Adam7 pass's first pixel).
        let mut samples: Vec<u16> = (0..(w * h) as usize * channels)
            .map(|i| ((i as u32).wrapping_mul(2_654_435_761) >> 7) as u16 & max)
            .collect();
        for (x, y) in [
            (0, 0),
            (4, 0),
            (0, 4),
            (2, 0),
            (0, 2),
            (1, 0),
            (0, 1),
            (10, 8),
        ] {
            let at = (y * w + x) as usize * channels;
            samples[at..at + channels].copy_from_slice(key);
        }
        let plain = |s: u16| -> u8 {
            match bd {
                16 => (s >> 8) as u8,
                8 => s as u8,
                _ => scale_subbyte_gray(s as u8, bd),
            }
        };
        let want: Vec<u8> = samples
            .chunks_exact(channels)
            .flat_map(|px| {
                let a = if px == key { 0 } else { 255 };
                let v: Vec<u8> = px.iter().map(|&s| plain(s)).collect();
                if channels == 1 {
                    [v[0], v[0], v[0], a]
                } else {
                    [v[0], v[1], v[2], a]
                }
            })
            .collect();
        assert!(want.chunks(4).any(|p| p[3] == 0));
        for interlace in [false, true] {
            let raw = filtered_scanlines(w, h, channels, bd, interlace, &samples);
            let png = build_png(
                w,
                h,
                bd,
                ct,
                interlace,
                &[chunk(b"tRNS", trns)],
                &zlib(&raw),
            );
            let img = decode_png_image(&png).unwrap();
            assert_eq!(img.color_type(), ColorType::Rgba);
            assert_eq!(
                img.pixels(),
                &want[..],
                "ct={ct} bd={bd} trns={trns:02x?} interlace={interlace}"
            );
            let (_, _, rgba) = decode_png_rgba(&png).unwrap();
            assert_eq!(rgba, want);
        }
    }
}

/// Exact oracle pixels from the issue report (libpng / Pillow / `png`).
#[test]
fn trns_high_bits_match_reported_oracle_pixels() {
    let gray = |bd: u8, sample: u16, trns: [u8; 2]| {
        let raw = filtered_scanlines(1, 1, 1, bd, false, &[sample]);
        let png = build_png(1, 1, bd, 0, false, &[chunk(b"tRNS", &trns)], &zlib(&raw));
        decode_png_rgba(&png).unwrap().2
    };
    assert_eq!(gray(8, 1, [0x01, 0x01]), [1, 1, 1, 0]);
    assert_eq!(gray(1, 1, [0x00, 0x03]), [255, 255, 255, 0]);
    assert_eq!(gray(4, 1, [0x00, 0x11]), [17, 17, 17, 0]);

    let raw = filtered_scanlines(1, 1, 3, 8, false, &[1, 2, 3]);
    let trns = [0x01, 0x01, 0x00, 0x02, 0x00, 0x03];
    let png = build_png(1, 1, 8, 2, false, &[chunk(b"tRNS", &trns)], &zlib(&raw));
    assert_eq!(decode_png_rgba(&png).unwrap().2, [1, 2, 3, 0]);
}

/// A zlib stream that inflates to more than the header implies is a corrupt
/// stream, not a size-limit violation; real `max_bytes` limits still report
/// `LimitExceeded`.
#[test]
fn excess_inflated_idat_is_corrupt_stream_not_limit_exceeded() {
    let (w, h) = (17u32, 19u32);
    let px: Vec<u16> = (0..w * h * 4).map(|i| (i * 7 % 256) as u16).collect();
    for interlace in [false, true] {
        let raw = filtered_scanlines(w, h, 4, 8, interlace, &px);
        let exact = build_png(w, h, 8, 6, interlace, &[], &zlib(&raw));
        let want: Vec<u8> = px.iter().map(|&s| s as u8).collect();
        assert_eq!(decode_png_rgba(&exact).unwrap().2, want);

        for extra in [1usize, 10, 4096] {
            let mut padded = raw.clone();
            padded.resize(raw.len() + extra, 0);
            let png = build_png(w, h, 8, 6, interlace, &[], &zlib(&padded));
            for err in [
                decode_png_image(&png).unwrap_err(),
                decode_png_rgba(&png).unwrap_err(),
                Decoder::new().decode(&png).unwrap_err(),
            ] {
                assert!(
                    matches!(err, Error::CorruptStream { .. }),
                    "extra={extra} interlace={interlace}: {err:?}"
                );
            }
        }
    }

    // A genuine output limit is still `LimitExceeded`.
    let raw = filtered_scanlines(w, h, 4, 8, false, &px);
    let png = build_png(w, h, 8, 6, false, &[], &zlib(&raw));
    let limit = (w * h * 4) as usize - 1;
    assert!(matches!(
        Decoder::new().with_max_bytes(limit).decode(&png),
        Err(Error::LimitExceeded { .. })
    ));
    assert!(
        Decoder::new()
            .with_max_bytes(limit + 1)
            .decode(&png)
            .is_ok()
    );
}

#[test]
fn sync_flush_after_every_gray_scanline() {
    for h in [180u32, 4096] {
        let pixels: Vec<_> = (0..h).map(|y| y as u8).collect();
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        for &gray in &pixels {
            enc.write_all(&[0, gray]).unwrap();
            enc.flush().unwrap();
        }
        let idat = enc.finish().unwrap();
        let f = 2 * pixels.len();
        assert!(idat.len() > f + f / 8 + 1024);
        let png = build_png(1, h, 8, 0, false, &[], &idat);
        assert_eq!(decode_png_image(&png).unwrap().pixels(), pixels);
        let mut tight = Decoder::new().with_max_bytes(pixels.len() - 1);
        assert!(matches!(
            tight.decode(&png),
            Err(Error::LimitExceeded {
                what: "decoded output"
            })
        ));
    }
}

#[test]
fn long_axes_packed_adam7() {
    for (w, h) in [(40001, 3), (3, 20001)] {
        let samples: Vec<_> = (0..w * h).map(|i| (i % 4) as u16).collect();
        let rows = filtered_scanlines(w, h, 1, 2, true, &samples);
        let png = build_png(w, h, 2, 0, true, &[], &zlib(&rows));
        let img = decode_png_image(&png).unwrap();
        assert!(
            img.pixels()
                .iter()
                .copied()
                .eq(samples.iter().map(|&v| v as u8 * 85))
        );
    }
}

#[test]
fn compressed_limit_counts_all_idats() {
    // Insert empty non-final stored blocks before a valid first deflate block.
    let mut stream = zlib(&[0, 42]);
    stream.splice(2..2, [0, 0, 0, 255, 255].repeat(400));
    for split in [0, 1000] {
        let first = chunk(b"IDAT", &stream[..split]);
        let chunks = if split == 0 {
            &[][..]
        } else {
            std::slice::from_ref(&first)
        };
        let png = build_png(1, 1, 8, 0, false, chunks, &stream[split..]);
        assert!(matches!(
            decode_png_image(&png),
            Err(Error::LimitExceeded {
                what: "compressed IDAT"
            })
        ));
    }
}

#[test]
fn transparency_expansion_checks_budget_before_inflate() {
    // Gray fits exactly, but tRNS requires RGBA. An invalid stream would
    // produce a different error if inflation ran first.
    let png = build_png(
        40000,
        1,
        8,
        0,
        false,
        &[chunk(b"tRNS", &[0, 42])],
        &[0xff; 4],
    );
    let mut dec = Decoder::new().with_max_bytes(40000);
    assert!(matches!(
        dec.decode(&png),
        Err(Error::LimitExceeded {
            what: "decoded output"
        })
    ));
}

#[test]
fn direct_rgba_matches_compact_expansion() {
    let (w, h) = (13, 9);
    let size = (w * h * 4) as usize;
    let mut decoder = Decoder::new().with_max_bytes(size);
    let mut dst = vec![42; size];
    let allocation = dst.as_ptr();
    for (ct, channels, depths) in [
        (0, 1, &[1, 2, 4, 8, 16][..]),
        (2, 3, &[8, 16]),
        (3, 1, &[1, 2, 4, 8]),
        (4, 2, &[8, 16]),
        (6, 4, &[8, 16]),
    ] {
        for &depth in depths {
            let mask = u16::MAX >> (16 - depth);
            let mut samples: Vec<u16> = (0..w as usize * h as usize * channels)
                .map(|i| (i as u16).wrapping_mul(0x3517) & mask)
                .collect();
            let mut chunks = Vec::new();
            let mut transparency = vec![None];
            match ct {
                0 | 2 => {
                    let key: Vec<_> = samples[..channels]
                        .iter()
                        .flat_map(|s| s.to_be_bytes())
                        .collect();
                    // A near miss with identical high bytes at depth 16.
                    samples.copy_within(..channels, channels);
                    samples[channels] ^= 1;
                    transparency.push(Some(key));
                }
                3 => {
                    let entries = 1usize << depth;
                    let palette: Vec<_> = (0..entries)
                        .flat_map(|i| [i as u8, 99, !(i as u8)])
                        .collect();
                    chunks.push(chunk(b"PLTE", &palette));
                    transparency.push(Some(vec![255; entries]));
                    transparency.push(Some(vec![0, 127]));
                }
                _ => {}
            }
            for alpha in transparency {
                let mut pre = chunks.clone();
                if let Some(t) = &alpha {
                    pre.push(chunk(b"tRNS", t));
                }
                for adam7 in [false, true] {
                    let rows = filtered_scanlines(w, h, channels, depth, adam7, &samples);
                    let png = build_png(w, h, depth, ct, adam7, &pre, &zlib(&rows));
                    let compact = decode_png_image(&png).unwrap();
                    let ch = compact.color_type().channels() as usize;
                    let expected: Vec<_> = compact
                        .pixels()
                        .chunks_exact(ch)
                        .flat_map(|p| match *p {
                            [g] => [g, g, g, 255],
                            [r, g, b] => [r, g, b, 255],
                            [r, g, b, a] => [r, g, b, a],
                            _ => unreachable!(),
                        })
                        .collect();
                    if matches!(ct, 0 | 2) && alpha.is_some() {
                        assert_eq!((expected[3], expected[7]), (0, 255));
                    }
                    let (rw, rh, rgba) = decode_png_rgba(&png).unwrap();
                    assert_eq!((rw, rh), (w, h));
                    assert_eq!(
                        rgba, expected,
                        "type {ct}, depth {depth}, Adam7 {adam7}, alpha {alpha:?}"
                    );
                    assert_eq!(decoder.decode_rgba_into(&png, &mut dst).unwrap(), (w, h));
                    assert_eq!(dst, expected);
                    assert_eq!(dst.as_ptr(), allocation);
                }
            }
        }
    }
}

#[test]
fn rgba_into_clears_partial_output_on_bad_palette_index() {
    let png = build_png(
        1,
        2,
        8,
        3,
        false,
        &[chunk(b"PLTE", &[1, 2, 3])],
        &zlib(&[0, 0, 0, 1]),
    );
    let mut dst = vec![9; 8];
    let allocation = dst.as_ptr();
    assert!(matches!(
        Decoder::new().decode_rgba_into(&png, &mut dst),
        Err(Error::CorruptStream { .. })
    ));
    assert!(dst.is_empty());
    assert_eq!(dst.as_ptr(), allocation);
}
