//! Kani cannot execute the x86 foreign intrinsics. Keep the production calls direct.
#[cfg(not(kani))]
pub(crate) use core::arch::x86_64::*;

#[cfg(kani)]
pub(crate) use model::*;

#[cfg(kani)]
mod model {
    #[allow(non_camel_case_types)]
    pub(crate) type __m128i = [u8; 16];

    fn word(a: __m128i, i: usize) -> i16 {
        i16::from_le_bytes([a[2 * i], a[2 * i + 1]])
    }

    fn words(f: impl Fn(usize) -> i16) -> __m128i {
        let mut out = [0; 16];
        for i in 0..8 {
            [out[2 * i], out[2 * i + 1]] = f(i).to_le_bytes();
        }
        out
    }

    pub(crate) unsafe fn _mm_setzero_si128() -> __m128i {
        [0; 16]
    }

    pub(crate) fn _mm_set1_epi16(x: i16) -> __m128i {
        words(|_| x)
    }

    pub(crate) fn _mm_cvtsi32_si128(x: i32) -> __m128i {
        let mut out = [0; 16];
        out[..4].copy_from_slice(&x.to_le_bytes());
        out
    }

    pub(crate) fn _mm_cvtsi128_si32(a: __m128i) -> i32 {
        i32::from_le_bytes([a[0], a[1], a[2], a[3]])
    }

    pub(crate) fn _mm_unpacklo_epi8(a: __m128i, b: __m128i) -> __m128i {
        words(|i| i16::from_le_bytes([a[i], b[i]]))
    }

    pub(crate) fn _mm_packus_epi16(a: __m128i, b: __m128i) -> __m128i {
        let mut out = [0; 16];
        for i in 0..8 {
            out[i] = word(a, i).clamp(0, 255) as u8;
            out[i + 8] = word(b, i).clamp(0, 255) as u8;
        }
        out
    }

    pub(crate) fn _mm_add_epi16(a: __m128i, b: __m128i) -> __m128i {
        words(|i| word(a, i).wrapping_add(word(b, i)))
    }

    pub(crate) fn _mm_sub_epi16(a: __m128i, b: __m128i) -> __m128i {
        words(|i| word(a, i).wrapping_sub(word(b, i)))
    }

    pub(crate) fn _mm_srli_epi16<const N: i32>(a: __m128i) -> __m128i {
        const {
            assert!(N >= 0 && N <= 255);
        };
        words(|i| (word(a, i) as u16).checked_shr(N as u32).unwrap_or(0) as i16)
    }

    pub(crate) fn _mm_max_epi16(a: __m128i, b: __m128i) -> __m128i {
        words(|i| word(a, i).max(word(b, i)))
    }

    pub(crate) fn _mm_min_epi16(a: __m128i, b: __m128i) -> __m128i {
        words(|i| word(a, i).min(word(b, i)))
    }

    pub(crate) fn _mm_cmpeq_epi16(a: __m128i, b: __m128i) -> __m128i {
        words(|i| if word(a, i) == word(b, i) { -1 } else { 0 })
    }

    pub(crate) fn _mm_add_epi8(a: __m128i, b: __m128i) -> __m128i {
        core::array::from_fn(|i| a[i].wrapping_add(b[i]))
    }

    pub(crate) fn _mm_sub_epi8(a: __m128i, b: __m128i) -> __m128i {
        core::array::from_fn(|i| a[i].wrapping_sub(b[i]))
    }

    pub(crate) fn _mm_and_si128(a: __m128i, b: __m128i) -> __m128i {
        core::array::from_fn(|i| a[i] & b[i])
    }

    pub(crate) fn _mm_andnot_si128(a: __m128i, b: __m128i) -> __m128i {
        core::array::from_fn(|i| !a[i] & b[i])
    }

    pub(crate) fn _mm_or_si128(a: __m128i, b: __m128i) -> __m128i {
        core::array::from_fn(|i| a[i] | b[i])
    }

    pub(crate) unsafe fn _mm_loadu_si128(p: *const __m128i) -> __m128i {
        // SAFETY: The caller must supply 16 readable bytes, with any alignment.
        unsafe { core::ptr::read_unaligned::<[u8; 16]>(p) }
    }

    pub(crate) unsafe fn _mm_storeu_si128(p: *mut __m128i, a: __m128i) {
        // SAFETY: The caller must supply 16 writable bytes, with any alignment.
        unsafe { core::ptr::write_unaligned::<[u8; 16]>(p, a) }
    }

    pub(crate) fn _mm_alignr_epi8<const N: i32>(a: __m128i, b: __m128i) -> __m128i {
        const {
            assert!(N >= 0 && N <= 255);
        };
        core::array::from_fn(|i| match i + N as usize {
            j @ 0..16 => b[j],
            j @ 16..32 => a[j - 16],
            _ => 0,
        })
    }
}
