//! Exchange PNGs and filtered scanlines with the libpng driver.
use std::{fs, path::PathBuf};
fn main() {
    let root = PathBuf::from(std::env::args_os().nth(1).unwrap());
    for line in fs::read_to_string(root.join("cases")).unwrap().lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let path = |ext: &str| root.join(format!("{}.{ext}", fields[0]));
        let (w, h, ct, bits) = (
            fields[1].parse().unwrap(),
            fields[2].parse().unwrap(),
            fields[3].parse().unwrap(),
            fields[4].parse().unwrap(),
        );
        let decoded = pnjet::decode_png_image(&fs::read(path("png")).unwrap()).unwrap();
        assert_eq!((decoded.width, decoded.height), (w, h));
        assert_eq!(decoded.pixels, fs::read(path("raw")).unwrap(), "{}", line);
        if fields.get(5) == Some(&"adam7") {
            continue;
        }
        let filtered = fs::read(path("filtered")).unwrap();
        let stream = if ct == 3 {
            if bits != 8 {
                continue;
            }
            pnjet::encode_indexed_png(
                w,
                h,
                &fs::read(path("plte")).unwrap(),
                Some(&fs::read(path("trns")).unwrap()),
                &filtered,
            )
        } else {
            pnjet::encode_filtered_png_depth(w, h, ct, bits, &filtered)
        };
        fs::write(path("out"), stream).unwrap();
        if bits == 8 && ct != 3 {
            type Filter = fn(&[u8], &mut [u8]);
            let (channels, filter): (usize, Filter) = match ct {
                0 => (1, pnjet::filter_sub_u8_row),
                4 => (2, pnjet::filter_sub_ga_row),
                2 => (3, pnjet::filter_sub_rgb_row),
                6 => (4, pnjet::filter_sub_rgba_row),
                _ => unreachable!(),
            };
            let src = fs::read(path("samples")).unwrap();
            let stride = w as usize * channels;
            let mut sub = vec![0; (stride + 1) * h as usize];
            for (input, out) in src
                .chunks_exact(stride)
                .zip(sub.chunks_exact_mut(stride + 1))
            {
                filter(input, out);
            }
            fs::write(path("sub"), pnjet::encode_filtered_png(w, h, ct, &sub)).unwrap();
        }
    }
}
