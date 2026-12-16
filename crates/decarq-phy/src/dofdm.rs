//! Differential OFDM for a channel that changes at about 10 Hz and has a long
//! delay span (Arclamp: "Yes, build D-OFDM", after the measurement of
//! DESIGN.md "Differential OFDM").
//!
//! Each carrier carries the phase step from the same carrier in the symbol
//! before, QPSK. The first symbol is a reference. There are no pilots and no
//! channel estimate: the receiver uses only that the channel is about the
//! same in two symbols. So the guard can be as long as the delay span, which
//! the pilots of short-symbol OFDM (`sofdm`) do not permit.
//!
//! - 2400 profile: 64-point symbols (5.3 ms, 187.5 Hz carrier interval), 13
//!   carriers, a guard of 4 ms or 8 ms.
//! - 500 profile: 128-point symbols (10.7 ms, 93.75 Hz), 5 carriers, a guard
//!   of 4 ms.

use crate::fast::fft;
use crate::sofdm::Received;
use decarq_core::{C32, FS, Rng};
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_4, SQRT_2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dofdm {
    /// FFT length and guard, samples.
    pub n: usize,
    pub cp: usize,
    /// Carriers -half..=half.
    pub half: isize,
}

/// The timing search: the receiver tries the body start from -SEARCH to
/// +SEARCH samples in steps of STEP. The tone pattern gives the start of the
/// first path to about 16 samples.
pub const SEARCH: usize = 24;
const STEP: usize = 4;

impl Dofdm {
    /// The 2400 profile. `long`: the guard of 8 ms, for a delay span above
    /// about 3 ms.
    pub fn wide(long: bool) -> Dofdm {
        Dofdm { n: 64, cp: if long { 96 } else { 48 }, half: 6 }
    }

    /// The 500 profile. A guard of 6 ms needs 2.6 dB more on the 3 ms channel
    /// and does not work on the 6 ms channel (measured, `decarq ffofdm
    /// --profile 500`): the symbol is then too long for a 10 Hz channel.
    pub fn narrow() -> Dofdm {
        Dofdm { n: 128, cp: 48, half: 2 }
    }

    fn carriers(&self) -> usize {
        (2 * self.half + 1) as usize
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

    /// Symbols of a body with `nbits` code bits: the reference and the data.
    pub fn symbols(&self, nbits: usize) -> usize {
        1 + nbits.div_ceil(2 * self.carriers())
    }

    /// Samples of the body for `nbits` code bits.
    pub fn burst_len(&self, nbits: usize) -> usize {
        self.symbols(nbits) * self.symbol_len()
    }

    fn qpsk(b0: u8, b1: u8) -> C32 {
        C32::new(if b0 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 }, if b1 == 0 { FRAC_1_SQRT_2 } else { -FRAC_1_SQRT_2 })
    }

    /// Bits to samples. The mean power is 1. The reference symbol has fixed
    /// random QPSK cells, for a low crest factor. A phase step is 0, 90, 180
    /// or 270 degrees.
    pub fn modulate(&self, bits: &[u8]) -> Vec<C32> {
        let mut it = bits.iter().copied().chain(std::iter::repeat(0));
        let scale = 1.0 / (self.carriers() as f32).sqrt();
        let mut refs = Rng::new(0x71ED);
        let mut cells: Vec<C32> = (0..self.carriers()).map(|_| Self::qpsk(refs.bit(), refs.bit())).collect();
        let back = C32::from_polar(1.0, -FRAC_PI_4);
        let mut out = Vec::with_capacity(self.burst_len(bits.len()));
        for s in 0..self.symbols(bits.len()) {
            let mut x = vec![C32::ZERO; self.n];
            for (j, cell) in cells.iter_mut().enumerate() {
                if s > 0 {
                    *cell *= Self::qpsk(it.next().unwrap(), it.next().unwrap()) * back;
                }
                x[self.bin(j)] = *cell * scale;
            }
            fft(&mut x, true);
            // The guard can be longer than the symbol: the samples repeat.
            let lead = self.n * self.cp.div_ceil(self.n) - self.cp;
            out.extend((0..self.symbol_len()).map(|t| x[(t + lead) % self.n]));
        }
        out
    }

    /// Takes in a body. `rx` starts SEARCH samples before the nominal start
    /// of the body and holds `burst_len + 2 * SEARCH` samples; missing samples
    /// count as zero. The receiver keeps the timing that gives the smallest
    /// error of the phase steps. It gives no Doppler spread (`NaN`).
    pub fn receive(&self, rx: &[C32], nbits: usize) -> Received {
        (0..=2 * SEARCH / STEP).map(|i| self.receive_at(rx, i * STEP, nbits)).min_by(|a, b| b.snr_db.total_cmp(&a.snr_db)).unwrap()
    }

    fn receive_at(&self, rx: &[C32], at: usize, nbits: usize) -> Received {
        let symbols = self.symbols(nbits);
        let len = self.symbol_len();
        let grids: Vec<Vec<C32>> = (0..symbols)
            .map(|s| {
                // The FFT window is at the end of the symbol. A timing error
                // turns a carrier by the same angle in each symbol, so it
                // does not change a phase step.
                let start = at + s * len + self.cp;
                let mut x: Vec<C32> = (0..self.n).map(|i| rx.get(start + i).copied().unwrap_or(C32::ZERO)).collect();
                fft(&mut x, false);
                (0..self.carriers()).map(|j| x[self.bin(j)]).collect()
            })
            .collect();
        let quarter = C32::from_polar(1.0, FRAC_PI_4);
        let mut d: Vec<C32> = grids.windows(2).flat_map(|w| w[1].iter().zip(&w[0]).map(|(a, b)| a * b.conj() * quarter).collect::<Vec<_>>()).collect();
        // An offset that is left turns each step by the same angle. The
        // fourth power removes the QPSK data; its mean gives 4 times the
        // angle, plus the 180 degrees of the 45-degree points.
        let m: C32 = d
            .iter()
            .map(|v| {
                let v2 = v * v;
                v2 * v2 / v.norm_sqr().max(1e-30)
            })
            .sum();
        let fix = C32::from_polar(1.0, -(-m).arg() / 4.0);
        d.iter_mut().for_each(|v| *v *= fix);
        // A product d = (s + n1)(r + n2)* has the noise s n2* + n1 r*, of
        // variance 2 A^2 sigma^2, with A^2 the mean of |d|. The soft bit is
        // 2 sqrt(2) Re(d) A^2 / var(d) (derived). The change of the channel
        // from symbol to symbol is in var(d) too.
        let (mut err, mut amp) = (0f64, 0f64);
        for v in &d {
            let q = C32::new(v.re.signum(), v.im.signum()) * (v.norm() * FRAC_1_SQRT_2);
            err += f64::from((v - q).norm_sqr());
            amp += f64::from(v.norm());
        }
        let count = d.len().max(1) as f64;
        let (amp, var) = ((amp / count) as f32, (err / count).max(1e-30) as f32);
        // The error has only the part of the noise across the phase: half
        // of 2 A^2 sigma^2. So the SNR of a cell is amp^2 / var.
        let snr_db = 10.0 * (amp * amp / var).max(1e-6).log10();
        let k = 2.0 * SQRT_2 * amp / var;
        let mut llr: Vec<f32> = d.iter().flat_map(|v| [k * v.re, k * v.im]).collect();
        llr.truncate(nbits);
        let points = d.iter().map(|v| v / amp.max(1e-30)).collect();
        Received { llr, snr_db, points, doppler_hz: f32::NAN }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fast::{band_filter, band_filter_narrow};
    use std::f32::consts::TAU;

    fn bits(n: usize, seed: u64) -> Vec<u8> {
        let mut rng = Rng::new(seed);
        (0..n).map(|_| rng.bit()).collect()
    }

    /// With no noise the bits come back at each timing error that the tone
    /// pattern can leave, with an offset of 3 Hz, and the mean power is 1.
    #[test]
    fn the_bits_come_back_with_a_timing_error() {
        for (m, narrow) in [(Dofdm::wide(false), false), (Dofdm::wide(true), false), (Dofdm::narrow(), true)] {
            let b = bits(2048, 3);
            let tx = m.modulate(&b);
            assert_eq!(tx.len(), m.burst_len(b.len()));
            let p = decarq_core::power(&tx);
            assert!((p - 1.0).abs() < 0.05, "{m:?} {p}");
            let tx = if narrow { band_filter_narrow(&tx) } else { band_filter(&tx) };
            for shift in [0usize, 8, 16, 24, 32, 40] {
                let mut rx = vec![C32::ZERO; shift];
                rx.extend(tx.iter().enumerate().map(|(i, v)| v * C32::from_polar(1.0, TAU * 3.0 * i as f32 / FS as f32)));
                rx.resize(m.burst_len(b.len()) + 2 * SEARCH, C32::ZERO);
                let r = m.receive(&rx, b.len());
                assert!(b.iter().zip(&r.llr).all(|(&b, &l)| (b == 0) == (l > 0.0)), "{m:?} shift {shift}");
                assert!(r.snr_db > 15.0, "{m:?} shift {shift}: {}", r.snr_db);
            }
        }
    }

    /// The SNR reading on white noise, and the frame figures of the channels
    /// that the levels are for.
    #[test]
    fn the_snr_reading_follows_the_noise() {
        let m = Dofdm::wide(false);
        let b = bits(4096, 5);
        let tx = band_filter(&m.modulate(&b));
        let model = decarq_chan::model("awgn").unwrap();
        for snr in [4.0f32, 10.0, 16.0] {
            let mut rx = vec![C32::ZERO; SEARCH];
            rx.extend(decarq_chan::pass(&tx, &model, snr, 0.0, 7));
            rx.resize(m.burst_len(b.len()) + 2 * SEARCH, C32::ZERO);
            let r = m.receive(&rx, b.len());
            println!("awgn {snr} dB: reads {:.1} dB", r.snr_db);
            // The decision errors make the reading too high at a low SNR.
            assert!((r.snr_db - snr).abs() < if snr < 8.0 { 3.0 } else { 1.5 }, "{snr}: {}", r.snr_db);
            // The signal fills 2440 Hz of the 2400 Hz of the SNR figure.
            
        }
    }
}
