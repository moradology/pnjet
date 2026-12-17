//! Encode every palette PNG in a directory with pnjet and the `png` crate's
//! presets, and print total output bytes and encode time as JSON.
//!
//! Usage: `cargo run --release -- <tiles-dir>`
use std::{fs, hint::black_box, time::Instant};

struct Indexed {
    w: u32,
    h: u32,
    idx: Vec<u8>,
    plte: Vec<u8>,
    trns: Option<Vec<u8>>,
}

fn read_indexed(data: &[u8]) -> Option<Indexed> {
    let mut dec = png::Decoder::new(data);
    dec.set_transformations(png::Transformations::IDENTITY);
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()];
    let i = r.next_frame(&mut buf).ok()?;
    if i.color_type != png::ColorType::Indexed {
        return None;
    }
    let (w, h, depth) = (i.width, i.height, i.bit_depth as u8);
    let row_bytes = (w as usize * depth as usize).div_ceil(8);
    let mut idx = Vec::with_capacity((w * h) as usize);
    for y in 0..h as usize {
        let row = &buf[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..w as usize {
            idx.push(match depth {
                8 => row[x],
                4 => (row[x / 2] >> (4 - 4 * (x % 2))) & 15,
                2 => (row[x / 4] >> (6 - 2 * (x % 4))) & 3,
                1 => (row[x / 8] >> (7 - (x % 8))) & 1,
                _ => return None,
            });
        }
    }
    let info = r.info();
    Some(Indexed {
        w,
        h,
        idx,
        plte: info.palette.as_ref()?.to_vec(),
        trns: info.trns.as_ref().map(|t| t.to_vec()),
    })
}

fn png_encode(t: &Indexed, compression: png::Compression, adaptive: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, t.w, t.h);
    e.set_color(png::ColorType::Indexed);
    e.set_depth(png::BitDepth::Eight);
    e.set_palette(t.plte.clone());
    if let Some(x) = &t.trns {
        e.set_trns(x.clone());
    }
    e.set_compression(compression);
    e.set_filter(png::FilterType::Sub);
    if adaptive {
        e.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
    }
    let mut w = e.write_header().unwrap();
    w.write_image_data(&t.idx).unwrap();
    drop(w);
    out
}

/// Best-of-7 mean over 100 runs, in microseconds.
fn time_us(mut f: impl FnMut()) -> f64 {
    for _ in 0..10 {
        f();
    }
    let mut best = f64::MAX;
    for _ in 0..7 {
        let t = Instant::now();
        for _ in 0..100 {
            f();
        }
        best = best.min(t.elapsed().as_secs_f64() / 100.0);
    }
    best * 1e6
}

fn main() {
    let dir = std::env::args_os().nth(1).expect("usage: pnjet-pareto <tiles-dir>");
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    files.sort();
    let tiles: Vec<Indexed> = files
        .iter()
        .filter_map(|p| read_indexed(&fs::read(p).unwrap()))
        .collect();
    assert!(!tiles.is_empty(), "no palette PNGs found");

    let presets = [
        ("png Fast+Sub", png::Compression::Fast, false),
        ("png Fast+adaptive", png::Compression::Fast, true),
        ("png Default", png::Compression::Default, true),
        ("png Best", png::Compression::Best, true),
    ];
    let raw: usize = tiles.iter().map(|t| t.idx.len()).sum();
    let mut rows = Vec::new();

    let mut enc = pnjet::Encoder::new();
    let (mut bytes, mut us) = (0, 0.0);
    for t in &tiles {
        let out = enc.encode_indexed(&t.idx, t.w, t.h, &t.plte, t.trns.as_deref()).unwrap();
        bytes += out.len();
        us += time_us(|| {
            black_box(enc.encode_indexed(black_box(&t.idx), t.w, t.h, &t.plte, t.trns.as_deref()).unwrap());
        });
    }
    rows.push(("pnjet", bytes, us));

    for (name, c, adaptive) in presets {
        let (mut bytes, mut us) = (0, 0.0);
        for t in &tiles {
            bytes += png_encode(t, c, adaptive).len();
            us += time_us(|| {
                black_box(png_encode(black_box(t), c, adaptive));
            });
        }
        rows.push((name, bytes, us));
    }

    println!("{{\"tiles\": {}, \"raw_bytes\": {raw}, \"results\": [", tiles.len());
    for (i, (name, bytes, us)) in rows.iter().enumerate() {
        let comma = if i + 1 < rows.len() { "," } else { "" };
        println!("  {{\"name\": \"{name}\", \"bytes\": {bytes}, \"us_total\": {us:.1}}}{comma}");
    }
    println!("]}}");
}
