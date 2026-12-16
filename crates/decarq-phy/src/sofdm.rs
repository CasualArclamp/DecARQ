//! Short-symbol OFDM for a channel that changes fast but has a short delay
//! span: the flutter levels above MFSK (Arclamp: "Yes, add levels", after the
//! measurement of DESIGN.md "Short-symbol OFDM on a flutter path").
//!
//! 64-point symbols at 12 kHz (5.3 ms, 187.5 Hz carrier interval) with a
//! 16-sample guard (1.3 ms), 13 carriers (-6..=6, 2.44 kHz). QPSK; a pilot
//! on each third carrier, moved by one carrier each symbol. The receiver
//! interpolates the pilots in frequency, smooths over three symbols in time,
//! and finds the symbol timing from the pilots.

use crate::fast::fft;
use decarq_core::{C32, FS};
use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2, TAU};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sofdm {
    /// FFT length and guard, samples.
    pub n: usize,
    pub cp: usize,
    /// Carriers -half..=half.
    pub half: isize,
}

/// What the receiver gives: soft bits, the SNR of the data cells, the
/// equalised data cells for a display, and the Doppler spread from the
/// pilots (Hz).
pub struct Received {
    pub llr: Vec<f32>,
    pub snr_db: f32,
    pub points: Vec<C32>,
    pub doppler_hz: f32,
}

/// The timing search: the receiver tries the body start from -SEARCH to
/// +SEARCH samples in steps of STEP. The tone pattern gives the start to
/// about 8 samples (its search step is 16 samples).
pub const SEARCH: usize = 16;
const STEP: usize = 2;
/// Symbols on each side for the delay from the pilots: 8 (17 symbols, 113 ms,
/// about 60 pairs of pilots).
const DELAY_SPAN: usize = 8;

impl Default for Sofdm {
    fn default() -> Self {
        Sofdm { n: 64, cp: 16, half: 6 }
    }
}

impl Sofdm {
    /// The 500 profile: 128-point symbols (10.7 ms, 93.75 Hz carrier
    /// interval) with the same guard, five carriers (0 to +-187.5 Hz).
    ///
    /// Three carriers of 64-point symbols carry 9 % more and work 0.8 dB
    /// lower on the flutter channel (measured, `decarq ffofdm --profile
    /// 500`). But their spectrum is 300 Hz wide for each carrier, and the
    /// burst had -14 dB of its power outside 500 Hz (measured).
    pub fn narrow() -> Sofdm {
        Sofdm { n: 128, cp: 16, half: 2 }
    }

    fn carriers(&self) -> usize {
        (2 * self.half + 1) as usize
    }

    fn is_pilot(&self, s: usize, j: usize) -> bool {
        (j + s).is_multiple_of(3)
    }

    fn cells(&self, s: usize) -> usize {
        (0..self.carriers()).filter(|&j| !self.is_pilot(s, j)).count()
    }

    fn bin(&self, j: usize) -> usize {
        (j as isize - self.half).rem_euclid(self.n as isize) as usize
    }

    pub fn symbol_len(&self) -> usize {
        self.n + self.cp
    }

    pub fn interval_hz(&self) -> f64 {
        FS / self.n as f64
    }

    pub fn guard_ms(&self) -> f64 {
        self.cp as f64 / FS * 1e3
    }

    pub fn symbols(&self, nbits: usize) -> usize {
        let (mut cells, mut s) = (0, 0);
        while 2 * cells < nbits {
            cells += self.cells(s);
            s += 1;
        }
        s
    }

    /// Samples of the body for `nbits` code bits.
    pub fn burst_len(&self, nbits: usize) -> usize {
        self.symbols(nbits) * self.symbol_len()
    }

    fn qpsk(b0: u8, b1: u8) -> C32 {
        C32::new(if b0 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 }, if b1 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 })
    }

    /// Bits to samples. The mean power is 1.
    pub fn modulate(&self, bits: &[u8]) -> Vec<C32> {
        let mut it = bits.iter().copied().chain(std::iter::repeat(0));
        // The inverse FFT is not scaled: each sample has the power of the carriers.
        let scale = 1.0 / (self.carriers() as f32).sqrt();
        let mut out = Vec::with_capacity(self.burst_len(bits.len()));
        for s in 0..self.symbols(bits.len()) {
            let mut x = vec![C32::ZERO; self.n];
            for j in 0..self.carriers() {
                x[self.bin(j)] = if self.is_pilot(s, j) { C32::new(1.0, 0.0) } else { Self::qpsk(it.next().unwrap(), it.next().unwrap()) };
            }
            fft(&mut x, true);
            x.iter_mut().for_each(|v| *v *= scale);
            out.extend_from_slice(&x[self.n - self.cp..]);
            out.extend_from_slice(&x);
        }
        out
    }

    /// Takes in a body. `rx` starts SEARCH samples before the nominal start
    /// of the body and holds `burst_len + 2 * SEARCH` samples; missing samples
    /// count as zero. The receiver keeps the timing that gives the smallest
    /// error of the data cells.
    pub fn receive(&self, rx: &[C32], nbits: usize) -> Received {
        // With and without the delay correction: two paths far apart have no
        // one delay, and the correction then makes the estimate worse
        // (measured on the channel `mm`).
        (0..=2 * SEARCH / STEP)
            .flat_map(|i| [(i, true), (i, false)])
            .map(|(i, one_delay)| self.receive_at(rx, i * STEP, nbits, one_delay))
            .min_by(|a, b| b.snr_db.total_cmp(&a.snr_db))
            .unwrap()
    }

    /// Takes the delay out of the cells: the phase from one pilot to the next
    /// (three carriers), from the pilots of `2 * DELAY_SPAN + 1` symbols.
    /// The carriers at the edges have no pilot on their outer side and take
    /// the nearest one, so a delay turns them. The delay moves in a burst
    /// when the two sound cards do not have the same clock.
    fn remove_delay(&self, grids: &mut [Vec<C32>]) {
        let turn: Vec<C32> = grids
            .iter()
            .enumerate()
            .map(|(s, g)| (3..self.carriers()).filter(|&j| self.is_pilot(s, j)).map(|j| g[j] * g[j - 3].conj()).sum())
            .collect();
        for (s, g) in grids.iter_mut().enumerate() {
            let near = &turn[s.saturating_sub(DELAY_SPAN)..(s + DELAY_SPAN + 1).min(turn.len())];
            let slope = near.iter().sum::<C32>().arg() / 3.0;
            for (j, v) in g.iter_mut().enumerate() {
                *v *= C32::from_polar(1.0, -slope * (j as f32 - self.half as f32));
            }
        }
    }

    fn receive_at(&self, rx: &[C32], at: usize, nbits: usize, one_delay: bool) -> Received {
        let symbols = self.symbols(nbits);
        let len = self.symbol_len();
        // The FFT window starts a quarter of the guard early: a little
        // timing error then stays inside the guard.
        let adv = self.cp / 4;
        let mut grids: Vec<Vec<C32>> = (0..symbols)
            .map(|s| {
                let start = at + s * len + self.cp - adv;
                let mut x: Vec<C32> = (0..self.n).map(|i| rx.get(start + i).copied().unwrap_or(C32::ZERO)).collect();
                fft(&mut x, false);
                (0..self.carriers())
                    .map(|j| {
                        let a = TAU * (j as f32 - self.half as f32) * adv as f32 / self.n as f32;
                        x[self.bin(j)] * C32::new(a.cos(), a.sin())
                    })
                    .collect()
            })
            .collect();
        if one_delay {
            self.remove_delay(&mut grids);
        }
        // Pilots, interpolated in frequency.
        let raw: Vec<Vec<C32>> = grids
            .iter()
            .enumerate()
            .map(|(s, g)| {
                let pilots: Vec<usize> = (0..self.carriers()).filter(|&j| self.is_pilot(s, j)).collect();
                (0..self.carriers())
                    .map(|j| {
                        let below = pilots.iter().rev().find(|&&p| p <= j);
                        let above = pilots.iter().find(|&&p| p >= j);
                        match (below, above) {
                            (Some(&a), Some(&b)) if a != b => {
                                let t = (j - a) as f32 / (b - a) as f32;
                                g[a] * (1.0 - t) + g[b] * t
                            }
                            (Some(&a), _) => g[a],
                            (_, Some(&b)) => g[b],
                            _ => C32::ZERO,
                        }
                    })
                    .collect()
            })
            .collect();
        // Three symbols in time.
        let h: Vec<Vec<C32>> = (0..symbols)
            .map(|s| {
                (0..self.carriers())
                    .map(|j| raw[s.saturating_sub(1)][j] * 0.25 + raw[s][j] * 0.5 + raw[(s + 1).min(symbols - 1)][j] * 0.25)
                    .collect()
            })
            .collect();
        // Noise: the distance of the data cells from the nearest point.
        let (mut var, mut gain, mut count) = (0f64, 0f64, 0f64);
        for (s, g) in grids.iter().enumerate() {
            for j in (0..self.carriers()).filter(|&j| !self.is_pilot(s, j)) {
                let z = g[j] * h[s][j].conj() / h[s][j].norm_sqr().max(1e-30);
                let q = C32::new(z.re.signum(), z.im.signum()) * FRAC_1_SQRT_2;
                var += f64::from((g[j] - h[s][j] * q).norm_sqr());
                gain += f64::from(h[s][j].norm_sqr());
                count += 1.0;
            }
        }
        let var = (var / count.max(1.0)).max(1e-30) as f32;
        let gain = (gain / count.max(1.0)) as f32;
        let snr_db = 10.0 * (gain / var).max(1e-6).log10();
        let mut llr = Vec::with_capacity(nbits + 2);
        let mut points = Vec::new();
        for (s, g) in grids.iter().enumerate() {
            for j in (0..self.carriers()).filter(|&j| !self.is_pilot(s, j)) {
                let z = g[j] * h[s][j].conj();
                llr.push(2.0 * SQRT_2 * z.re / var);
                llr.push(2.0 * SQRT_2 * z.im / var);
                points.push(z / h[s][j].norm_sqr().max(1e-30));
            }
        }
        llr.truncate(nbits);
        // Doppler: the pilot of a carrier comes back each third symbol. For a
        // Gaussian spectrum of deviation d the correlation at lag t is
        // exp(-2 pi^2 d^2 t^2); the spread is 2 d (as `mfsk::fade_hz`). The
        // noise lowers the correlation by 1 / (1 + 1 / snr) (derived).
        let (mut c, mut p) = (C32::ZERO, 0f32);
        for s in 0..symbols.saturating_sub(3) {
            for j in (0..self.carriers()).filter(|&j| self.is_pilot(s, j)) {
                c += grids[s + 3][j] * grids[s][j].conj();
                p += 0.5 * (grids[s + 3][j].norm_sqr() + grids[s][j].norm_sqr());
            }
        }
        let snr = gain / var;
        let rho = (c.norm() / p.max(1e-30) * (1.0 + 1.0 / snr)).clamp(1e-3, 1.0);
        let lag = 3.0 * self.symbol_len() as f32 / FS as f32;
        let dev = (-rho.ln() / (2.0 * std::f32::consts::PI.powi(2) * lag * lag)).sqrt();
        Received { llr, snr_db, points, doppler_hz: 2.0 * dev }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_core::Rng;

    fn bits(n: usize, seed: u64) -> Vec<u8> {
        let mut rng = Rng::new(seed);
        (0..n).map(|_| (rng.next_u64() >> 40) as u8 & 1).collect()
    }

    /// With no noise the bits come back at each timing error that the tone
    /// pattern can leave, and the mean power is 1.
    #[test]
    fn the_bits_come_back_with_a_timing_error() {
        let m = Sofdm::default();
        let b = bits(2048, 3);
        let tx = m.modulate(&b);
        let p = tx.iter().map(|z| z.norm_sqr()).sum::<f32>() / tx.len() as f32;
        // The pilots make a peak at the start of each symbol, which the guard
        // does not copy: the mean is a little under 1.
        assert!((p - 1.0).abs() < 0.06, "{p}");
        for shift in [0usize, 5, 9, 16, 23, 32] {
            let mut rx = vec![C32::ZERO; shift];
            rx.extend_from_slice(&tx);
            let r = m.receive(&rx, b.len());
            assert!(b.iter().zip(&r.llr).all(|(x, l)| (*x == 0) == (*l > 0.0)), "{shift}");
            assert!(r.doppler_hz < 1.0, "{}", r.doppler_hz);
        }
    }

    /// The equalised symbols sit at the four QPSK points on each carrier, also
    /// at the edges of the band and with a timing error of a part of a
    /// sample. Before the delay came out of the pilots, the edge carriers (no
    /// pilot on their outer side) made arcs in the symbol diagram.
    #[test]
    fn the_symbols_make_points_and_not_arcs() {
        let m = Sofdm::default();
        let b = bits(2048, 4);
        let tx = crate::fast::band_filter(&m.modulate(&b));
        let skip = (tx.len() - m.burst_len(b.len())) / 2;
        for (tau, ppm) in [(0.0f64, 0.0f64), (0.5, 0.0), (1.0, 0.0), (0.5, 100.0)] {
            // The delay and the clock error, with a windowed sinc.
            let mut rx = vec![C32::ZERO; SEARCH];
            rx.extend((0..tx.len() - skip).map(|i| {
                let t = (i + skip) as f64 * (1.0 + ppm * 1e-6) - tau;
                let k0 = t.floor() as isize;
                (k0 - 15..=k0 + 16)
                    .filter_map(|k| {
                        let d = t - k as f64;
                        let x = std::f64::consts::PI * d;
                        let w = if d == 0.0 { 1.0 } else { x.sin() / x * (0.5 + 0.5 * (x / 17.0).cos()) };
                        tx.get(usize::try_from(k).ok()?).map(|v| v * w as f32)
                    })
                    .sum::<C32>()
            }));
            let r = m.receive(&rx, b.len());
            let worst = r.points.iter().map(|z| (z * C32::new(z.re.signum(), z.im.signum()).conj()).arg().abs().to_degrees()).fold(0f32, f32::max);
            println!("delay {tau}, clock {ppm} ppm: SNR {:.1} dB, largest phase error {worst:.1} degrees", r.snr_db);
            assert!(worst < 6.0, "delay {tau}, clock {ppm} ppm: {worst}");
        }
    }

    /// Power outside +-1500 Hz, relative to the total, dB (Hann windows of
    /// 4096 samples, as the band tests of `fast` and `hop`).
    fn outside_db(x: &[C32]) -> f32 {
        let n = 4096;
        let (mut out, mut all) = (0f64, 0f64);
        for block in x.chunks_exact(n) {
            let mut y: Vec<C32> = block.iter().enumerate().map(|(i, v)| v * (0.5 - 0.5 * (TAU * i as f32 / n as f32).cos())).collect();
            fft(&mut y, false);
            for (k, v) in y.iter().enumerate() {
                let hz = (if k < n / 2 { k as f32 } else { k as f32 - n as f32 }) * 12_000.0 / n as f32;
                all += f64::from(v.norm_sqr());
                if hz.abs() > 1500.0 {
                    out += f64::from(v.norm_sqr());
                }
            }
        }
        (10.0 * (out / all).log10()) as f32
    }

    /// Through the band filter the burst has less than -50 dB of its power
    /// outside +-1500 Hz. Without it the figure is printed for comparison.
    #[test]
    fn the_burst_stays_in_its_band() {
        let m = Sofdm::default();
        let raw = m.modulate(&bits(40_000, 8));
        let tx = crate::fast::band_filter(&raw);
        println!("outside: raw {:.1} dB, filtered {:.1} dB", outside_db(&raw), outside_db(&tx));
        assert!(outside_db(&tx) < -50.0, "{}", outside_db(&tx));
    }
}
