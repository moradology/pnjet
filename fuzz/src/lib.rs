use pnjet::{BitDepth, ColorType, Encoder, decode_png_image, decode_png_rgba};
use std::io::Cursor;

pub enum Mode {
    Direct,
    Indexed,
    Differential,
}

pub fn exercise(data: &[u8], mode: Mode) {
    // Cycle short inputs so even one-byte mutations exercise a complete image.
    if data.is_empty() {
        return;
    }
    let mut bytes = data.iter().copied().cycle();
    let widths = [
        1, 2, 3, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129,
    ];
    let w = widths[bytes.next().unwrap() as usize % widths.len()];
    let h = 1 + u32::from(bytes.next().unwrap() % 16);
    let format = bytes.next().unwrap();
    let indexed = match mode {
        Mode::Direct => false,
        Mode::Indexed => true,
        Mode::Differential => format & 8 != 0,
    };
    let color = if indexed {
        ColorType::Indexed
    } else {
        [
            ColorType::Gray,
            ColorType::Rgb,
            ColorType::GrayAlpha,
            ColorType::Rgba,
        ][usize::from(format & 3)]
    };
    let depth = if !indexed && format & 4 != 0 {
        BitDepth::Sixteen
    } else {
        BitDepth::Eight
    };
    let filter = bytes.next().unwrap() % 5;
    let entries = usize::from(bytes.next().unwrap()) + 1;
    let alpha = bytes.next().unwrap();
    let palette: Vec<_> = bytes
        .by_ref()
        .take(if indexed { entries * 3 } else { 0 })
        .collect();
    let trns = (indexed && alpha != 0).then(|| {
        let len = if alpha == 255 {
            entries
        } else {
            1 + usize::from(alpha - 1) % entries
        };
        bytes.by_ref().take(len).collect::<Vec<_>>()
    });
    let trns = trns.as_deref();
    let stride = usize::from(depth.bits() / 8);
    let bpp = usize::from(color.channels()) * stride;
    let raw: Vec<_> = bytes
        .take(w as usize * h as usize * bpp)
        .map(|v| {
            if indexed {
                (usize::from(v) % entries) as u8
            } else {
                v
            }
        })
        .collect();

    let mut enc = Encoder::new();
    let mut out = vec![0xaa; 64];
    let allocated = if indexed {
        let png = enc.encode_indexed(&raw, w, h, &palette, trns).unwrap();
        enc.encode_indexed_into(&raw, w, h, &palette, trns, &mut out)
            .unwrap();
        png
    } else {
        let png = enc.encode(&raw, w, h, color, depth).unwrap();
        enc.encode_into(&raw, w, h, color, depth, &mut out).unwrap();
        png
    };
    assert_eq!(allocated, out);

    let filtered = filter_rows(&raw, w as usize * bpp, bpp, filter);
    if indexed {
        enc.encode_indexed_prefiltered_into(&filtered, w, h, &palette, trns, &mut out)
            .unwrap();
    } else {
        enc.encode_prefiltered_into(&filtered, w, h, color, depth, &mut out)
            .unwrap();
    }

    // pnjet keeps the high byte and expands GrayAlpha and palette images.
    let layout = match color {
        ColorType::GrayAlpha => ColorType::Rgba,
        ColorType::Indexed if trns.is_some_and(|a| a.iter().any(|&v| v != 255)) => ColorType::Rgba,
        ColorType::Indexed => ColorType::Rgb,
        _ => color,
    };
    let mut rgba = Vec::new();
    for p in raw.chunks_exact(bpp) {
        rgba.extend(match color {
            ColorType::Gray => [p[0], p[0], p[0], 255],
            ColorType::GrayAlpha => [p[0], p[0], p[0], p[stride]],
            ColorType::Rgb => [p[0], p[stride], p[2 * stride], 255],
            ColorType::Rgba => [p[0], p[stride], p[2 * stride], p[3 * stride]],
            ColorType::Indexed => {
                let i = usize::from(p[0]);
                let rgb = &palette[3 * i..];
                [
                    rgb[0],
                    rgb[1],
                    rgb[2],
                    trns.and_then(|a| a.get(i)).copied().unwrap_or(255),
                ]
            }
            _ => unreachable!(),
        });
    }
    let native: Vec<_> = rgba
        .chunks_exact(4)
        .flat_map(|p| &p[..usize::from(layout.channels())])
        .copied()
        .collect();
    for encoded in [&allocated, &out] {
        let img = decode_png_image(encoded).unwrap();
        assert_eq!(
            (img.width(), img.height(), img.color_type()),
            (w, h, layout)
        );
        assert_eq!(img.pixels(), native);
        let (width, height, pixels) = decode_png_rgba(encoded).unwrap();
        assert_eq!((width, height), (w, h));
        assert_eq!(pixels, rgba);

        if matches!(mode, Mode::Differential) {
            // Identity decoding preserves low bytes and the original index plane.
            let mut reader = png::Decoder::new(Cursor::new(encoded)).read_info().unwrap();
            let info = reader.info();
            assert_eq!(
                info.palette.as_deref(),
                indexed.then_some(palette.as_slice())
            );
            assert_eq!(info.trns.as_deref(), trns);
            let mut pixels = vec![0; raw.len()];
            let frame = reader.next_frame(&mut pixels).unwrap();
            let expected = match color {
                ColorType::Gray => png::ColorType::Grayscale,
                ColorType::GrayAlpha => png::ColorType::GrayscaleAlpha,
                ColorType::Rgb => png::ColorType::Rgb,
                ColorType::Rgba => png::ColorType::Rgba,
                ColorType::Indexed => png::ColorType::Indexed,
                _ => unreachable!(),
            };
            assert_eq!(
                (frame.width, frame.height, frame.color_type),
                (w, h, expected)
            );
            assert_eq!(frame.bit_depth as u8, depth.bits());
            assert_eq!(&pixels[..frame.buffer_size()], raw);
            reader.finish().unwrap();
        }
    }
}

fn filter_rows(raw: &[u8], row: usize, bpp: usize, first: u8) -> Vec<u8> {
    let mut filtered = Vec::new();
    for (y, line) in raw.chunks_exact(row).enumerate() {
        let kind = (first + y as u8) % 5;
        filtered.push(kind);
        for (x, &v) in line.iter().enumerate() {
            let a = if x >= bpp { line[x - bpp] } else { 0 };
            let b = if y > 0 { raw[(y - 1) * row + x] } else { 0 };
            let c = if y > 0 && x >= bpp {
                raw[(y - 1) * row + x - bpp]
            } else {
                0
            };
            let predictor = match kind {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a & b) + ((a ^ b) >> 1),
                4 => {
                    let p = i16::from(a) + i16::from(b) - i16::from(c);
                    [a, b, c]
                        .into_iter()
                        .min_by_key(|&n| (p - i16::from(n)).abs())
                        .unwrap()
                }
                _ => unreachable!(),
            };
            filtered.push(v.wrapping_sub(predictor));
        }
    }
    filtered
}
