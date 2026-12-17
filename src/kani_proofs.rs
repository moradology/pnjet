//! Bounded equivalence checks on the x86_64 row kernels.
use crate::{decode, encode};

fn check_paeth<const BPP: usize, const LEN: usize>(
    a: [u8; BPP],
    b: [u8; BPP],
    c: [u8; BPP],
    residual: [u8; BPP],
) {
    // At the left edge the predictor is c. Choose the first residual so
    // the next pixel sees independent left, above and upper-left bytes.
    let mut row = [0; LEN];
    let mut prev = [0; LEN];
    for i in 0..BPP {
        row[i] = a[i].wrapping_sub(c[i]);
        prev[i] = c[i];
        row[BPP + i] = residual[i];
        prev[BPP + i] = b[i];
    }

    let mut first = row;
    decode::unfilter_paeth_sse2::<BPP>(&mut first[..BPP], &prev[..BPP]);
    decode::unfilter_paeth_sse2::<BPP>(&mut row, &prev);
    for i in 0..BPP {
        let edge = a[i]
            .wrapping_sub(c[i])
            .wrapping_add(decode::paeth_predictor(0, c[i], 0));
        assert!(first[i] == edge);
        assert!(row[i] == edge);
        assert!(
            row[BPP + i] == residual[i].wrapping_add(decode::paeth_predictor(a[i], b[i], c[i]))
        );
    }
}

#[kani::proof]
#[kani::unwind(18)]
fn kani_paeth_sse2_matches_scalar() {
    check_paeth::<4, 8>(kani::any(), kani::any(), kani::any(), kani::any());
}

#[kani::proof]
#[kani::unwind(18)]
fn kani_paeth_sse2_bpp3() {
    check_paeth::<3, 6>(kani::any(), kani::any(), kani::any(), kani::any());
}

#[kani::proof]
#[kani::unwind(18)]
fn kani_avg4_sse2_matches_scalar() {
    let mut row: [u8; 8] = kani::any();
    let prev: [u8; 8] = kani::any();
    let mut expected = row;
    decode::unfilter_avg_n::<4>(&mut expected, &prev);
    decode::unfilter_avg4_sse2(&mut row, &prev);
    assert!(row == expected);
}

#[kani::proof]
#[kani::unwind(18)]
fn kani_sub4_sse2_matches_scalar() {
    let mut row: [u8; 8] = kani::any();
    let mut expected = row;
    decode::unfilter_sub_n::<4>(&mut expected);
    decode::unfilter_sub4_sse2(&mut row);
    assert!(row == expected);
}

fn check_sub<const BPP: usize, const SHIFT: i32>(src: &[u8], mut out: [u8; 36]) {
    // The scalar encoder prepends the PNG filter byte.
    let mut expected = [0; 37];
    expected[1..].copy_from_slice(&out);
    encode::filter_sub_scalar_row(src, &mut expected, BPP);
    // SAFETY: Under cfg(kani) AVX2 is modeled, and both slices have equal length.
    unsafe { encode::filter_sub_avx2::<BPP, SHIFT>(src, &mut out[..src.len()]) };
    // Include the untouched suffix, even for empty rows.
    for i in 0..36 {
        assert!(out[i] == expected[i + 1]);
    }
}

#[kani::proof]
#[kani::unwind(38)]
fn kani_filter_sub_avx2_bounds_and_equiv() {
    let len: usize = kani::any();
    kani::assume(len <= 36 && len % 16 <= 4);
    let src: [u8; 36] = kani::any();
    let out: [u8; 36] = kani::any();
    let row = &src[..len];
    check_sub::<1, 15>(row, out);
    check_sub::<2, 14>(row, out);
    check_sub::<3, 13>(row, out);
    check_sub::<4, 12>(row, out);
}

#[kani::proof]
#[kani::unwind(38)]
fn kani_filter_sub_max_tail() {
    // One vector followed by the longest possible scalar remainder.
    let src: [u8; 31] = kani::any();
    let out: [u8; 36] = kani::any();
    check_sub::<1, 15>(&src, out);
    check_sub::<2, 14>(&src, out);
    check_sub::<3, 13>(&src, out);
    check_sub::<4, 12>(&src, out);
}
