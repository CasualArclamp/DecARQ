//! The DSSS levels (DESIGN.md section 4): BPSK or QPSK symbols, each spread over
//! `sf` chips, with a pilot that is sent all the time on a second code.
//!
//! The pilot lets the rake receiver follow each path through the burst. It takes
//! [`PILOT`] of the power. For BPSK the pilot is in quadrature to the data.

use crate::codes::scramble;
use crate::probe::{Preamble, Sounding};
use crate::pulse;
use decarq_core::{C32, FS};
use std::f64::consts::TAU;

/// Part of the transmit power that the pilot takes (draft).
pub const PILOT: f32 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dsss {
    pub pre: Preamble,
    /// Chips for each symbol. Even, 2 or more.
    pub sf: usize,
    pub qpsk: bool,
    /// Number of the scrambling sequence.
    pub code: u32,
}

/// Sign of the pilot code at chip `k` of a symbol. The data code is all +1; the two
/// are orthogonal over an even number of chips.
fn pilot_sign(k: usize) -> f32 {
    if k.is_multiple_of(2) { 1.0 } else { -1.0 }
}

impl Dsss {
    pub fn bits_per_symbol(&self) -> usize {
        if self.qpsk { 2 } else { 1 }
    }

    /// Phase of the pilot against the data axis.
    fn pilot_phasor(&self) -> C32 {
        if self.qpsk { C32::ONE } else { C32::I }
    }

    /// Coded bits each second on the air, the preamble not counted.
    pub fn coded_rate(&self) -> f64 {
        self.pre.profile.chip_rate() * self.bits_per_symbol() as f64 / self.sf as f64
    }

    /// A whole burst: preamble, then the data. `bits` holds one bit in each byte.
    pub fn modulate(&self, bits: &[u8]) -> Vec<C32> {
        let bps = self.bits_per_symbol();
        assert_eq!(bits.len() % bps, 0);
        let nsym = bits.len() / bps;
        let scr = scramble(self.code, nsym * self.sf);
        let (da, pa) = ((1.0 - PILOT).sqrt(), PILOT.sqrt());
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let pil = self.pilot_phasor() * pa;
        let mut chips = self.pre.chips();
        for m in 0..nsym {
            let sign = |b: u8| if b == 0 { 1.0 } else { -1.0 };
            let d = if self.qpsk {
                C32::new(sign(bits[2 * m]) * s, sign(bits[2 * m + 1]) * s)
            } else {
                C32::new(sign(bits[m]), 0.0)
            };
            for k in 0..self.sf {
                chips.push(scr[m * self.sf + k] * (d * da + pil * pilot_sign(k)));
            }
        }
        pulse::shape(self.pre.profile, &chips)
    }

    /// Samples of a burst of `nbits` coded bits.
    pub fn burst_len(&self, nbits: usize) -> usize {
        let sps = self.pre.profile.sps();
        (self.pre.chip_count() + nbits / self.bits_per_symbol() * self.sf) * sps + 2 * pulse::SPAN * sps
    }

    /// Half width of the pilot filter, symbols, for a channel as the sounding found it.
    ///
    /// Draft rule: the filter is as long as a tenth of the fading period, between
    /// 20 ms and 500 ms.
    pub fn pilot_window(&self, s: &Sounding) -> usize {
        let secs = (0.1 / f64::from(s.doppler_hz.max(0.05))).clamp(0.02, 0.5);
        let syms = secs * self.pre.profile.chip_rate() / self.sf as f64;
        ((syms / 2.0).round() as usize).max(1)
    }

    /// Soft bits (a positive value is bit 0) from the matched-filter output.
    /// `win` is the half width of the pilot filter in symbols.
    pub fn demodulate(&self, mf: &[C32], s: &Sounding, nbits: usize, win: usize) -> Option<Vec<f32>> {
        self.demodulate_points(mf, s, nbits, win, 0).map(|x| x.0)
    }

    /// As [`Dsss::demodulate`], and up to `max` despread symbols after the
    /// path combiner, for a display: complex, with the signal at unit power.
    pub fn demodulate_points(&self, mf: &[C32], s: &Sounding, nbits: usize, win: usize, max: usize) -> Option<(Vec<f32>, Vec<C32>)> {
        let sps = self.pre.profile.sps();
        let sf = self.sf;
        let nsym = nbits / self.bits_per_symbol();
        let scr = scramble(self.code, nsym * sf);
        let fingers = s.fingers(sps, 8);
        let first = s.origin as isize + (self.pre.chip_count() * sps) as isize;
        let step = -TAU * f64::from(s.offset_hz) / FS;
        let (da, pa) = ((1.0 - PILOT).sqrt(), PILOT.sqrt());
        let unpilot = (self.pilot_phasor() * pa * sf as f32).inv();

        let mut combined = vec![C32::ZERO; nsym];
        let mut noise = 0f64;
        let mut noise_n = 0usize;
        for &d in &fingers {
            let base = first + d;
            if base < 0 || base as usize + (nsym * sf - 1) * sps >= mf.len() {
                return None;
            }
            let base = base as usize;
            // Data and pilot sums of each symbol on this finger.
            let mut data = vec![C32::ZERO; nsym];
            let mut gain = vec![C32::ZERO; nsym];
            for m in 0..nsym {
                let (mut a, mut b) = (C32::ZERO, C32::ZERO);
                for k in 0..sf {
                    let j = m * sf + k;
                    let idx = base + j * sps;
                    let ph = step * (idx as f64 - s.origin as f64);
                    let z = mf[idx] * C32::new(ph.cos() as f32, ph.sin() as f32) * scr[j].conj();
                    a += z;
                    b += z * pilot_sign(k);
                }
                data[m] = a;
                // The path gain of this symbol, as the pilot alone shows it.
                gain[m] = b * unpilot;
            }
            // Smooth the pilot (running mean) and combine.
            let mut acc = C32::ZERO;
            let (mut lo, mut hi) = (0usize, 0usize); // window [lo, hi)
            for m in 0..nsym {
                let want_hi = (m + win + 1).min(nsym);
                let want_lo = m.saturating_sub(win);
                while hi < want_hi {
                    acc += gain[hi];
                    hi += 1;
                }
                while lo < want_lo {
                    acc -= gain[lo];
                    lo += 1;
                }
                let count = (hi - lo) as f32;
                let h = acc / count;
                if count > 1.5 {
                    // Scatter of the raw pilot about its mean: the noise of one
                    // pilot sum, less the part the mean took.
                    noise += f64::from((gain[m] - h).norm_sqr() * count / (count - 1.0));
                    noise_n += 1;
                }
                combined[m] += (h * (da * sf as f32)).conj() * data[m];
            }
        }
        // `gain` holds noise of variance sigma^2 / (PILOT * sf^2), with sigma^2 the
        // noise of a data sum.
        let sigma2 = (noise / noise_n.max(1) as f64) as f32 * PILOT * (sf * sf) as f32;
        let k = if self.qpsk { 2.0 * std::f32::consts::SQRT_2 } else { 4.0 } / sigma2.max(1e-30);
        // The mean of |re| (BPSK) or of |re| and |im| (QPSK) is the amplitude
        // of the signal on one axis.
        let axis = combined.iter().map(|c| if self.qpsk { 0.5 * (c.re.abs() + c.im.abs()) } else { c.re.abs() }).sum::<f32>() / nsym.max(1) as f32;
        let unit = if self.qpsk { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 } / axis.max(1e-30);
        let stride = nsym.div_ceil(max.max(1)).max(1);
        let points = if max == 0 { Vec::new() } else { combined.iter().step_by(stride).map(|c| c * unit).collect() };
        let llr = if self.qpsk {
            combined.iter().flat_map(|c| [c.re * k, c.im * k]).collect()
        } else {
            combined.iter().map(|c| c.re * k).collect()
        };
        Some((llr, points))
    }
}

/// A burst with the pilot only, at full power: the preamble, then `chips` chips
/// of scrambling sequence `code`. The sequence number is the message (the ACK
/// of the link uses this). See [`detect`].
pub fn tone(pre: &Preamble, code: u32, chips: usize) -> Vec<C32> {
    let mut out = pre.chips();
    out.extend(scramble(code, chips).iter().enumerate().map(|(j, c)| c * pilot_sign(j)));
    pulse::shape(pre.profile, &out)
}

/// Chips that are added in phase: 128 ms in the 2400 profile, 160 ms in the 500
/// profile. The channel must hold still this long.
fn block(profile: decarq_core::Profile) -> usize {
    if profile == decarq_core::Profile::P500 { 64 } else { 256 }
}

/// The block for a channel that changes fast (8 ms): for the flutter levels.
/// It costs sensitivity, because more block powers add their noise.
pub const BLOCK_FAST: usize = 16;

/// The pilot energy that each of `codes` gives in the first `chips` data chips,
/// largest first, and the number of terms in each sum (blocks times fingers).
/// The terms add as powers, so the result needs no channel estimate and no
/// phase tracking.
pub fn scores(pre: &Preamble, mf: &[C32], s: &Sounding, codes: &[u32], chips: usize) -> Option<(Vec<(f32, u32)>, usize)> {
    scores_block(pre, mf, s, codes, chips, block(pre.profile))
}

/// The pilot of an ACK or a turn burst with sequence `code`, despread in
/// blocks of `block` chips, for a display. Each finger's blocks are combined
/// with the mean of its blocks nearby (the pilot is its own channel
/// estimate). The pilot is at +1 on a clean channel.
pub fn pilot_points(pre: &Preamble, mf: &[C32], s: &Sounding, code: u32, chips: usize, block: usize) -> Option<Vec<C32>> {
    let sps = pre.profile.sps();
    let first = s.origin as isize + (pre.chip_count() * sps) as isize;
    let step = -TAU * f64::from(s.offset_hz) / FS;
    let scr = scramble(code, chips);
    let blocks = chips / block.max(1);
    let mut out = vec![C32::ZERO; blocks];
    for &d in &s.fingers(sps, 8) {
        let base = first + d;
        if base < 0 || base as usize + (chips - 1) * sps >= mf.len() {
            return None;
        }
        let base = base as usize;
        let sums: Vec<C32> = (0..blocks)
            .map(|b| {
                (b * block..(b + 1) * block)
                    .map(|j| {
                        let idx = base + j * sps;
                        let ph = step * (idx as f64 - s.origin as f64);
                        mf[idx] * C32::new(ph.cos() as f32, ph.sin() as f32) * pilot_sign(j) * scr[j].conj()
                    })
                    .sum()
            })
            .collect();
        // Channel of each block: the mean of the 2 blocks each side, without
        // the block itself, so its own noise does not pull it to +1.
        for (b, v) in sums.iter().enumerate() {
            let near: Vec<C32> = (b.saturating_sub(2)..(b + 3).min(blocks)).filter(|&k| k != b).map(|k| sums[k]).collect();
            let h = near.iter().sum::<C32>() / near.len().max(1) as f32;
            out[b] += v * h.conj();
        }
    }
    let axis = out.iter().map(|v| v.re.abs()).sum::<f32>() / blocks.max(1) as f32;
    Some(out.into_iter().map(|v| v / axis.max(1e-30)).collect())
}

/// As [`scores`], with `block` chips added in phase.
pub fn scores_block(pre: &Preamble, mf: &[C32], s: &Sounding, codes: &[u32], chips: usize, block: usize) -> Option<(Vec<(f32, u32)>, usize)> {
    let sps = pre.profile.sps();
    let fingers = s.fingers(sps, 8);
    let first = s.origin as isize + (pre.chip_count() * sps) as isize;
    let step = -TAU * f64::from(s.offset_hz) / FS;
    // The received chips of each finger, offset removed and pilot sign taken off.
    let mut rx: Vec<Vec<C32>> = Vec::new();
    for &d in &fingers {
        let base = first + d;
        if base < 0 || base as usize + (chips - 1) * sps >= mf.len() {
            return None;
        }
        let base = base as usize;
        rx.push(
            (0..chips)
                .map(|j| {
                    let idx = base + j * sps;
                    let ph = step * (idx as f64 - s.origin as f64);
                    mf[idx] * C32::new(ph.cos() as f32, ph.sin() as f32) * pilot_sign(j)
                })
                .collect(),
        );
    }
    let mut scores: Vec<(f32, u32)> = codes
        .iter()
        .map(|&code| {
            let scr = scramble(code, chips);
            let score: f32 = rx
                .iter()
                .map(|z| {
                    z.chunks(block)
                        .zip(scr.chunks(block))
                        .map(|(a, b)| a.iter().zip(b).map(|(x, c)| x * c.conj()).sum::<C32>().norm_sqr())
                        .sum::<f32>()
                })
                .sum();
            (score, code)
        })
        .collect();
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    Some((scores, rx.len() * chips.div_ceil(block)))
}

/// Which scrambling sequence a burst has: the pilot comes out of the noise with
/// the right sequence only. So the sequence number is a header that costs no air
/// time. The pilot does not depend on the spread factor or on BPSK / QPSK, so
/// the receiver can do this before it knows them.
///
/// Gives the best of `codes` and how many times stronger its pilot is than that
/// of the second best.
pub fn identify(pre: &Preamble, mf: &[C32], s: &Sounding, codes: &[u32], chips: usize) -> Option<(u32, f32)> {
    let (scores, _) = scores(pre, mf, s, codes, chips)?;
    let second = scores.get(1).map_or(0.0, |x| x.0).max(1e-30);
    Some((scores[0].1, scores[0].0 / second))
}

/// As [`identify`], for a message where a wrong answer is not permitted. The
/// other sequences give the noise level. The best one counts only if noise
/// alone gives its energy with a probability below `p_false` (derived: with
/// noise only, a sum of n block powers has a gamma distribution of order n).
pub fn detect(pre: &Preamble, mf: &[C32], s: &Sounding, codes: &[u32], chips: usize, p_false: f64) -> Option<u32> {
    detect_block(pre, mf, s, codes, chips, p_false, block(pre.profile))
}

/// As [`detect`], with `block` chips added in phase.
pub fn detect_block(pre: &Preamble, mf: &[C32], s: &Sounding, codes: &[u32], chips: usize, p_false: f64, block: usize) -> Option<u32> {
    let (scores, terms) = scores_block(pre, mf, s, codes, chips, block)?;
    let noise = scores[1..].iter().map(|x| f64::from(x.0)).sum::<f64>() / (scores.len() - 1) as f64 / terms as f64;
    let x = f64::from(scores[0].0) / noise.max(1e-30);
    // P(gamma of order n > x) = exp(-x) * sum of x^i / i! for i < n.
    let mut term = (-x).exp();
    let mut tail = term;
    for i in 1..terms {
        term *= x / i as f64;
        tail += term;
    }
    (tail < p_false).then_some(scores[0].1)
}
