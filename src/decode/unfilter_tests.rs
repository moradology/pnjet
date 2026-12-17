use super::*;

fn ref_unfilter(filter: u8, row: &mut [u8], prev: &[u8], bpp: usize) {
    match filter {
        0 => {}
        1 => {
            for i in bpp..row.len() {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        2 => {
            if !prev.is_empty() {
                for i in 0..row.len() {
                    row[i] = row[i].wrapping_add(prev[i]);
                }
            }
        }
        3 => {
            for i in 0..row.len() {
                let a = if i >= bpp { row[i - bpp] as u16 } else { 0 };
                let b = if !prev.is_empty() { prev[i] as u16 } else { 0 };
                row[i] = row[i].wrapping_add(((a + b) >> 1) as u8);
            }
        }
        4 => {
            for i in 0..row.len() {
                let a = if i >= bpp { row[i - bpp] } else { 0 };
                let b = if !prev.is_empty() { prev[i] } else { 0 };
                let c = if i >= bpp && !prev.is_empty() {
                    prev[i - bpp]
                } else {
                    0
                };
                row[i] = row[i].wrapping_add(paeth_predictor(a, b, c));
            }
        }
        _ => unreachable!(),
    }
}

#[test]
fn simd_and_specialized_unfilter_match_reference() {
    let mut x = 0xDEAD_BEEFu32;
    for bpp in 1..=8 {
        let len = 64 * bpp;
        let mut prev = vec![0u8; len];
        let mut base = vec![0u8; len];
        for i in 0..len {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            prev[i] = if i < 16 {
                [0, 1, 127, 128, 255][i % 5]
            } else {
                (x >> 24) as u8
            };
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            base[i] = if i < 16 {
                [0, 255, 128, 127, 1][i % 5]
            } else {
                (x >> 24) as u8
            };
        }
        for width in 0..=64 {
            let len = width * bpp;
            for filter in 0..=4u8 {
                for p in [&[][..], &prev[..len]] {
                    let mut got = base[..len].to_vec();
                    let mut want = base[..len].to_vec();
                    unfilter_scanline(filter, &mut got, p, bpp).unwrap();
                    ref_unfilter(filter, &mut want, p, bpp);
                    assert_eq!(
                        got,
                        want,
                        "mismatch for width={width} filter={filter} bpp={bpp} has_prev={}",
                        !p.is_empty()
                    );
                }
            }
        }
    }
}

#[test]
fn paeth_ties_prefer_left_then_above() {
    for bpp in [3, 4] {
        // (a,b,c) = (0,3,2) ties a/c, (0,3,1) ties b/c.
        for (c, winner) in [(2u8, 0u8), (1, 3)] {
            let mut prev = vec![3; 2 * bpp];
            prev[..bpp].fill(c);
            let mut row = vec![255; 2 * bpp];
            row[..bpp].fill(c.wrapping_neg());
            unfilter_scanline(4, &mut row, &prev, bpp).unwrap();
            assert_eq!(&row[bpp..], vec![winner.wrapping_sub(1); bpp]);
        }
    }
}

#[test]
fn paeth_predictor_matches_rfc2083_exhaustively() {
    for a in 0u8..=255 {
        for b in 0u8..=255 {
            for c in 0u8..=255 {
                let p = a as i32 + b as i32 - c as i32;
                let pa = (p - a as i32).abs();
                let pb = (p - b as i32).abs();
                let pc = (p - c as i32).abs();
                let expected = if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                };
                assert_eq!(paeth_predictor(a, b, c), expected, "a={a} b={b} c={c}");
            }
        }
    }
}

#[test]
fn avg_unfilter_matches_rfc2083_exhaustively() {
    // Exercise every byte pair across four-byte pixels with wrapping residuals.
    let mut prev = [0u8; 8];
    let mut row = [0u8; 8];
    for a in 0u8..=255 {
        for b in 0u8..=255 {
            let cur = a.wrapping_add(b).wrapping_add(129);
            prev[0..4].fill(0);
            prev[4..8].fill(b);
            row[0..4].fill(a);
            row[4..8].fill(cur);
            unfilter_scanline(3, &mut row, &prev, 4).unwrap();
            let expected = cur.wrapping_add(((a as u16 + b as u16) / 2) as u8);
            assert_eq!(row[4..8], [expected; 4], "a={a} b={b} cur={cur}");
        }
    }
}
