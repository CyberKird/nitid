//! Repeat detection for the capture loop (RepeatCheck.cs). A game below the capture rate arrives as repeats with capture
//! noise (+-2 on a third of the bytes on the HD60 S, real changes reach 200). Every 5th byte is compared with the last
//! frame that was new, within 6. Only those sampled bytes are kept (a fifth of the frame, not a 4 MB copy). SSSE3 gathers
//! 16 samples from each 80 bytes with shuffles; scalar for the tail.

use std::arch::x86_64::*;

const STRIDE: usize = 5;
const TOLERANCE: u8 = 6;
const BLOCK: usize = 16 * STRIDE;

/// Mask j picks the samples that fall in the j-th 16-byte chunk of a block into their sample slot (0x80 = zero)
static MASKS: [[u8; 16]; STRIDE] = {
    let mut m = [[0x80u8; 16]; STRIDE];
    let mut s = 0;
    while s < 16 {
        let j = 5 * s / 16;
        m[j][s] = (5 * s - 16 * j) as u8;
        s += 1;
    }
    m
};

#[derive(Default)]
pub struct RepeatCheck {
    prev: Vec<u8>,
    len: usize,
}

#[target_feature(enable = "ssse3")]
unsafe fn gather(b: *const u8) -> __m128i {
    unsafe {
        let mut g = _mm_setzero_si128();
        for (j, mask) in MASKS.iter().enumerate() {
            let v = _mm_loadu_si128(b.add(16 * j).cast());
            g = _mm_or_si128(g, _mm_shuffle_epi8(v, _mm_loadu_si128(mask.as_ptr().cast())));
        }
        g
    }
}

/// Samples compared up to the end of the last whole block; None = a change was found
#[target_feature(enable = "ssse3")]
unsafe fn same_blocks(cur: &[u8], prev: &[u8]) -> Option<usize> {
    let tol = _mm_set1_epi8(TOLERANCE as i8);
    for i in 0..cur.len() / BLOCK {
        unsafe {
            let g = gather(cur.as_ptr().add(i * BLOCK));
            let q = _mm_loadu_si128(prev.as_ptr().add(i * 16).cast());
            let d = _mm_or_si128(_mm_subs_epu8(g, q), _mm_subs_epu8(q, g)); // |g - q| per byte
            let over = _mm_subs_epu8(d, tol);
            if _mm_movemask_epi8(_mm_cmpeq_epi8(over, _mm_setzero_si128())) != 0xFFFF {
                return None;
            }
        }
    }
    Some(cur.len() / BLOCK * 16)
}

#[target_feature(enable = "ssse3")]
unsafe fn keep_blocks(cur: &[u8], prev: &mut [u8]) -> usize {
    for i in 0..cur.len() / BLOCK {
        unsafe { _mm_storeu_si128(prev.as_mut_ptr().add(i * 16).cast(), gather(cur.as_ptr().add(i * BLOCK))) };
    }
    cur.len() / BLOCK * 16
}

impl RepeatCheck {
    pub fn is_new(&mut self, cur: &[u8]) -> bool {
        let simd = is_x86_feature_detected!("ssse3");
        if self.len != cur.len() || self.prev.is_empty() {
            self.prev = vec![0; cur.len().div_ceil(STRIDE)];
            self.len = cur.len();
        } else {
            let from = if simd { unsafe { same_blocks(cur, &self.prev) } } else { Some(0) };
            if let Some(i) = from
                && cur[i * STRIDE..].iter().step_by(STRIDE).zip(&self.prev[i..]).all(|(c, p)| c.abs_diff(*p) <= TOLERANCE)
            {
                return false;
            }
        }
        let i = if simd { unsafe { keep_blocks(cur, &mut self.prev) } } else { 0 };
        for (p, c) in self.prev[i..].iter_mut().zip(cur[i * STRIDE..].iter().step_by(STRIDE)) {
            *p = *c;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::Random;

    #[test]
    fn same_decisions_as_the_plain_rule() {
        let mut rnd = Random::new(7);
        let base: Vec<u8> = (0..10_003).map(|_| rnd.next(0, 256) as u8).collect();
        let mut rc = RepeatCheck::default();
        for k in 0..4000 {
            let mut f = base.clone();
            let at = if k < 3990 { rnd.next(0, f.len() as i32) as usize } else { f.len() - 1 - (k - 3990) };
            f[at] = (f[at] as i32 + rnd.next(-9, 10)).clamp(0, 255) as u8;
            let want = at % 5 == 0 && f[at].abs_diff(base[at]) > 6;
            rc.is_new(&base);
            rc.is_new(&base);
            assert_eq!(rc.is_new(&f), want, "byte {at}");
            rc = RepeatCheck::default();
        }
    }
}
