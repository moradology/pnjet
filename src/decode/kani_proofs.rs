//! Whole-pixel scanlines and the arithmetic of a single SIMD lane.
use super::{paeth_predictor, paeth_step_sse2, unfilter_avg4_sse2, unfilter_scanline};

// RFC 2083 section 6.6, independently computing distances from p.
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let pa = (p - i16::from(a)).abs();
    let pb = (p - i16::from(b)).abs();
    let pc = (p - i16::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[kani::proof]
#[kani::unwind(18)]
fn paeth_distances_and_ties() {
    use crate::simd_intrinsics::_mm_set1_epi16;
    let (a, b, c): (u8, u8, u8) = kani::any();
    let da = i16::from(b) - i16::from(c);
    let db = i16::from(a) - i16::from(c);
    let dc = da + db;
    for d in [da, db, dc] {
        assert!((-510..=510).contains(&d));
        assert!(d != i16::MIN);
        assert!(d.max(-d) == d.abs());
    }

    let expected = paeth(a, b, c);
    assert!(paeth_predictor(a, b, c) == expected);
    let lane = |x: u8| _mm_set1_epi16(i16::from(x));
    assert!(paeth_step_sse2(lane(a), lane(b), lane(c)) == lane(expected));
}

#[kani::proof]
#[kani::unwind(18)]
fn avg_lane_wraps() {
    let (a, b, cur): (u8, u8, u8) = kani::any();
    let sum = u16::from(a) + u16::from(b);
    let avg = sum >> 1;
    assert!(avg == sum / 2 && avg <= 255);
    let expected = cur.wrapping_add(avg as u8);
    assert!((u16::from(cur) + avg) & 0xff == u16::from(expected));

    // Zero above the first pixel makes its reconstructed left byte arbitrary.
    let mut row = [a, 0, 0, 0, cur, 0, 0, 0];
    unfilter_avg4_sse2(&mut row, &[0, 0, 0, 0, b, 0, 0, 0]);
    assert!(row[4] == expected);
}

fn check_row<const BPP: usize, const N: usize>(filters: std::ops::RangeInclusive<u8>) {
    // Each output depends only on the same byte lane in neighboring pixels.
    // Keep the real row layout, but give CBMC just one symbolic history.
    let lane: usize = kani::any();
    kani::assume(lane < BPP);
    let mut input = [0u8; N];
    let mut above = [0u8; N];
    for pixel in 0..N / BPP {
        input[pixel * BPP + lane] = kani::any();
        above[pixel * BPP + lane] = kani::any();
    }

    for filter in filters {
        // Concrete slice lengths keep the first-row branch out of the SAT query.
        check_filter::<BPP, N>(filter, input, &[]);
        check_filter::<BPP, N>(filter, input, &above);
    }
}

fn check_filter<const BPP: usize, const N: usize>(filter: u8, input: [u8; N], prev: &[u8]) {
    let mut row = input;
    assert!(unfilter_scanline(filter, &mut row, prev, BPP).is_ok());
    // Check every byte, including the zero lanes, to catch cross-lane writes.
    let mut expected = input;
    for i in 0..N {
        let a = if i < BPP { 0 } else { expected[i - BPP] };
        let b = if prev.is_empty() { 0 } else { prev[i] };
        let c = if prev.is_empty() || i < BPP {
            0
        } else {
            prev[i - BPP]
        };
        let predictor = match filter {
            1 => a,
            2 => b,
            3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
            // paeth_distances_and_ties proves this against the RFC for all triples.
            _ => paeth_predictor(a, b, c),
        };
        expected[i] = input[i].wrapping_add(predictor);
        assert!(row[i] == expected[i]);
    }
}

// Three pixels exercise two successive left dependencies. Split by BPP
// so each solver sees only one pixel width.
#[kani::proof]
#[kani::unwind(18)]
fn scanline_bpp1() {
    check_row::<1, 3>(1..=4);
}

#[kani::proof]
#[kani::unwind(18)]
fn scanline_linear_bpp2() {
    check_row::<2, 6>(1..=3);
}

#[kani::proof]
#[kani::unwind(18)]
fn scanline_linear_bpp3() {
    check_row::<3, 9>(1..=3);
}

#[kani::proof]
#[kani::unwind(18)]
fn scanline_linear_bpp4() {
    check_row::<4, 12>(1..=3);
}

// Bound Paeth to one left dependency per channel to keep CBMC tractable.
#[kani::proof]
#[kani::unwind(18)]
fn scanline_paeth_bpp2() {
    check_row::<2, 4>(4..=4);
}

#[kani::proof]
#[kani::unwind(18)]
fn scanline_paeth_bpp3() {
    check_row::<3, 6>(4..=4);
}

#[kani::proof]
#[kani::unwind(18)]
fn scanline_paeth_bpp4() {
    check_row::<4, 8>(4..=4);
}
