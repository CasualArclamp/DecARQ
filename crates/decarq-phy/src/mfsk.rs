//! The MFSK levels for flutter paths (DESIGN.md section 4): one tone at a time,
//! received by tone power only. No phase is tracked, so a Doppler spread of tens
//! of Hz does no harm, as long as it is small against the tone interval.
//!
//! The tones fill 2400 Hz. A symbol is a guard time and then one tone period;
//! the tone is on through both, and the receiver uses the last tone period.
//! The envelope is constant: the crest factor is 0 dB.

use decarq_core::{C32, FS};
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug)]
pub struct Mfsk {
    /// Number of tones, a power of two.
    pub tones: usize,
    /// Guard time, samples at 12 kHz.
    pub guard: usize,
}

/// Width that the tones fill, Hz.
const WIDTH_HZ: f64 = 2400.0;

impl Mfsk {
    pub fn bits(&self) -> usize {
        self.tones.trailing_zeros() as usize
    }

    pub fn spacing_hz(&self) -> f64 {
        WIDTH_HZ / self.tones as f64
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
    /// spectrum, Hz) from how the power of the strongest tone changes from
    /// symbol to symbol. For a Gaussian spectrum of deviation s, the power of
    /// a fading path has the correlation exp(-4 pi^2 s^2 t^2) at the lag t.
    /// The noise makes the correlation smaller by the same factor at each
    /// lag, so the ratio of lag 1 to lag 2 gives s. A steady signal gives 0,
    /// and so does a channel so fast that lag 1 has no correlation left
    /// (above about 45 Hz with 16 tones).
    pub fn fade_hz(&self, rx: &[C32], nbits: usize) -> f32 {
        let symbols = nbits.div_ceil(self.bits());
        let period = self.period();
        let power: Vec<f32> = (0..symbols)
            .filter_map(|s| {
                let start = s * self.symbol_len() + self.guard;
                let part = rx.get(start..start + period)?;
                (0..self.tones)
                    .map(|k| {
                        part.iter()
                            .enumerate()
                            .map(|(n, v)| {
                                let a = -TAU * self.tone_hz(k) * n as f64 / FS;
                                v * C32::new(a.cos() as f32, a.sin() as f32)
                            })
                            .sum::<C32>()
                            .norm_sqr()
                    })
                    .reduce(f32::max)
            })
            .collect();
        if power.len() < 32 {
            return 0.0;
        }
        let mean = power.iter().sum::<f32>() / power.len() as f32;
        let cov = |lag: usize| power.iter().zip(&power[lag..]).map(|(a, b)| (a - mean) * (b - mean)).sum::<f32>() / (power.len() - lag) as f32;
        let (c1, c2) = (cov(1), cov(2));
        // The noise changes the power from symbol to symbol with no
        // correlation, so only the lags 1 and 2 count. A Rayleigh path gives
        // a covariance near the square of the mean at a small lag; a steady
        // path gives none.
        if c1 <= 0.1 * mean * mean {
            return 0.0;
        }
        let t = self.symbol_len() as f64 / FS;
        let ratio = f64::from(c1 / c2.max(c1 * 1e-3));
        let s = (ratio.ln().max(0.0) / 3.0).sqrt() / (TAU * t);
        (2.0 * s) as f32
    }

    /// Points for a display, one for each bit: two bands, as on an FSK tuning
    /// display. Across: the place of the bit in the burst. Up: the decision,
    /// (P0 - P1) / (P0 + P1), where P0 and P1 are the strongest tone powers
    /// among the tones with that bit at 0 and at 1. A clean signal gives two
    /// thin bands near the top and the bottom; noise fills the space between.
    pub fn points(&self, rx: &[C32], nbits: usize, max: usize) -> Vec<C32> {
        let b = self.bits();
        let period = self.period();
        let symbols = nbits.div_ceil(b);
        let stride = (symbols * b).div_ceil(max.max(1)).max(1);
        let mut out = Vec::new();
        for s in 0..symbols {
            let start = s * self.symbol_len() + self.guard;
            let Some(part) = rx.get(start..start + period) else { break };
            let power: Vec<f32> = (0..self.tones)
                .map(|k| {
                    part.iter()
                        .enumerate()
                        .map(|(n, v)| {
                            let a = -TAU * self.tone_hz(k) * n as f64 / FS;
                            v * C32::new(a.cos() as f32, a.sin() as f32)
                        })
                        .sum::<C32>()
                        .norm_sqr()
                })
                .collect();
            for i in 0..b {
                let index = s * b + i;
                if !index.is_multiple_of(stride) {
                    continue;
                }
                // The label of tone k is its Gray code; bit i is from the top.
                let (mut p0, mut p1) = (0f32, 0f32);
                for (k, &p) in power.iter().enumerate() {
                    if ((k ^ (k >> 1)) >> (b - 1 - i)) & 1 == 0 {
                        p0 = p0.max(p);
                    } else {
                        p1 = p1.max(p);
                    }
                }
                let x = 2.0 * index as f32 / (symbols * b) as f32 - 1.0;
                out.push(C32::new(0.95 * x, 0.8 * (p0 - p1) / (p0 + p1).max(1e-30)));
            }
        }
        out
    }

    /// Bits to samples. A tone number is the Gray code of its bits, so the tone
    /// next to the right one gives one wrong bit. The phase is continuous.
    pub fn modulate(&self, bits: &[u8]) -> Vec<C32> {
        let b = self.bits();
        let mut out = Vec::with_capacity(bits.len().div_ceil(b) * self.symbol_len());
        let mut phase = 0f64;
        for chunk in bits.chunks(b) {
            let mut gray = 0usize;
            for i in 0..b {
                gray = gray << 1 | usize::from(chunk.get(i).copied().unwrap_or(0));
            }
            // Gray label to tone number.
            let mut k = gray;
            let mut shift = gray >> 1;
            while shift != 0 {
                k ^= shift;
                shift >>= 1;
            }
            let step = TAU * self.tone_hz(k) / FS;
            for _ in 0..self.symbol_len() {
                out.push(C32::new(phase.cos() as f32, phase.sin() as f32));
                phase = (phase + step) % TAU;
            }
        }
        out
    }

    /// Soft bits (a positive value is bit 0). `rx[0]` is the first sample of the
    /// burst on the first path.
    pub fn demodulate(&self, rx: &[C32], nbits: usize) -> Vec<f32> {
        let b = self.bits();
        let period = self.period();
        let symbols = nbits.div_ceil(b);
        // Tone powers of each symbol.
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
        let power: Vec<Vec<f32>> = (0..symbols)
            .map(|s| {
                let start = s * self.symbol_len() + self.guard;
                table
                    .iter()
                    .map(|t| (0..period).map(|n| rx.get(start + n).copied().unwrap_or(C32::ZERO) * t[n]).sum::<C32>().norm_sqr())
                    .collect()
            })
            .collect();
        // The noise power of a tone: the mean of all tones but the strongest two
        // of each symbol (the second can hold signal that the Doppler spread).
        let mut noise = 0f64;
        for p in &power {
            let mut sorted = p.clone();
            sorted.sort_by(f32::total_cmp);
            noise += sorted[..self.tones - 2].iter().map(|&v| f64::from(v)).sum::<f64>() / (self.tones - 2) as f64;
        }
        let noise = (noise / symbols as f64).max(1e-30) as f32;
        let mut out = Vec::with_capacity(symbols * b);
        for p in &power {
            for i in 0..b {
                let mut best = [0f32; 2];
                for (k, &v) in p.iter().enumerate() {
                    let gray = k ^ (k >> 1);
                    let bit = gray >> (b - 1 - i) & 1;
                    best[bit] = best[bit].max(v);
                }
                out.push(((best[0] - best[1]) / noise).clamp(-30.0, 30.0));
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

    #[test]
    fn the_bits_come_back_with_no_noise() {
        let mut rng = Rng::new(8);
        for tones in [16, 32] {
            let m = Mfsk { tones, guard: 48 };
            let bits: Vec<u8> = (0..600).map(|_| rng.bit()).collect();
            let llr = m.demodulate(&m.modulate(&bits), bits.len());
            assert!(bits.iter().zip(&llr).all(|(&b, &l)| (b == 0) == (l > 0.0)), "{tones}");
        }
    }
}
