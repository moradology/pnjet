//! Exchange PNGs and filtered scanlines with the libpng driver.
use pnjet::{BitDepth, ColorType, Encoder};
use std::{fs, path::PathBuf};
fn main() {
    let root = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let mut encoder = Encoder::new();
    for line in fs::read_to_string(root.join("cases")).unwrap().lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let path = |ext: &str| root.join(format!("{}.{ext}", fields[0]));
        let (w, h, ct, bits): (u32, u32, u8, u8) = (
            fields[1].parse().unwrap(),
            fields[2].parse().unwrap(),
            fields[3].parse().unwrap(),
            fields[4].parse().unwrap(),
        );
        let decoded = pnjet::decode(&fs::read(path("png")).unwrap()).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (w, h));
        assert_eq!(decoded.pixels(), fs::read(path("raw")).unwrap(), "{}", line);
        if fields.get(5) == Some(&"decode-only") {
            continue;
        }
        let color = match ct {
            0 => ColorType::Gray,
            2 => ColorType::Rgb,
            3 => ColorType::Indexed,
            4 => ColorType::GrayAlpha,
            6 => ColorType::Rgba,
            _ => unreachable!(),
        };
        let depth = match bits {
            1 => BitDepth::One,
            2 => BitDepth::Two,
            4 => BitDepth::Four,
            8 => BitDepth::Eight,
            16 => BitDepth::Sixteen,
            _ => unreachable!(),
        };
        let filtered = fs::read(path("filtered")).unwrap();
        let stream = if color == ColorType::Indexed {
            if depth != BitDepth::Eight {
                continue;
            }
            let palette = fs::read(path("plte")).unwrap();
            let alpha = fs::read(path("trns")).unwrap();
            let sub = encoder
                .encode_indexed(
                    &fs::read(path("samples")).unwrap(),
                    w,
                    h,
                    &palette,
                    Some(&alpha),
                )
                .unwrap();
            fs::write(path("sub"), sub).unwrap();
            encoder
                .encode_indexed_filtered(&filtered, w, h, &palette, Some(&alpha))
                .unwrap()
        } else {
            encoder
                .encode_filtered(&filtered, w, h, color, depth)
                .unwrap()
        };
        fs::write(path("out"), &stream).unwrap();
        if depth == BitDepth::Eight && color != ColorType::Indexed {
            let samples = fs::read(path("samples")).unwrap();
            let sub = encoder.encode(&samples, w, h, color, depth).unwrap();
            fs::write(path("sub"), sub).unwrap();
        }
    }
}
