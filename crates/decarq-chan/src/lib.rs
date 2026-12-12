//! The channel model that all DecARQ thresholds are measured on: a tapped delay
//! line in the style of the Watterson HF model (C. C. Watterson, J. R. Juroshek,
//! W. D. Bensema, "Experimental confirmation of an HF channel model", IEEE Trans.
//! Commun. Technol., Dec 1970; the model of ITU-R F.1487 Annex 1).
//!
//! The fader, the delay line and the presets are copied from QSB (`channel.rs`,
//! `presets.rs`, same author). QSB works on real audio in a window. This crate
//! works on the modem's 12 kHz complex baseband, so the modem tests can call it.
//!
//! The model keeps time. [`Channel::skip`] moves the fading on through a gap with
//! no signal, as between the bursts of an ARQ link.

use decarq_core::{C32, FS, Rng, SNR_BW_HZ};
use std::f64::consts::TAU;

/// One propagation path.
#[derive(Clone, PartialEq, Debug)]
pub struct Path {
    pub delay_ms: f32,
    pub gain_db: f32,
    /// Doppler shift: the whole path moved in frequency.
    pub shift_hz: f32,
    /// Doppler spread, twice the standard deviation of the Gaussian Doppler
    /// spectrum (the ITU-R F.1487 meaning). 0 = a steady path.
    pub spread_hz: f32,
}

impl Path {
    pub const fn new(delay_ms: f32, gain_db: f32, shift_hz: f32, spread_hz: f32) -> Self {
        Self { delay_ms, gain_db, shift_hz, spread_hz }
    }
}

/// A named set of paths.
#[derive(Clone, PartialEq, Debug)]
pub struct Model {
    pub key: &'static str,
    pub name: &'static str,
    pub paths: Vec<Path>,
}

/// Two equal, independent paths: the form of each ITU-R F.1487 Annex 3 channel.
fn itu(key: &'static str, name: &'static str, delay_ms: f32, spread_hz: f32) -> Model {
    Model {
        key,
        name,
        paths: vec![Path::new(0.0, 0.0, 0.0, spread_hz), Path::new(delay_ms, 0.0, 0.0, spread_hz)],
    }
}

/// The pass channels of DESIGN.md.
///
/// The delay and spread pairs are the Annex 3 combinations as QSB has them. QSB
/// took them from memory: check them against the Recommendation before a public
/// claim uses them.
pub fn models() -> Vec<Model> {
    vec![
        Model { key: "awgn", name: "AWGN, one steady path", paths: vec![Path::new(0.0, 0.0, 0.0, 0.0)] },
        itu("mq", "ITU mid-latitude quiet", 0.5, 0.1),
        itu("mm", "ITU mid-latitude moderate", 1.0, 0.5),
        itu("md", "ITU mid-latitude disturbed", 2.0, 1.0),
        itu("nvis", "ITU mid-latitude disturbed NVIS", 7.0, 1.0),
        itu("hm", "ITU high-latitude moderate", 3.0, 10.0),
        itu("hd", "ITU high-latitude disturbed", 7.0, 30.0),
        itu("lm", "ITU low-latitude moderate", 2.0, 1.5),
        itu("ld", "ITU low-latitude disturbed", 6.0, 10.0),
        // Not an ITU condition: a short delay with a fast fade, for the short
        // OFDM guard.
        itu("fast", "Two paths, 0.5 ms, 5 Hz (not ITU)", 0.5, 5.0),
        Model { key: "flutter", name: "Auroral flutter, one path", paths: vec![Path::new(0.0, 0.0, 0.0, 25.0)] },
    ]
}

pub fn model(key: &str) -> Option<Model> {
    models().into_iter().find(|m| m.key == key)
}

// ---------------------------------------------------------------- fading (from QSB)

/// Samples of the fading process for each unit of normalised time. In normalised
/// time the Doppler spectrum has a standard deviation of 1 Hz, so the fold-over
/// point is at 6 sigma.
const FADE_OS: f64 = 12.0;
const FADE_HALF: usize = 8;
const FADE_TAPS: usize = 2 * FADE_HALF + 1;

/// A unit-power complex Gaussian process with a Gaussian Doppler spectrum: white
/// noise through a Gaussian FIR in normalised time, read at a speed that the
/// spread sets.
struct Fader {
    rng: Rng,
    fir: [f32; FADE_TAPS],
    noise: [C32; FADE_TAPS],
    /// Four consecutive samples of the process, for cubic interpolation.
    pts: [C32; 4],
    frac: f64,
}

impl Fader {
    fn new(seed: u64) -> Self {
        // Power spectrum exp(-f^2 / (2 sigma^2)) needs the amplitude response
        // exp(-f^2 / (4 sigma^2)), whose impulse response is exp(-4 pi^2 sigma^2 t^2).
        let mut fir = [0f32; FADE_TAPS];
        for (i, c) in fir.iter_mut().enumerate() {
            let t = (i as f64 - FADE_HALF as f64) / FADE_OS;
            *c = (-4.0 * std::f64::consts::PI.powi(2) * t * t).exp() as f32;
        }
        let norm = fir.iter().map(|c| c * c).sum::<f32>().sqrt();
        fir.iter_mut().for_each(|c| *c /= norm);
        let mut f = Self { rng: Rng::new(seed), fir, noise: [C32::ZERO; FADE_TAPS], pts: [C32::ZERO; 4], frac: 0.0 };
        for _ in 0..FADE_TAPS + 4 {
            f.advance();
        }
        f
    }

    fn advance(&mut self) {
        self.noise.copy_within(1.., 0);
        self.noise[FADE_TAPS - 1] = self.rng.gauss();
        let v: C32 = self.noise.iter().zip(&self.fir).map(|(n, c)| n * c).sum();
        self.pts.copy_within(1.., 0);
        self.pts[3] = v;
    }

    /// Move on by `samples` samples at [`FS`] and give the value there.
    fn step(&mut self, spread_hz: f32, samples: f64) -> C32 {
        self.frac += FADE_OS * f64::from(spread_hz) * 0.5 / FS * samples;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            self.advance();
        }
        // Catmull-Rom between pts[1] and pts[2].
        let t = self.frac as f32;
        let [p0, p1, p2, p3] = self.pts;
        let a = (p3 - p0) * 0.5 + (p1 - p2) * 1.5;
        let b = p0 - p1 * 2.5 + p2 * 2.0 - p3 * 0.5;
        let c = (p2 - p0) * 0.5;
        ((a * t + b) * t + c) * t + p1
    }
}

// ---------------------------------------------------------------- delay line (from QSB)

struct DelayLine {
    buf: Vec<C32>,
    mask: usize,
    pos: usize,
}

impl DelayLine {
    fn new(max_delay: usize) -> Self {
        let len = (max_delay + 8).next_power_of_two();
        Self { buf: vec![C32::ZERO; len], mask: len - 1, pos: 0 }
    }
    fn push(&mut self, z: C32) {
        self.pos = (self.pos + 1) & self.mask;
        self.buf[self.pos] = z;
    }
    /// The signal `delay` samples ago (`delay >= 1`), by 4-point Lagrange interpolation.
    fn read(&self, delay: f32) -> C32 {
        let i = delay as usize;
        let u = delay - i as f32;
        let at = |d: usize| self.buf[(self.pos + self.buf.len() - d) & self.mask];
        let (ym, y0, y1, y2) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        let cm = -u * (u - 1.0) * (u - 2.0) / 6.0;
        let c0 = (u + 1.0) * (u - 1.0) * (u - 2.0) / 2.0;
        let c1 = -(u + 1.0) * u * (u - 2.0) / 2.0;
        let c2 = (u + 1.0) * u * (u - 1.0) / 6.0;
        ym * cm + y0 * c0 + y1 * c1 + y2 * c2
    }
}

/// Each path sits this many samples back so the interpolator has a sample each side.
const BASE_DELAY: usize = 2;
pub const MAX_DELAY_MS: f32 = 40.0;

// ---------------------------------------------------------------- the channel

struct PathState {
    path: Path,
    fader: Fader,
    phase: f64,
    amp: f32,
    delay: f32,
}

/// One direction of a link. The mean power gain is 1, for any number of paths.
pub struct Channel {
    paths: Vec<PathState>,
    line: DelayLine,
    /// Frequency offset of the receiver, Hz (SSB tune error).
    offset_hz: f64,
    offset_phase: f64,
}

impl Channel {
    pub fn new(model: &Model, seed: u64) -> Self {
        let total: f32 = model.paths.iter().map(|p| 10f32.powf(p.gain_db / 10.0)).sum();
        let paths = model
            .paths
            .iter()
            .enumerate()
            .map(|(n, p)| PathState {
                path: p.clone(),
                fader: Fader::new(seed.wrapping_add((n as u64).wrapping_mul(0x517C_C1B7_2722_0A95))),
                phase: 0.0,
                amp: (10f32.powf(p.gain_db / 10.0) / total).sqrt(),
                delay: p.delay_ms.clamp(0.0, MAX_DELAY_MS) * FS as f32 / 1000.0 + BASE_DELAY as f32,
            })
            .collect();
        let max_delay = (f64::from(MAX_DELAY_MS) * FS / 1000.0) as usize + BASE_DELAY + 4;
        Self { paths, line: DelayLine::new(max_delay), offset_hz: 0.0, offset_phase: 0.0 }
    }

    pub fn with_offset(mut self, hz: f64) -> Self {
        self.offset_hz = hz;
        self
    }

    /// Samples by which the output lags the input, for a path of 0 ms.
    pub fn latency(&self) -> usize {
        BASE_DELAY
    }

    /// Pass a signal. The output has the same length; the echoes of the end are
    /// lost unless the caller adds silence.
    pub fn process(&mut self, x: &[C32]) -> Vec<C32> {
        let mut out = Vec::with_capacity(x.len());
        for &s in x {
            self.line.push(s);
            let mut y = C32::ZERO;
            for p in &mut self.paths {
                let g = if p.path.spread_hz > 0.0 { p.fader.step(p.path.spread_hz, 1.0) } else { C32::ONE };
                p.phase = (p.phase + TAU * f64::from(p.path.shift_hz) / FS) % TAU;
                let rot = C32::new(p.phase.cos() as f32, p.phase.sin() as f32);
                y += g * rot * p.amp * self.line.read(p.delay);
            }
            self.offset_phase = (self.offset_phase + TAU * self.offset_hz / FS) % TAU;
            out.push(y * C32::new(self.offset_phase.cos() as f32, self.offset_phase.sin() as f32));
        }
        out
    }

    /// Move the fading on through `samples` samples with no signal.
    pub fn skip(&mut self, samples: usize) {
        for p in &mut self.paths {
            if p.path.spread_hz > 0.0 {
                p.fader.step(p.path.spread_hz, samples as f64);
            }
            p.phase = (p.phase + TAU * f64::from(p.path.shift_hz) / FS * samples as f64) % TAU;
        }
        self.offset_phase = (self.offset_phase + TAU * self.offset_hz / FS * samples as f64) % TAU;
        for _ in 0..self.line.buf.len() {
            self.line.push(C32::ZERO);
        }
    }
}

/// White Gaussian noise at a stated SNR. The noise power is measured in
/// [`SNR_BW_HZ`], whatever the signal bandwidth is.
pub struct Noise {
    rng: Rng,
    amp: f32,
}

impl Noise {
    /// `sig_power` is the mean power of the transmitted signal while it is on.
    pub fn new(seed: u64, sig_power: f32, snr_db: f32) -> Self {
        // Noise density N0 = sig_power / (snr * SNR_BW). A complex sample at FS
        // holds N0 * FS.
        let var = f64::from(sig_power) * FS / (SNR_BW_HZ * 10f64.powf(f64::from(snr_db) / 10.0));
        Self { rng: Rng::new(seed ^ 0x006E_6F69_7365), amp: var.sqrt() as f32 }
    }

    pub fn add(&mut self, x: &mut [C32]) {
        for v in x {
            *v += self.rng.gauss() * self.amp;
        }
    }

    /// `n` samples of noise alone.
    pub fn only(&mut self, n: usize) -> Vec<C32> {
        (0..n).map(|_| self.rng.gauss() * self.amp).collect()
    }
}

/// One burst through a channel, for tests and measurements: silence of a random
/// length, the burst, silence; fading from a random start; then noise.
pub fn pass(burst: &[C32], model: &Model, snr_db: f32, offset_hz: f64, seed: u64) -> Vec<C32> {
    let mut rng = Rng::new(seed);
    let lead = 2000 + (rng.unit() * 3000.0) as usize;
    let mut tx = vec![C32::ZERO; lead];
    tx.extend_from_slice(burst);
    tx.extend(std::iter::repeat_n(C32::ZERO, 3000));
    let mut chan = Channel::new(model, seed).with_offset(offset_hz);
    chan.skip((rng.unit() * 1e6) as usize);
    let mut rx = chan.process(&tx);
    Noise::new(seed, decarq_core::power(burst), snr_db).add(&mut rx);
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_core::power;

    fn tone(hz: f64, n: usize) -> Vec<C32> {
        (0..n)
            .map(|i| {
                let a = TAU * hz * i as f64 / FS;
                C32::new(a.cos() as f32, a.sin() as f32)
            })
            .collect()
    }

    #[test]
    fn fader_has_unit_power() {
        let mut f = Fader::new(7);
        let n = 400_000;
        let p: f64 = (0..n).map(|_| f64::from(f.step(50.0, 1.0).norm_sqr())).sum::<f64>() / n as f64;
        assert!((p - 1.0).abs() < 0.15, "power {p}");
    }

    #[test]
    fn one_steady_path_is_transparent() {
        let x = tone(300.0, 6000);
        let mut c = Channel::new(&model("awgn").unwrap(), 1);
        let y = c.process(&x);
        let d = c.latency();
        let err: f32 = (1000..5000).map(|i| (y[i + d] - x[i]).norm_sqr()).sum::<f32>() / 4000.0;
        assert!(err < 1e-4, "{err}");
    }

    #[test]
    fn two_steady_paths_make_a_notch() {
        // Equal paths 1 ms apart cancel at 500 Hz and add at 1000 Hz.
        let m = Model { key: "t", name: "t", paths: vec![Path::new(0.0, 0.0, 0.0, 0.0), Path::new(1.0, 0.0, 0.0, 0.0)] };
        let level = |hz: f64| power(&Channel::new(&m, 1).process(&tone(hz, 6000))[1000..]);
        assert!(level(500.0) < 0.001, "{}", level(500.0));
        // Each path has amplitude 1/sqrt(2); in phase they give power 2.
        assert!((level(1000.0) - 2.0).abs() < 0.05, "{}", level(1000.0));
    }

    #[test]
    fn mean_gain_of_a_fading_channel_is_one() {
        let x = tone(200.0, 1_200_000);
        let y = Channel::new(&model("hm").unwrap(), 3).process(&x);
        let p = power(&y);
        assert!((p - 1.0).abs() < 0.25, "{p}");
    }

    #[test]
    fn noise_level_is_as_stated() {
        // 0 dB SNR in 2400 Hz: noise power at 12 kHz is 5 times the signal power.
        let mut n = Noise::new(1, 1.0, 0.0);
        let p = power(&n.only(200_000));
        assert!((p - 5.0).abs() < 0.1, "{p}");
    }
}
