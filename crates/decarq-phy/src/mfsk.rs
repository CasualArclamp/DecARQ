//! The MFSK levels for flutter paths (DESIGN.md section 4): one tone at a time,
//! received by tone power only. No phase is tracked, so a Doppler spread of tens
//! of Hz does no harm, as long as it is small against the tone interval.
//!
//! The tones fill 2400 Hz. A symbol is a guard time and then one tone period;
//! the tone is on through both, and the receiver uses the last tone period.
//! The envelope is constant: the crest factor is 0 dB.
//!
//! The fast levels for a strong flutter path send one tone in each of some
//! groups at the same time (Arclamp: "fast MFSK modes for high SNR flutter").
//! The tones of a group are not next to each other: tone k is in group
//! k mod groups, so each group has tones over all of the band. The tone
//! interval stays the same, so the Doppler spread does the same harm.

use decarq_core::{C32, FS};
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug)]
pub struct Mfsk {
    /// Number of tones, a power of two.
    pub tones: usize,
    /// Guard time, samples at 12 kHz.
    pub guard: usize,
    /// Tones on at the same time: one in each group. 1 for the plain levels.
    pub groups: usize,
    /// The tones fill 500 Hz, not 2400 Hz (the 500 profile).
    pub narrow: bool,
    /// Tone sets (Arclamp: "DSSS MFSK"). 1: each symbol selects from all
    /// tones. More: tone k is in set k mod sets, and symbol s selects from
    /// set s mod sets only, with an offset from a fixed code. The echo of
    /// the symbols before is then on tones that the symbol does not use, so
    /// the guard can be 0.
    ///
    /// No level of the link uses tone sets. Measured with `decarq mfsk`
    /// (DESIGN.md, "DSSS-MFSK"): a gain on one path, a loss of 1 to 2 dB on
    /// two paths, and 37 % less rate in the 500 profile.
    pub sets: usize,
}

impl Mfsk {
    pub const fn new(tones: usize, guard: usize) -> Mfsk {
        Mfsk { tones, guard, groups: 1, narrow: false, sets: 1 }
    }

    /// As [`Mfsk::new`], with the tones in 500 Hz.
    pub const fn narrow(tones: usize, guard: usize) -> Mfsk {
        Mfsk { tones, guard, groups: 1, narrow: true, sets: 1 }
    }

    /// Width that the tones fill, Hz.
    fn width_hz(&self) -> f64 {
        if self.narrow { 500.0 } else { 2400.0 }
    }

    /// Bits of each symbol.
    pub fn bits(&self) -> usize {
        self.groups * self.group_bits()
    }

    /// Bits that the tone of one group carries.
    fn group_bits(&self) -> usize {
        self.places().trailing_zeros() as usize
    }

    /// Tones from which one group selects in one symbol.
    fn places(&self) -> usize {
        self.tones / (self.groups * self.sets)
    }

    /// Tone number of place `j` in group `g`, in symbol `s`.
    fn tone_of(&self, s: usize, g: usize, j: usize) -> usize {
        if self.sets == 1 {
            return g + self.groups * j;
        }
        // The offset of the symbol and the group: a fixed code.
        let mut x = (s * self.groups + g) as u64 ^ 0xD55_F5C;
        x = (x ^ x >> 15).wrapping_mul(0x2C1B_3C6D);
        x = (x ^ x >> 12).wrapping_mul(0x297A_2D39);
        let j = (j + (x >> 20) as usize) % self.places();
        let set = s % self.sets;
        g + self.groups * (j * self.sets + set)
    }

    /// The power of each tone in each symbol.
    fn powers(&self, rx: &[C32], symbols: usize) -> Vec<Vec<f32>> {
        let period = self.period();
        let table: Vec<Vec<C32>> = (0..self.tones)
            .map(|k| {
                (0..period)
                    .map(|n| {
                        let a = -TAU * self.tone_hz(k) * n as f64 / FS;
                        C32::new(a.cos() as f32, a.sin() as f32)
                    })
                    .collect()
            })
            .collect();
        (0..symbols)
            .map(|s| {
                let start = s * self.symbol_len() + self.guard;
                table.iter().map(|t| (0..period).map(|n| rx.get(start + n).copied().unwrap_or(C32::ZERO) * t[n]).sum::<C32>().norm_sqr()).collect()
            })
            .collect()
    }

    /// For bit `i` of a symbol: its group, and the strongest tone power of
    /// the group with that bit at 0 and at 1. The label of place j in a group
    /// is the Gray code of j.
    fn bit_powers(&self, s: usize, p: &[f32], i: usize) -> [f32; 2] {
        let gb = self.group_bits();
        let (g, i) = (i / gb, i % gb);
        let mut best = [0f32; 2];
        for j in 0..self.places() {
            let bit = (j ^ (j >> 1)) >> (gb - 1 - i) & 1;
            best[bit] = best[bit].max(p[self.tone_of(s, g, j)]);
        }
        best
    }

    pub fn spacing_hz(&self) -> f64 {
        self.width_hz() / self.tones as f64
    }

    /// Samples of one tone period: 1 / spacing.
    fn period(&self) -> usize {
        (FS / self.spacing_hz()).round() as usize
    }

    pub fn symbol_len(&self) -> usize {
        self.guard + self.period()
    }

    /// Symbols each second.
    pub fn baud(&self) -> f64 {
        FS / self.symbol_len() as f64
    }

    fn tone_hz(&self, k: usize) -> f64 {
        (k as f64 - (self.tones - 1) as f64 / 2.0) * self.spacing_hz()
    }

    /// Samples of a burst of `nbits` bits.
    pub fn burst_len(&self, nbits: usize) -> usize {
        nbits.div_ceil(self.bits()) * self.symbol_len()
    }

    /// The Doppler spread (twice the standard deviation of the Doppler
    /// spectrum, Hz) from how the power of the tones that are on changes from
    /// symbol to symbol. For a Gaussian spectrum of deviation s, the power of
    /// a fading path has the correlation exp(-4 pi^2 s^2 t^2) at the lag t,
    /// so the ratio of lag 1 to lag 2 gives s. The noise adds no correlation
    /// at a lag, but it adds variance:
    ///
    /// - The variance above what the noise gives is under 15 % of the square
    ///   of the signal power: a steady path, 0 Hz.
    /// - Lag 1 has less than 10 % of that variance: a path that changes too
    ///   fast to measure. The figure is then `TOO_FAST_HZ`, a lower limit.
    pub fn fade_hz(&self, rx: &[C32], nbits: usize) -> f32 {
        const TOO_FAST_HZ: f32 = 45.0;
        let symbols = (nbits.div_ceil(self.bits())).min(rx.len() / self.symbol_len());
        let g = self.groups;
        let skip = (2 * g).min(self.tones / 2);
        let (mut power, mut noise) = (Vec::with_capacity(symbols), 0f64);
        for mut p in self.powers(rx, symbols) {
            p.sort_by(|a, b| b.total_cmp(a));
            power.push(p[..g].iter().sum::<f32>());
            noise += f64::from(p[skip..].iter().sum::<f32>()) / (self.tones - skip) as f64;
        }
        if power.len() < 32 {
            return 0.0;
        }
        let noise = (noise / power.len() as f64) as f32;
        let mean = power.iter().sum::<f32>() / power.len() as f32;
        let cov = |lag: usize| power.iter().zip(&power[lag..]).map(|(a, b)| (a - mean) * (b - mean)).sum::<f32>() / (power.len() - lag) as f32;
        let signal = (mean - g as f32 * noise).max(1e-30);
        let excess = cov(0) - g as f32 * noise * noise - 2.0 * signal * noise;
        if excess < 0.15 * signal * signal {
            return 0.0;
        }
        let (c1, c2) = (cov(1), cov(2));
        if c1 < 0.1 * excess {
            return TOO_FAST_HZ;
        }
        let t = self.symbol_len() as f64 / FS;
        let ratio = f64::from(c1 / c2.max(c1 * 1e-3));
        let s = (ratio.ln().max(0.0) / 3.0).sqrt() / (TAU * t);
        ((2.0 * s) as f32).min(TOO_FAST_HZ)
    }

    /// Points for a display, one for each bit: two bands, as on an FSK tuning
    /// display. Across: the place of the bit in the burst. Up: the decision,
    /// (P0 - P1) / (P0 + P1), where P0 and P1 are the strongest tone powers
    /// among the tones with that bit at 0 and at 1. A clean signal gives two
    /// thin bands near the top and the bottom; noise fills the space between.
    pub fn points(&self, rx: &[C32], nbits: usize, max: usize) -> Vec<C32> {
        let b = self.bits();
        let symbols = nbits.div_ceil(b).min(rx.len() / self.symbol_len());
        let stride = (symbols * b).div_ceil(max.max(1)).max(1);
        let mut out = Vec::new();
        for (s, power) in self.powers(rx, symbols).iter().enumerate() {
            for i in 0..b {
                let index = s * b + i;
                if !index.is_multiple_of(stride) {
                    continue;
                }
                let [p0, p1] = self.bit_powers(s, power, i);
                let x = 2.0 * index as f32 / (symbols * b) as f32 - 1.0;
                out.push(C32::new(0.95 * x, 0.8 * (p0 - p1) / (p0 + p1).max(1e-30)));
            }
        }
        out
    }

    /// Bits to samples. In each group the place of the tone is the Gray code
    /// of its bits, so the tone next to the right one gives one wrong bit. The
    /// phase of each group is continuous. The mean power is 1.
    pub fn modulate(&self, bits: &[u8]) -> Vec<C32> {
        let (b, gb) = (self.bits(), self.group_bits());
        let scale = 1.0 / (self.groups as f64).sqrt();
        let mut out = Vec::with_capacity(bits.len().div_ceil(b) * self.symbol_len());
        let mut phase = vec![0f64; self.groups];
        for (s, chunk) in bits.chunks(b).enumerate() {
            let steps: Vec<f64> = (0..self.groups)
                .map(|g| {
                    let mut gray = 0usize;
                    for i in 0..gb {
                        gray = gray << 1 | usize::from(chunk.get(g * gb + i).copied().unwrap_or(0));
                    }
                    // Gray label to place.
                    let mut j = gray;
                    let mut shift = gray >> 1;
                    while shift != 0 {
                        j ^= shift;
                        shift >>= 1;
                    }
                    TAU * self.tone_hz(self.tone_of(s, g, j)) / FS
                })
                .collect();
            for _ in 0..self.symbol_len() {
                let mut v = C32::ZERO;
                for (ph, step) in phase.iter_mut().zip(&steps) {
                    v += C32::new((ph.cos() * scale) as f32, (ph.sin() * scale) as f32);
                    *ph = (*ph + step) % TAU;
                }
                out.push(v);
            }
        }
        out
    }

    /// Soft bits (a positive value is bit 0). `rx[0]` is the first sample of the
    /// burst on the first path.
    pub fn demodulate(&self, rx: &[C32], nbits: usize) -> Vec<f32> {
        let b = self.bits();
        let symbols = nbits.div_ceil(b);
        let power = self.powers(rx, symbols);
        // The noise power of a tone: the mean of all tones but the strongest
        // ones of each symbol, two for each tone that is on (the second can
        // hold signal that the Doppler spread).
        //
        // With tone sets, only the tones of the set of the symbol count: the
        // other tones hold the echo of the symbols before.
        let mut noise = 0f64;
        for (s, p) in power.iter().enumerate() {
            let mut sorted: Vec<f32> = if self.sets == 1 { p.clone() } else { (0..self.groups).flat_map(|g| (0..self.places()).map(move |j| (g, j))).map(|(g, j)| p[self.tone_of(s, g, j)]).collect() };
            sorted.sort_by(f32::total_cmp);
            let skip = (if self.sets == 1 { 2 * self.groups } else { self.groups }).min(sorted.len() / 2);
            let keep = sorted.len() - skip;
            noise += sorted[..keep].iter().map(|&v| f64::from(v)).sum::<f64>() / keep as f64;
        }
        let noise = (noise / symbols.max(1) as f64).max(1e-30) as f32;
        let mut out = Vec::with_capacity(symbols * b);
        for (s, p) in power.iter().enumerate() {
            for i in 0..b {
                let [p0, p1] = self.bit_powers(s, p, i);
                out.push(((p0 - p1) / noise).clamp(-30.0, 30.0));
            }
        }
        out.truncate(nbits);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_core::Rng;

    /// With no noise each display point sits on its band, also with groups.
    #[test]
    fn the_display_points_sit_on_their_bands() {
        let mut rng = Rng::new(9);
        for groups in [1, 4] {
            let m = Mfsk { tones: 16, guard: 48, groups, narrow: false, sets: 1 };
            let bits: Vec<u8> = (0..800).map(|_| rng.bit()).collect();
            let points = m.points(&m.modulate(&bits), bits.len(), 3000);
            assert_eq!(points.len(), bits.len(), "{groups}");
            assert!(points.iter().all(|z| (z.im.abs() - 0.8).abs() < 0.05), "{groups}");
        }
    }

    #[test]
    fn the_bits_come_back_with_no_noise() {
        let mut rng = Rng::new(8);
        for (tones, groups) in [(16, 1), (32, 1), (16, 2), (16, 4), (32, 4)] {
            let m = Mfsk { tones, guard: 48, groups, narrow: false, sets: 1 };
            let bits: Vec<u8> = (0..600).map(|_| rng.bit()).collect();
            let tx = m.modulate(&bits);
            assert!((decarq_core::power(&tx) - 1.0).abs() < 0.05, "{tones} {groups}");
            let llr = m.demodulate(&tx, bits.len());
            assert!(bits.iter().zip(&llr).all(|(&b, &l)| (b == 0) == (l > 0.0)), "{tones} {groups}");
        }
    }

    /// Tone sets: the bits come back with no noise and no guard, and a
    /// symbol uses no tone of the symbol before it.
    #[test]
    fn the_tone_sets_give_the_bits_back() {
        let mut rng = Rng::new(6);
        for (tones, groups, narrow) in [(16, 1, false), (32, 2, false), (32, 4, false), (8, 1, true), (8, 2, true)] {
            let m = Mfsk { tones, guard: 0, groups, narrow, sets: 2 };
            let bits: Vec<u8> = (0..600).map(|_| rng.bit()).collect();
            let tx = m.modulate(&bits);
            let llr = m.demodulate(&tx, bits.len());
            assert!(bits.iter().zip(&llr).all(|(&b, &l)| (b == 0) == (l > 0.0)), "{tones} {groups}");
            for s in 0..40 {
                for g in 0..groups {
                    for j in 0..m.places() {
                        assert_eq!(m.tone_of(s, g, j) / groups % 2, s % 2);
                    }
                }
            }
        }
    }

    /// The narrow tones with no noise, and what they read on each channel.
    #[test]
    fn the_narrow_tones_tell_a_fast_channel() {
        let mut rng = Rng::new(8);
        for (tones, groups) in [(8, 1), (8, 2), (4, 1)] {
            let m = Mfsk { tones, guard: 48, groups, narrow: true, sets: 1 };
            let bits: Vec<u8> = (0..600).map(|_| rng.bit()).collect();
            let tx = m.modulate(&bits);
            let llr = m.demodulate(&tx, bits.len());
            assert!(bits.iter().zip(&llr).all(|(&b, &l)| (b == 0) == (l > 0.0)), "{tones} {groups}");
        }
        for m in [Mfsk { tones: 8, guard: 48, groups: 2, narrow: true, sets: 1 }, Mfsk { tones: 8, guard: 48, groups: 1, narrow: true, sets: 1 }] {
            let bits: Vec<u8> = (0..if m.groups == 2 { 1024 } else { 512 }).map(|_| rng.bit()).collect();
            let tx = crate::fast::band_filter_narrow(&m.modulate(&bits));
            for (key, snr) in [("awgn", 6.0), ("mq", 10.0), ("mm", 10.0), ("md", 10.0), ("lm", 10.0), ("lm", 24.0), ("fast", 10.0), ("hm", 10.0), ("ld", 10.0), ("flutter", 0.0), ("flutter", 10.0), ("hd", 0.0), ("hd", 10.0)] {
                let model = decarq_chan::model(key).unwrap();
                let mut readings: Vec<f32> = (0..12).map(|seed| m.fade_hz(&decarq_chan::pass(&tx, &model, snr, 0.0, 300 + seed), bits.len())).collect();
                readings.sort_by(f32::total_cmp);
                println!("{} groups, {key} {snr} dB: {readings:.1?}", m.groups);
                // Two tones at a time are the levels of the link. The
                // medians are 0 to 2.9 Hz for 1.5 Hz or less and 8.7 Hz or
                // more for 10 Hz (measured).
                let median = readings[6];
                match (m.groups, key) {
                    (2, "awgn" | "mq" | "mm" | "md" | "lm") => assert!(median < 4.5, "{key} {median}"),
                    (2, "hm" | "ld") => assert!(median > 6.5, "{key} {median}"),
                    _ => {}
                }
            }
        }
    }
}
