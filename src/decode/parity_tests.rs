//! Parity tests for the fast indexed / gray+alpha row paths and bounded inflate reservation.
use super::*;
use std::io::Write;

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
}

/// Build a PNG from already-packed rows (filter type 0 for every row).
fn build_png(
    w: u32,
    h: u32,
    depth: u8,
    color: u8,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
    rows: &[Vec<u8>],
) -> Vec<u8> {
    let mut raw = Vec::new();
    for r in rows {
        raw.push(0);
        raw.extend_from_slice(r);
    }
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(&raw).unwrap();
    let z = enc.finish().unwrap();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[depth, color, 0, 0, 0]);
    let mut png = PNG_SIG.to_vec();
    chunk(&mut png, b"IHDR", &ihdr);
    if let Some(p) = plte {
        chunk(&mut png, b"PLTE", p);
    }
    if let Some(t) = trns {
        chunk(&mut png, b"tRNS", t);
    }
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn palette(n: usize) -> Vec<u8> {
    (0..n)
        .flat_map(|i| [(i * 7) as u8, (i * 13 + 1) as u8, (255 - i * 5 % 256) as u8])
        .collect()
}

fn pack(indices: &[u8], depth: u8) -> Vec<u8> {
    let per = 8 / depth as usize;
    indices
        .chunks(per)
        .map(|c| {
            c.iter().enumerate().fold(0u8, |acc, (i, &v)| {
                acc | (v << (8 - depth as usize * (i + 1)))
            })
        })
        .collect()
}

#[test]
fn indexed_matches_reference_all_depths() {
    for (depth, n) in [(1u8, 2usize), (2, 4), (4, 16), (8, 200)] {
        let (w, h) = (13u32, 5u32);
        let pal = palette(n);
        let idx: Vec<Vec<u8>> = (0..h as usize)
            .map(|y| {
                (0..w as usize)
                    .map(|x| ((x * 3 + y * 5) % n) as u8)
                    .collect()
            })
            .collect();
        let rows: Vec<Vec<u8>> = idx.iter().map(|r| pack(r, depth)).collect();
        let trns: Vec<u8> = (0..n.min(9)).map(|i| (i * 20) as u8).collect();

        // Without tRNS: RGB output.
        let img = decode_png_image(&build_png(w, h, depth, 3, Some(&pal), None, &rows)).unwrap();
        assert_eq!(img.color_type(), ColorType::Rgb);
        let want: Vec<u8> = idx
            .iter()
            .flatten()
            .flat_map(|&i| pal[i as usize * 3..i as usize * 3 + 3].to_vec())
            .collect();
        assert_eq!(img.pixels(), &want[..], "depth {depth} rgb");

        // With a short tRNS: entries past it are opaque.
        let img =
            decode_png_image(&build_png(w, h, depth, 3, Some(&pal), Some(&trns), &rows)).unwrap();
        assert_eq!(img.color_type(), ColorType::Rgba);
        let want: Vec<u8> = idx
            .iter()
            .flatten()
            .flat_map(|&i| {
                let i = i as usize;
                [
                    pal[i * 3],
                    pal[i * 3 + 1],
                    pal[i * 3 + 2],
                    trns.get(i).copied().unwrap_or(255),
                ]
            })
            .collect();
        assert_eq!(img.pixels(), &want[..], "depth {depth} rgba");
    }
}

#[test]
fn indexed_out_of_range_index_is_rejected() {
    for (depth, pal_n, bad) in [
        (8u8, 4usize, 4u8),
        (8, 4, 255),
        (4, 3, 3),
        (2, 2, 3),
        (1, 1, 1),
    ] {
        let mut idx = vec![0u8; 8];
        idx[5] = bad;
        let rows = vec![pack(&idx, depth)];
        let pal = palette(pal_n);
        let t = [10u8, 20];
        for trns in [None, Some(&t[..pal_n.min(2)])] {
            let png = build_png(8, 1, depth, 3, Some(&pal), trns, &rows);
            assert!(
                matches!(
                    decode_png_image(&png),
                    Err(Error::CorruptStream {
                        reason: "palette index out of range"
                    })
                ),
                "depth {depth} bad {bad}"
            );
        }
    }
}

#[test]
fn gray_alpha_8_matches_reference() {
    let (w, h) = (7u32, 3u32);
    let rows: Vec<Vec<u8>> = (0..h as usize)
        .map(|y| {
            (0..w as usize)
                .flat_map(|x| [(x * 31 + y) as u8, (255 - x * 9 - y) as u8])
                .collect()
        })
        .collect();
    let img = decode_png_image(&build_png(w, h, 8, 4, None, None, &rows)).unwrap();
    assert_eq!(img.color_type(), ColorType::Rgba);
    let want: Vec<u8> = rows
        .iter()
        .flat_map(|r| r.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]))
        .collect();
    assert_eq!(img.pixels(), &want[..]);
}

#[test]
fn tiny_inflate_bomb_is_bounded() {
    // ~1 MiB of zeros compresses to ~1 KiB; asking for a huge limit must not
    // pre-reserve the limit, and exceeding a small limit must still error.
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(&vec![0u8; 1 << 20]).unwrap();
    let z = enc.finish().unwrap();
    assert!(z.len() < 2048);
    assert_eq!(crate::inflate_zlib(&z, 1 << 28).unwrap().len(), 1 << 20);
    assert!(matches!(
        crate::inflate_zlib(&z, 1000),
        Err(Error::LimitExceeded { .. })
    ));
    // Reservation is bounded by input size, not by the limit.
    let out = crate::inflate_zlib(&z, usize::MAX / 2).unwrap();
    assert_eq!(out.len(), 1 << 20);
    assert!(out.capacity() < 1 << 24);
}
