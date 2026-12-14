use std::{fs, hint::black_box, time::Instant};
fn main() {
    for name in ["ok", "short", "checksum", "extra", "overflow", "invalid"] {
        let data = fs::read(format!("../{name}")).unwrap();
        println!(
            "probe {name} {:?}",
            pnjet::inflate_zlib(&data, 1024).map(|v| (v.len(), v.capacity()))
        );
    }
    for name in fs::read_to_string("../cases").unwrap().lines() {
        let input = fs::read(format!("../{name}.png")).unwrap();
        let expected = fs::read(format!("../{name}.raw")).unwrap();
        assert_eq!(pnjet::decode_png_image(&input).unwrap().pixels(), expected);
        let count = 1 + 1048576 / expected.len();
        let mut samples = [0; 7];
        for time in &mut samples {
            let start = Instant::now();
            for _ in 0..count {
                black_box(pnjet::decode_png_image(black_box(&input)).unwrap());
            }
            *time = start.elapsed().as_nanos() / count as u128;
        }
        samples.sort();
        println!("ns {name} {}", samples[3]);
    }
}
