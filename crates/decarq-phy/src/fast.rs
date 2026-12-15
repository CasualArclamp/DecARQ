//! The three candidates for the fast levels (DESIGN.md section 4): Arclamp's
//! decision was "build and measure all".
//!
//! - [`Kind::Ofdm`]: coded OFDM with scattered pilots and clip-and-filter.
//! - [`Kind::DftS`]: DFT-spread OFDM with one pilot symbol in five.
//! - [`Kind::Single`]: single carrier at 2000 baud with a unique word in each
//!   block and a frequency-domain equaliser.
//!
//! Each one estimates the channel from its own pilots. The burst timing, the
//! noise level and the delay span come from the caller: in the modem the
//! sounding gives them.

use crate::pulse;
use decarq_core::{C32, FS, Profile, Rng};
use num_complex::Complex64;
use std::f64::consts::{PI, TAU};

/// In-place radix-2 FFT with no scale factor. `inverse` changes the sign of the
/// exponent only.
pub fn fft(x: &mut [C32], inverse: bool) {
    let n = x.len();
    assert!(n.is_power_of_two());
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            x.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let w: Vec<C32> = (0..len / 2)
            .map(|k| {
                let a = sign * TAU * k as f64 / len as f64;
                C32::new(a.cos() as f32, a.sin() as f32)
            })
            .collect();
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (a, b) = (x[start + k], x[start + k + len / 2] * w[k]);
                x[start + k] = a + b;
                x[start + k + len / 2] = a - b;
            }
        }
        len <<= 1;
    }
}

/// A DFT of any length with the scale 1 / sqrt(n), so the power stays.
fn dft(x: &[C32], inverse: bool) -> Vec<C32> {
    let n = x.len();
    let sign = if inverse { 1.0 } else { -1.0 };
    let table: Vec<C32> = (0..n)
        .map(|k| {
            let a = sign * TAU * k as f64 / n as f64;
            C32::new(a.cos() as f32, a.sin() as f32)
        })
        .collect();
    let scale = 1.0 / (n as f32).sqrt();
    (0..n).map(|k| x.iter().enumerate().map(|(i, v)| v * table[i * k % n]).sum::<C32>() * scale).collect()
}

/// The constellations, Gray coded, with unit mean power.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Qam {
    Qpsk,
    Psk8,
    Qam16,
    Qam32,
    Qam64,
    Qam256,
}

/// The points of 8PSK and of the 32QAM cross; the index is the bit label, first
/// bit on top. The square constellations need no table.
fn tables() -> &'static [Vec<C32>; 2] {
    static TABLES: std::sync::OnceLock<[Vec<C32>; 2]> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        // 8PSK: Gray labels round the circle.
        let mut psk = vec![C32::ZERO; 8];
        for k in 0..8usize {
            let a = (k as f32 + 0.5) * std::f32::consts::FRAC_PI_4;
            psk[k ^ (k >> 1)] = C32::new(a.cos(), a.sin());
        }
        // 32QAM: the Gray labels of an 8 by 4 rectangle. The two outer columns
        // then go above and below the middle, so the shape is a cross (a 6 by
        // 6 square with no corners). Most neighbours still differ in one bit.
        // Mean power of the odd-integer points: 20.
        let mut cross = vec![C32::ZERO; 32];
        for ix in 0..8usize {
            for iy in 0..4usize {
                let (x, y) = (2.0 * ix as f32 - 7.0, 2.0 * iy as f32 - 3.0);
                let (x, y) = if x.abs() > 6.0 { (x.signum() * (4.0 - y.abs()), y.signum() * 5.0) } else { (x, y) };
                cross[(ix ^ (ix >> 1)) << 2 | (iy ^ (iy >> 1))] = C32::new(x, y) / 20f32.sqrt();
            }
        }
        [psk, cross]
    })
}

impl Qam {
    pub fn bits(self) -> usize {
        match self {
            Qam::Psk8 => 3,
            Qam::Qam32 => 5,
            _ => 2 * self.axis().0,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Qam::Qpsk => "QPSK",
            Qam::Psk8 => "8PSK",
            Qam::Qam16 => "16QAM",
            Qam::Qam32 => "32QAM",
            Qam::Qam64 => "64QAM",
            Qam::Qam256 => "256QAM",
        }
    }

    fn table(self) -> Option<&'static [C32]> {
        match self {
            Qam::Psk8 => Some(&tables()[0]),
            Qam::Qam32 => Some(&tables()[1]),
            _ => None,
        }
    }

    /// Bits on one axis, and the scale of the odd-integer levels. For the
    /// square constellations only.
    fn axis(self) -> (usize, f32) {
        match self {
            Qam::Qpsk => (1, 1.0 / 2f32.sqrt()),
            Qam::Qam16 => (2, 1.0 / 10f32.sqrt()),
            Qam::Qam64 => (3, 1.0 / 42f32.sqrt()),
            Qam::Qam256 => (4, 1.0 / 170f32.sqrt()),
            Qam::Psk8 | Qam::Qam32 => unreachable!("not a square constellation"),
        }
    }

    fn level(self, bits: &[u8]) -> f32 {
        let (b, scale) = self.axis();
        // Gray label to level number.
        let mut idx = 0usize;
        let mut last = 0u8;
        for &bit in bits {
            last ^= bit;
            idx = idx << 1 | usize::from(last);
        }
        (2.0 * idx as f32 - ((1 << b) - 1) as f32) * scale
    }

    pub fn map(self, bits: &[u8]) -> C32 {
        if let Some(table) = self.table() {
            return table[bits[..self.bits()].iter().fold(0usize, |v, &b| v << 1 | usize::from(b))];
        }
        let b = self.axis().0;
        C32::new(self.level(&bits[..b]), self.level(&bits[b..2 * b]))
    }

    /// The constellation point nearest to `z`.
    pub fn nearest(self, z: C32) -> C32 {
        if let Some(table) = self.table() {
            return *table.iter().min_by(|a, b| (*a - z).norm_sqr().total_cmp(&(*b - z).norm_sqr())).unwrap();
        }
        let (b, scale) = self.axis();
        let top = ((1 << b) - 1) as f32;
        let snap = |v: f32| (((v / scale + top) / 2.0).round().clamp(0.0, top) * 2.0 - top) * scale;
        C32::new(snap(z.re), snap(z.im))
    }

    /// Soft bits of one point (max-log; a positive value is bit 0). `nvar` is the
    /// noise variance of the complex point.
    pub fn llr(self, z: C32, nvar: f32, out: &mut Vec<f32>) {
        let nvar = nvar.max(1e-9);
        if let Some(table) = self.table() {
            let b = self.bits();
            let mut best = [[f32::MAX; 2]; 5];
            for (label, p) in table.iter().enumerate() {
                let d = (z - p).norm_sqr();
                for (i, slot) in best.iter_mut().enumerate().take(b) {
                    let bit = label >> (b - 1 - i) & 1;
                    slot[bit] = slot[bit].min(d);
                }
            }
            out.extend(best.iter().take(b).map(|s| ((s[1] - s[0]) / nvar).clamp(-50.0, 50.0)));
            return;
        }
        let (b, scale) = self.axis();
        for v in [z.re, z.im] {
            let mut best = [[f32::MAX; 2]; 4];
            for idx in 0..1usize << b {
                let lvl = (2.0 * idx as f32 - ((1 << b) - 1) as f32) * scale;
                let d = (v - lvl) * (v - lvl);
                let gray = idx ^ (idx >> 1);
                for (i, slot) in best.iter_mut().enumerate().take(b) {
                    let bit = gray >> (b - 1 - i) & 1;
                    slot[bit] = slot[bit].min(d);
                }
            }
            out.extend(best.iter().take(b).map(|s| ((s[1] - s[0]) / nvar).clamp(-50.0, 50.0)));
        }
    }
}

/// Equalised points that the OFDM receiver keeps for a display: all cells of
/// the longest burst (level 15: 14 frames of 5120 bits, 8960 cells), so the
/// display shows each symbol (Arclamp: "build up all the symbols in the frame").
const POINTS: usize = 9000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Ofdm,
    DftS,
    Single,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ofdm => "OFDM",
            Kind::DftS => "DFT-s-OFDM",
            Kind::Single => "Single carrier",
        }
    }
}

/// FFT length, guard and carriers of the two OFDM candidates (draft): 46.9 Hz
/// spacing, 21.3 ms symbol, 4 ms guard.
const N: usize = 256;
const CP: usize = 48;

/// The guard options of plain OFDM. The guard is 3/16 of the useful symbol in
/// each, so the rate is almost the same. The sounding selects one: the long
/// guard for a long delay, the short symbol for a channel that changes fast.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Guard {
    /// 2 ms guard, 10.7 ms symbol, 93.8 Hz spacing, 25 carriers (2344 Hz).
    Short,
    /// 4 ms guard, 21.3 ms symbol, 46.9 Hz spacing, 51 carriers (2391 Hz).
    #[default]
    Medium,
    /// 8 ms guard, 42.7 ms symbol, 23.4 Hz spacing, 101 carriers (2367 Hz).
    Long,
}

impl Guard {
    pub const ALL: [Guard; 3] = [Guard::Short, Guard::Medium, Guard::Long];

    /// FFT length at 12 kHz.
    pub fn n(self) -> usize {
        match self {
            Guard::Short => 128,
            Guard::Medium => N,
            Guard::Long => 512,
        }
    }

    /// Guard samples.
    pub fn cp(self) -> usize {
        self.n() * 3 / 16
    }

    pub fn carriers(self) -> usize {
        match self {
            Guard::Short => 25,
            Guard::Medium => K_OFDM,
            Guard::Long => 101,
        }
    }

    pub fn guard_ms(self) -> f32 {
        self.cp() as f32 / FS as f32 * 1e3
    }

    pub fn name(self) -> &'static str {
        match self {
            Guard::Short => "short",
            Guard::Medium => "medium",
            Guard::Long => "long",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Guard {
        *Guard::ALL.get(i).unwrap_or(&Guard::Medium)
    }
}
/// The receiver starts its FFT this many samples before the end of the guard.
const ADV: usize = 6;
/// Carriers of plain OFDM: -25 to 25, 2391 Hz.
const K_OFDM: usize = 51;
/// Carriers of DFT-spread OFDM: -24 to 23, 2250 Hz.
const K_DFTS: usize = 48;
/// One symbol in this many is a pilot symbol (DFT-spread OFDM).
const GROUP: usize = 5;

/// The channel moves inside a symbol or block and the estimate has errors. The
/// equaliser counts this much of the signal power as noise (draft, -25 dB), so
/// it does not divide by a deep notch at a high SNR.
const MODEL_ERROR: f32 = 0.003;

/// Single carrier: symbols in a block, and in the unique word at its end.
const BLOCK: usize = 128;
const UW: usize = 24;
/// The equaliser block starts this many symbols before the data, so a path
/// before the timing point stays cyclic.
const LEAD: usize = 3;

pub struct Wave {
    pub kind: Kind,
    pub qam: Qam,
    /// Clip level above the mean power, dB. `None` = no clip.
    pub clip_db: Option<f32>,
    /// Power of the clip distortion on a data point, relative to the point.
    distortion: f32,
    /// The guard option (plain OFDM only; the others use the medium grid).
    pub guard: Guard,
    /// The grid of the 500 profile (plain OFDM only).
    pub narrow: bool,
}

/// Carriers of the 500 profile for each guard option, in 500 Hz (derived:
/// carriers x spacing): 5 x 93.8 = 469 Hz, 9 x 46.9 = 422 Hz, 21 x 23.4 =
/// 492 Hz. The long guard fills the band best, so it is the first choice.
/// Each second carrier has pilots, and the two outer ones too.
fn narrow_carriers(guard: Guard) -> usize {
    match guard {
        Guard::Short => 5,
        Guard::Medium => 9,
        Guard::Long => 21,
    }
}

/// The pass band and the stop band of the narrow filter, Hz: the outer carrier
/// is at 10 x 23.4 = 234 Hz.
const NARROW_PASS_HZ: f32 = 245.0;
const NARROW_STOP_HZ: f32 = 325.0;

fn bin(k: isize, n: usize) -> usize {
    k.rem_euclid(n as isize) as usize
}

/// Half width of the pass band of [`band_filter`], Hz: the outer carrier is at
/// 25 x 46.9 = 1172 Hz, and its side of the symbol spectrum needs some room.
const BAND_PASS_HZ: f32 = 1260.0;
/// Where the stop band starts, Hz.
const BAND_STOP_HZ: f32 = 1500.0;

/// The band filter of the multicarrier signal. A symbol with a guard has hard
/// edges, so its spectrum falls slowly outside the carriers (first side lobe
/// -13 dB). This low-pass (Blackman window, linear phase) takes that away. It
/// is flat over the carriers, so there it is a delay only, and the output has
/// the delay taken out: the result has the length and the timing of the input.
pub fn band_filter(x: &[C32]) -> Vec<C32> {
    use std::sync::OnceLock;
    static TAPS: OnceLock<Vec<f32>> = OnceLock::new();
    pulse::fir(x, TAPS.get_or_init(|| low_pass(BAND_PASS_HZ, BAND_STOP_HZ)))
}

/// As [`band_filter`], for the 500 profile.
pub fn band_filter_narrow(x: &[C32]) -> Vec<C32> {
    use std::sync::OnceLock;
    static TAPS: OnceLock<Vec<f32>> = OnceLock::new();
    pulse::fir(x, TAPS.get_or_init(|| low_pass(NARROW_PASS_HZ, NARROW_STOP_HZ)))
}

fn low_pass(pass_hz: f32, stop_hz: f32) -> Vec<f32> {
        let fs = decarq_core::FS as f32;
        // Blackman: the transition is 5.5 / len of the sample rate.
        let len = ((5.5 * fs / (stop_hz - pass_hz)).ceil() as usize) | 1;
        let mid = (len / 2) as f32;
        let fc = (pass_hz + stop_hz) / 2.0 / fs;
        let mut h: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f32 - mid;
                let a = std::f32::consts::TAU * fc * t;
                let sinc = if t == 0.0 { 2.0 * fc } else { a.sin() / (std::f32::consts::PI * t) };
                let u = std::f32::consts::TAU * i as f32 / (len - 1) as f32;
                sinc * (0.42 - 0.5 * u.cos() + 0.08 * (2.0 * u).cos())
            })
            .collect();
        let sum: f32 = h.iter().sum();
        h.iter_mut().for_each(|v| *v /= sum);
        h
}

/// Carrier numbers of an OFDM grid with `count` carriers.
fn carriers(count: usize) -> Vec<isize> {
    (0..count as isize).map(|c| c - (count / 2) as isize).collect()
}

/// Grids (one row of carrier values for each symbol) to samples, with clip-and-
/// filter and the guard. The mean power of the result is 1.
fn synth(grids: &[Vec<C32>], clip_db: Option<f32>, n: usize, cp: usize) -> Vec<C32> {
    let count = grids[0].len();
    let ks = carriers(count);
    let scale = 1.0 / (count as f32).sqrt();
    let mut out = Vec::with_capacity(grids.len() * (n + cp));
    for grid in grids {
        let mut x = vec![C32::ZERO; n];
        for (&k, &v) in ks.iter().zip(grid) {
            x[bin(k, n)] = v * scale;
        }
        fft(&mut x, true);
        if let Some(db) = clip_db {
            let limit = 10f32.powf(db / 20.0);
            for _ in 0..3 {
                for v in x.iter_mut() {
                    let a = v.norm();
                    if a > limit {
                        *v *= limit / a;
                    }
                }
                fft(&mut x, false);
                let mut keep = vec![C32::ZERO; n];
                for &k in &ks {
                    keep[bin(k, n)] = x[bin(k, n)] / n as f32;
                }
                x = keep;
                fft(&mut x, true);
            }
        }
        out.extend_from_slice(&x[n - cp..]);
        out.extend_from_slice(&x);
    }
    out
}

/// The carrier values of symbol `s` of a received burst, scaled so that a
/// carrier sent with value 1 through a channel of gain 1 gives 1.
fn analyse(rx: &[C32], s: usize, count: usize, n: usize, cp: usize) -> Vec<C32> {
    let start = s * (n + cp) + cp - ADV;
    let mut x: Vec<C32> = (start..start + n).map(|i| rx.get(i).copied().unwrap_or(C32::ZERO)).collect();
    fft(&mut x, false);
    let scale = (count as f32).sqrt() / n as f32;
    carriers(count).iter().map(|&k| x[bin(k, n)] * scale).collect()
}

/// Inverse of a small complex matrix (Gauss-Jordan with row exchange).
fn invert(mut a: Vec<Vec<Complex64>>) -> Vec<Vec<Complex64>> {
    let n = a.len();
    let mut inv: Vec<Vec<Complex64>> = (0..n).map(|i| (0..n).map(|j| Complex64::new(f64::from(u8::from(i == j)), 0.0)).collect()).collect();
    for col in 0..n {
        let pivot = (col..n).max_by(|&x, &y| a[x][col].norm().total_cmp(&a[y][col].norm())).unwrap();
        a.swap(col, pivot);
        inv.swap(col, pivot);
        let d = a[col][col];
        for j in 0..n {
            a[col][j] /= d;
            inv[col][j] /= d;
        }
        for row in 0..n {
            if row != col {
                let f = a[row][col];
                if f.norm_sqr() > 0.0 {
                    for j in 0..n {
                        let (x, y) = (a[col][j], inv[col][j]);
                        a[row][j] -= f * x;
                        inv[row][j] -= f * y;
                    }
                }
            }
        }
    }
    inv
}

/// Least squares with a small ridge: the matrix that gives `out = M * observed`
/// for a model `observed = A * x`, `out = B * x`.
fn fit(a: &[Vec<Complex64>], b: &[Vec<Complex64>]) -> Vec<Vec<C32>> {
    let t = a[0].len();
    let mut gram = vec![vec![Complex64::new(0.0, 0.0); t]; t];
    for row in a {
        for i in 0..t {
            for j in 0..t {
                gram[i][j] += row[i].conj() * row[j];
            }
        }
    }
    let ridge = 1e-4 * a.len() as f64;
    for (i, row) in gram.iter_mut().enumerate() {
        row[i] += ridge;
    }
    let inv = invert(gram);
    // pinv = inv * A^H, then B * pinv.
    let pinv: Vec<Vec<Complex64>> = (0..t).map(|i| a.iter().map(|row| (0..t).map(|j| inv[i][j] * row[j].conj()).sum()).collect()).collect();
    b.iter()
        .map(|brow| {
            (0..a.len())
                .map(|o| {
                    let v: Complex64 = (0..t).map(|i| brow[i] * pinv[i][o]).sum();
                    C32::new(v.re as f32, v.im as f32)
                })
                .collect()
        })
        .collect()
}

/// The matrix that makes the channel at carriers `all` from noisy values at
/// carriers `pilots`: a fit of paths with delays from just before the timing
/// point to `span_ms` after it.
fn smoother(all: &[isize], pilots: &[isize], span_ms: f32, n: usize) -> Vec<Vec<C32>> {
    let step = 1.0 / 3000.0;
    let first = ADV as f64 / FS - 2.0 * step;
    let taps = (f64::from(span_ms) * 1e-3 / step).ceil() as usize + 5;
    let basis = |ks: &[isize]| -> Vec<Vec<Complex64>> {
        ks.iter()
            .map(|&k| {
                let f = k as f64 * FS / n as f64;
                (0..taps).map(|m| Complex64::from_polar(1.0, -TAU * f * (first + m as f64 * step))).collect()
            })
            .collect()
    };
    fit(&basis(pilots), &basis(all))
}

fn apply(m: &[Vec<C32>], x: &[C32]) -> Vec<C32> {
    m.iter().map(|row| row.iter().zip(x).map(|(a, b)| a * b).sum()).collect()
}

/// A constant-amplitude sequence with a flat spectrum (Zadoff-Chu, root 5).
fn chu(n: usize) -> Vec<C32> {
    (0..n)
        .map(|i| {
            let a = -PI * 5.0 * (i * i) as f64 / n as f64;
            C32::new(a.cos() as f32, a.sin() as f32)
        })
        .collect()
}

/// Is carrier index `c` of OFDM symbol `s` a pilot? One carrier in six, moved by
/// two carriers each symbol: after three symbols each second carrier had one.
fn is_pilot(s: usize, c: usize) -> bool {
    (c + 2 * (s % 3)).is_multiple_of(6)
}

fn ofdm_pilots(k: usize) -> Vec<C32> {
    let mut rng = Rng::new(0x0FD0_0001);
    let v = std::f32::consts::FRAC_1_SQRT_2;
    (0..k).map(|_| C32::new(if rng.bit() == 0 { v } else { -v }, if rng.bit() == 0 { v } else { -v })).collect()
}

/// OFDM symbols for `points` data points: at least three, so each pilot carrier
/// comes one time.
fn ofdm_symbols(points: usize, k: usize) -> usize {
    let mut cells = 0;
    let mut s = 0;
    while cells < points || s < 3 {
        cells += (0..k).filter(|&c| !is_pilot(s, c)).count();
        s += 1;
    }
    s
}

impl Wave {
    pub fn new(kind: Kind, qam: Qam, clip_db: Option<f32>) -> Wave {
        let mut w = Wave { kind, qam, clip_db: if kind == Kind::Single { None } else { clip_db }, distortion: 0.0, guard: Guard::Medium, narrow: false };
        if w.clip_db.is_some() {
            w.distortion = w.measure_distortion();
        }
        w
    }

    /// Plain OFDM with a guard option.
    pub fn ofdm(qam: Qam, clip_db: Option<f32>, guard: Guard) -> Wave {
        Wave::ofdm_grid(qam, clip_db, guard, false)
    }

    /// Plain OFDM with a guard option, on the grid of the 500 profile when
    /// `narrow` is true.
    pub fn ofdm_grid(qam: Qam, clip_db: Option<f32>, guard: Guard, narrow: bool) -> Wave {
        let mut w = Wave { kind: Kind::Ofdm, qam, clip_db, distortion: 0.0, guard, narrow };
        if w.clip_db.is_some() {
            w.distortion = w.measure_distortion();
        }
        w
    }

    /// The same wave with a guard option (plain OFDM).
    pub fn with_guard(mut self, guard: Guard) -> Wave {
        if self.kind == Kind::Ofdm && guard != self.guard {
            self.guard = guard;
            if self.clip_db.is_some() {
                self.distortion = self.measure_distortion();
            }
        }
        self
    }

    /// Carriers of plain OFDM.
    pub fn count(&self) -> usize {
        if self.narrow { narrow_carriers(self.guard) } else { self.guard.carriers() }
    }

    /// FFT length, guard samples and carriers of this wave.
    fn grid(&self) -> (usize, usize, usize) {
        match self.kind {
            Kind::Ofdm => (self.guard.n(), self.guard.cp(), self.count()),
            _ => (N, CP, K_DFTS),
        }
    }

    /// The data points of `bits`, with filler points up to `count`.
    fn points(&self, bits: &[u8], count: usize) -> Vec<C32> {
        let b = self.qam.bits();
        let mut rng = Rng::new(0xF111);
        let mut bits = bits.to_vec();
        while !bits.len().is_multiple_of(b) {
            bits.push(rng.bit());
        }
        let mut pts: Vec<C32> = bits.chunks(b).map(|c| self.qam.map(c)).collect();
        while pts.len() < count {
            let fill: Vec<u8> = (0..b).map(|_| rng.bit()).collect();
            pts.push(self.qam.map(&fill));
        }
        pts
    }

    fn ofdm_grids(&self, bits: &[u8]) -> Vec<Vec<C32>> {
        let k = self.count();
        let need = bits.len().div_ceil(self.qam.bits());
        let symbols = ofdm_symbols(need, k);
        let cells: usize = (0..symbols).map(|s| (0..k).filter(|&c| !is_pilot(s, c)).count()).sum();
        let mut pts = self.points(bits, cells).into_iter();
        let pilots = ofdm_pilots(k);
        (0..symbols).map(|s| (0..k).map(|c| if is_pilot(s, c) { pilots[c] } else { pts.next().unwrap() }).collect()).collect()
    }

    fn dfts_grids(&self, bits: &[u8]) -> Vec<Vec<C32>> {
        let need = bits.len().div_ceil(self.qam.bits());
        let groups = need.div_ceil(K_DFTS * (GROUP - 1)).max(1);
        let pts = self.points(bits, groups * (GROUP - 1) * K_DFTS);
        let mut data = pts.chunks(K_DFTS);
        (0..groups * GROUP).map(|s| if s % GROUP == GROUP / 2 { chu(K_DFTS) } else { dft(data.next().unwrap(), false) }).collect()
    }

    fn single_symbols(&self, bits: &[u8]) -> Vec<C32> {
        let need = bits.len().div_ceil(self.qam.bits());
        let blocks = need.div_ceil(BLOCK - UW).max(1);
        let pts = self.points(bits, blocks * (BLOCK - UW));
        let uw = chu(UW);
        let mut out = uw.clone();
        for data in pts.chunks(BLOCK - UW) {
            out.extend_from_slice(data);
            out.extend_from_slice(&uw);
        }
        out
    }

    /// Samples of an OFDM burst for `nbits` bits.
    pub fn ofdm_len(&self, nbits: usize) -> usize {
        ofdm_symbols(nbits.div_ceil(self.qam.bits()), self.count()) * (self.guard.n() + self.guard.cp())
    }

    /// The burst for `bits`. Filler points complete the last symbol or block.
    pub fn modulate(&self, bits: &[u8]) -> Vec<C32> {
        match self.kind {
            Kind::Ofdm => {
                let x = synth(&self.ofdm_grids(bits), self.clip_db, self.guard.n(), self.guard.cp());
                if self.narrow { band_filter_narrow(&x) } else { band_filter(&x) }
            }
            Kind::DftS => band_filter(&synth(&self.dfts_grids(bits), self.clip_db, N, CP)),
            Kind::Single => pulse::shape(Profile::P2400, &self.single_symbols(bits)),
        }
    }

    /// How much the clip adds to a data point, measured on random data with no
    /// channel: the error after the best common gain, relative to the point.
    fn measure_distortion(&self) -> f32 {
        let mut rng = Rng::new(0xC11F);
        let bits: Vec<u8> = (0..self.qam.bits() * 2000).map(|_| rng.bit()).collect();
        let grids = if self.kind == Kind::Ofdm { self.ofdm_grids(&bits) } else { self.dfts_grids(&bits) };
        let (n, cp, _) = self.grid();
        let tx = synth(&grids, self.clip_db, n, cp);
        let (mut cross, mut pow, mut got) = (C32::ZERO, 0f32, Vec::new());
        for (s, grid) in grids.iter().enumerate() {
            // No channel: the receiver window is ADV samples early.
            let y = analyse(&tx, s, grid.len(), n, cp);
            for (c, (&v, &x)) in y.iter().zip(grid).enumerate() {
                let k = carriers(grid.len())[c];
                let a = TAU * k as f64 * ADV as f64 / n as f64;
                let v = v * C32::new(a.cos() as f32, a.sin() as f32);
                cross += v * x.conj();
                pow += x.norm_sqr();
                got.push((v, x));
            }
        }
        let gain = cross / pow;
        got.iter().map(|(v, x)| (v - gain * x).norm_sqr()).sum::<f32>() / pow / gain.norm_sqr()
    }

    /// Soft bits of the first `nbits` bits. `rx[0]` is the first sample of the
    /// burst on the first path. `nvar` is the noise variance of one sample and
    /// `span_ms` the delay from the first to the last path.
    pub fn demodulate(&self, rx: &[C32], nbits: usize, nvar: f32, span_ms: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(nbits + 64);
        match self.kind {
            Kind::Ofdm => {
                self.ofdm_rx(rx, nbits, span_ms, &mut out, &mut Vec::new());
            }
            Kind::DftS => self.dfts_rx(rx, nbits, nvar, span_ms, &mut out),
            Kind::Single => self.single_rx(rx, nbits, nvar, span_ms, &mut out),
        }
        out.truncate(nbits);
        out
    }

    /// Soft bits of an OFDM burst and the SNR (noise in 2400 Hz) that its pilots
    /// show. The known clip products are taken out of the noise, so the figure
    /// is that of the channel. It is good to about 6 dB above the clip products.
    pub fn ofdm_receive(&self, rx: &[C32], nbits: usize, span_ms: f32) -> (Vec<f32>, f32, Vec<C32>) {
        let mut out = Vec::with_capacity(nbits + 64);
        let mut points = Vec::new();
        let snr_db = self.ofdm_rx(rx, nbits, span_ms, &mut out, &mut points);
        out.truncate(nbits);
        (out, snr_db, points)
    }

    fn ofdm_rx(&self, rx: &[C32], nbits: usize, span_ms: f32, out: &mut Vec<f32>, points: &mut Vec<C32>) -> f32 {
        let (n, cp, k_ofdm) = self.grid();
        let symbols = ofdm_symbols(nbits.div_ceil(self.qam.bits()), k_ofdm);
        let stride = nbits.div_ceil(self.qam.bits()).div_ceil(POINTS).max(1);
        let mut cell = 0usize;
        let pilots = ofdm_pilots(k_ofdm);
        let ks = carriers(k_ofdm);
        let even: Vec<usize> = (0..k_ofdm).step_by(2).collect();
        let m = smoother(&ks, &even.iter().map(|&c| ks[c]).collect::<Vec<_>>(), span_ms, n);
        let y: Vec<Vec<C32>> = (0..symbols).map(|s| analyse(rx, s, k_ofdm, n, cp)).collect();
        let channel = |s: usize| -> Vec<C32> {
            // Each even carrier: its pilots before and after this symbol, with a
            // straight line between them.
            let raw: Vec<C32> = even
                .iter()
                .map(|&c| {
                    let at = |t: usize| y[t][c] / pilots[c];
                    let before = (0..=s).rev().find(|&t| is_pilot(t, c));
                    let after = (s..symbols).find(|&t| is_pilot(t, c));
                    match (before, after) {
                        (Some(a), Some(b)) if a != b => {
                            let w = (s - a) as f32 / (b - a) as f32;
                            at(a) * (1.0 - w) + at(b) * w
                        }
                        (Some(a), _) => at(a),
                        (None, Some(b)) => at(b),
                        (None, None) => C32::ZERO,
                    }
                })
                .collect();
            apply(&m, &raw)
        };
        let hs: Vec<Vec<C32>> = (0..symbols).map(channel).collect();
        // The noise level, from the pilots: what the smooth channel does not
        // explain. The fit removes a part of the noise: the mean of the diagonal
        // of the fit matrix at the pilot carriers. The scale corrects that.
        let kept = even.iter().enumerate().map(|(p, &c)| m[c][p].re).sum::<f32>() / even.len() as f32;
        let (mut sum, mut count) = (0f32, 0usize);
        for s in 0..symbols {
            for c in (0..k_ofdm).filter(|&c| is_pilot(s, c)) {
                sum += (y[s][c] - hs[s][c] * pilots[c]).norm_sqr();
                count += 1;
            }
        }
        let nv = sum / count as f32 / (1.0 - kept).max(0.1);
        let signal = hs.iter().flatten().map(|v| v.norm_sqr()).sum::<f32>() / (symbols * k_ofdm) as f32;
        let noise = (nv - self.distortion * signal).max(0.25 * nv);
        // The carriers hold the noise of K * FS / N Hz (derived: 2391 Hz).
        let snr_db = 10.0 * (signal / noise * (k_ofdm as f64 * FS / n as f64 / decarq_core::SNR_BW_HZ) as f32).log10();
        for s in 0..symbols {
            let h = &hs[s];
            // What the decisions leave: noise, estimate error and clip products.
            // The larger of this and the known noise goes into the soft bits.
            let data: Vec<usize> = (0..k_ofdm).filter(|&c| !is_pilot(s, c)).collect();
            let left = data.iter().map(|&c| (y[s][c] - h[c] * self.qam.nearest(y[s][c] / h[c])).norm_sqr()).sum::<f32>() / data.len() as f32;
            let gain = data.iter().map(|&c| h[c].norm_sqr()).sum::<f32>() / data.len() as f32;
            for &c in &data {
                let g = h[c].norm_sqr().max(1e-12);
                // The pilots hold the clip products too.
                let known = nv / g;
                self.qam.llr(y[s][c] / h[c], known.max(left / g.max(gain * 0.05)), out);
                // Equalised data symbols from all of the burst, for a display.
                cell += 1;
                if cell.is_multiple_of(stride) && points.len() < POINTS {
                    points.push(y[s][c] / h[c]);
                }
            }
            if out.len() >= nbits {
                break;
            }
        }
        snr_db
    }

    fn dfts_rx(&self, rx: &[C32], nbits: usize, nvar: f32, span_ms: f32, out: &mut Vec<f32>) {
        let groups = (nbits.div_ceil(self.qam.bits())).div_ceil(K_DFTS * (GROUP - 1)).max(1);
        let ks = carriers(K_DFTS);
        let m = smoother(&ks, &ks, span_ms, N);
        let pilot = chu(K_DFTS);
        let at = GROUP / 2;
        let est: Vec<Vec<C32>> = (0..groups)
            .map(|g| {
                let y = analyse(rx, g * GROUP + at, K_DFTS, N, CP);
                apply(&m, &y.iter().zip(&pilot).map(|(a, b)| a / b).collect::<Vec<_>>())
            })
            .collect();
        let nv = K_DFTS as f32 * nvar / N as f32;
        for s in (0..groups * GROUP).filter(|s| s % GROUP != at) {
            let g = s / GROUP;
            // The pilot symbols on the two sides of this symbol.
            let (a, b) = if s % GROUP < at { (g.saturating_sub(1), g) } else { (g, (g + 1).min(groups - 1)) };
            let w = if a == b { 0.0 } else { (s as f32 - (a * GROUP + at) as f32) / GROUP as f32 };
            let h: Vec<C32> = est[a].iter().zip(&est[b]).map(|(x, y)| x * (1.0 - w) + y * w).collect();
            let y = analyse(rx, s, K_DFTS, N, CP);
            self.equalise(&y, &h, nv, 0..K_DFTS, false, out);
            if out.len() >= nbits {
                break;
            }
        }
    }

    /// MMSE equaliser in the frequency domain, then back to points and to soft
    /// bits. `keep` selects the data points of the block.
    fn equalise(&self, y: &[C32], h: &[C32], nv: f32, keep: std::ops::Range<usize>, radix2: bool, out: &mut Vec<f32>) {
        let n = y.len();
        let mut gain = 0f32;
        let nv = nv + MODEL_ERROR * h.iter().map(|v| v.norm_sqr()).sum::<f32>() / n as f32;
        let mut x: Vec<C32> = y
            .iter()
            .zip(h)
            .map(|(&v, &hc)| {
                let w = hc.conj() / (hc.norm_sqr() * (1.0 + self.distortion) + nv);
                gain += (w * hc).re;
                w * v
            })
            .collect();
        let mu = (gain / n as f32).clamp(1e-6, 1.0 - 1e-6);
        let points = if radix2 {
            fft(&mut x, true);
            x.iter().map(|v| v / n as f32).collect()
        } else {
            dft(&x, true)
        };
        let pts: Vec<C32> = points[keep].iter().map(|p| p / mu).collect();
        let left = pts.iter().map(|&p| (p - self.qam.nearest(p)).norm_sqr()).sum::<f32>() / pts.len() as f32;
        let var = ((1.0 - mu) / mu).max(left);
        for &p in &pts {
            self.qam.llr(p, var, out);
        }
    }

    fn single_rx(&self, rx: &[C32], nbits: usize, nvar: f32, span_ms: f32, out: &mut Vec<f32>) {
        let blocks = (nbits.div_ceil(self.qam.bits())).div_ceil(BLOCK - UW).max(1);
        let sps = Profile::P2400.sps();
        let mf = pulse::matched(Profile::P2400, rx);
        let first = pulse::SPAN * sps;
        let y = |j: isize| -> C32 {
            let i = first as isize + j * sps as isize;
            if i < 0 { C32::ZERO } else { mf.get(i as usize).copied().unwrap_or(C32::ZERO) }
        };
        // Paths from 2 symbols before the timing point to `last` symbols after it.
        let last = ((span_ms * 2.0).ceil() as usize + 2).min(UW - 6);
        let lags: Vec<isize> = (-2..=last as isize).collect();
        let uw = chu(UW);
        // The symbols of the unique word that hold the unique word only.
        let rows: Vec<usize> = (last..UW - 2).collect();
        let a: Vec<Vec<Complex64>> = rows
            .iter()
            .map(|&n| {
                lags.iter()
                    .map(|&l| {
                        let v = uw[(n as isize - l) as usize];
                        Complex64::new(f64::from(v.re), f64::from(v.im))
                    })
                    .collect()
            })
            .collect();
        let eye: Vec<Vec<Complex64>> = (0..lags.len()).map(|i| (0..lags.len()).map(|j| Complex64::new(f64::from(u8::from(i == j)), 0.0)).collect()).collect();
        let m = fit(&a, &eye);
        let est: Vec<Vec<C32>> = (0..=blocks)
            .map(|u| apply(&m, &rows.iter().map(|&n| y((u * BLOCK + n) as isize)).collect::<Vec<_>>()))
            .collect();
        for b in 0..blocks {
            // The channel in the block: the mean of the unique words at its ends.
            let mut h = vec![C32::ZERO; BLOCK];
            for (i, &l) in lags.iter().enumerate() {
                h[l.rem_euclid(BLOCK as isize) as usize] = (est[b][i] + est[b + 1][i]) * 0.5;
            }
            fft(&mut h, false);
            let start = (b * BLOCK + UW) as isize - LEAD as isize;
            let mut block: Vec<C32> = (0..BLOCK as isize).map(|i| y(start + i)).collect();
            fft(&mut block, false);
            let scale = 1.0 / (BLOCK as f32).sqrt();
            block.iter_mut().for_each(|v| *v *= scale);
            // After the scale, a unit point gives unit power in each bin, and
            // the noise of a matched-filter sample has variance `nvar`.
            let mut pts = Vec::new();
            self.equalise_single(&block, &h, nvar, &mut pts);
            let data = &pts[LEAD..LEAD + BLOCK - UW];
            let left = data.iter().map(|p| (p.0 - self.qam.nearest(p.0)).norm_sqr()).sum::<f32>() / data.len() as f32;
            for p in data {
                self.qam.llr(p.0, p.1.max(left), out);
            }
            if out.len() >= nbits {
                break;
            }
        }
    }

    /// As [`Self::equalise`] for the single carrier: gives the points and their
    /// noise variance.
    fn equalise_single(&self, y: &[C32], h: &[C32], nv: f32, pts: &mut Vec<(C32, f32)>) {
        let n = y.len();
        let mut gain = 0f32;
        let nv = nv + MODEL_ERROR * h.iter().map(|v| v.norm_sqr()).sum::<f32>() / n as f32;
        let mut x: Vec<C32> = y
            .iter()
            .zip(h)
            .map(|(&v, &hc)| {
                let w = hc.conj() / (hc.norm_sqr() + nv);
                gain += (w * hc).re;
                w * v
            })
            .collect();
        let mu = (gain / n as f32).clamp(1e-6, 1.0 - 1e-6);
        fft(&mut x, true);
        let scale = 1.0 / (n as f32).sqrt();
        pts.extend(x.iter().map(|v| (v * scale / mu, (1.0 - mu) / mu)));
    }
}

#[cfg(test)]
mod tests {
    /// Power outside +-1500 Hz, relative to the total, dB.
    fn outside_db(x: &[C32]) -> f32 {
        let n = 4096;
        let (mut out, mut all) = (0f64, 0f64);
        for block in x.chunks_exact(n) {
            let mut y: Vec<C32> = block.iter().enumerate().map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())).collect();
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

    /// The OFDM signal has less than -50 dB of its power outside +-1500 Hz.
    /// Without the band filter the figure is near -22 dB (measured, printed here).
    #[test]
    fn the_ofdm_signal_stays_in_its_band() {
        for guard in Guard::ALL {
            let wave = Wave::new(Kind::Ofdm, Qam::Qam64, Some(4.0)).with_guard(guard);
            let mut rng = decarq_core::Rng::new(5);
            let bits: Vec<u8> = (0..60_000).map(|_| rng.bit()).collect();
            let raw = synth(&wave.ofdm_grids(&bits), wave.clip_db, guard.n(), guard.cp());
            let tx = wave.modulate(&bits);
            assert_eq!(raw.len(), tx.len());
            let crest = |x: &[C32]| 10.0 * (x.iter().map(|v| v.norm_sqr()).fold(0.0, f32::max) / decarq_core::power(x)).log10();
            println!("{}: outside: raw {:.1} dB, filtered {:.1} dB; crest: raw {:.1} dB, filtered {:.1} dB", guard.name(), outside_db(&raw), outside_db(&tx), crest(&raw), crest(&tx));
            assert!(outside_db(&tx) < -50.0, "{guard:?} {}", outside_db(&tx));
        }
    }

    /// Each guard option, with no noise, on two steady paths. The second path
    /// is at 60 % of the guard: the receiver window starts 0.5 ms early, so
    /// the short guard has 1.5 ms for the paths. The long guard also takes the 7 ms of the
    /// `nvis` channel, which the medium guard does not.
    #[test]
    fn each_guard_option_gives_the_bits_back_inside_its_guard() {
        let mut rng = Rng::new(6);
        let run = |guard: Guard, delay_ms: f32, bits: &[u8]| -> usize {
            let wave = Wave::new(Kind::Ofdm, Qam::Qam64, None).with_guard(guard);
            let mut rx = wave.modulate(bits);
            rx.extend(std::iter::repeat_n(C32::ZERO, 400));
            let d = (delay_ms * 12.0).round() as usize;
            for i in (d..rx.len()).rev() {
                let v = rx[i - d] * C32::new(0.3, -0.6);
                rx[i] += v;
            }
            let llr = wave.demodulate(&rx, bits.len(), 1e-4, delay_ms);
            bits.iter().zip(&llr).filter(|&(&b, &l)| (b == 0) != (l > 0.0)).count()
        };
        let bits: Vec<u8> = (0..6000).map(|_| rng.bit()).collect();
        for guard in Guard::ALL {
            assert_eq!(run(guard, 0.6 * guard.guard_ms(), &bits), 0, "{guard:?}");
        }
        assert_eq!(run(Guard::Long, 7.0, &bits), 0);
        assert!(run(Guard::Medium, 7.0, &bits) > 0);
    }

    use super::*;

    #[test]
    fn fft_and_back() {
        let mut rng = Rng::new(3);
        let x: Vec<C32> = (0..64).map(|_| rng.gauss()).collect();
        let mut y = x.clone();
        fft(&mut y, false);
        fft(&mut y, true);
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b / 64.0).norm() < 1e-4));
        let z = dft(&dft(&x[..48], false), true);
        assert!(x.iter().zip(&z).all(|(a, b)| (a - b).norm() < 1e-4));
    }

    #[test]
    fn qam_soft_bits_have_the_sign_of_the_bits() {
        let mut rng = Rng::new(4);
        for qam in [Qam::Qpsk, Qam::Psk8, Qam::Qam16, Qam::Qam32, Qam::Qam64, Qam::Qam256] {
            let mut power = 0.0;
            for _ in 0..2000 {
                let bits: Vec<u8> = (0..qam.bits()).map(|_| rng.bit()).collect();
                let p = qam.map(&bits);
                power += p.norm_sqr();
                let mut llr = Vec::new();
                qam.llr(p, 0.01, &mut llr);
                assert!(bits.iter().zip(&llr).all(|(&b, &l)| (b == 0) == (l > 0.0)), "{qam:?}");
            }
            assert!((power / 2000.0 - 1.0).abs() < 0.05, "{qam:?} {power}");
        }
    }

    /// Each candidate, with no noise: one path, then two paths 2 ms apart.
    #[test]
    fn each_candidate_gives_the_bits_back_on_two_steady_paths() {
        let mut rng = Rng::new(5);
        for kind in [Kind::Ofdm, Kind::DftS, Kind::Single] {
            for qam in [Qam::Qpsk, Qam::Qam64] {
                let wave = Wave::new(kind, qam, None);
                let bits: Vec<u8> = (0..1200).map(|_| rng.bit()).collect();
                let tx = wave.modulate(&bits);
                for echo in [false, true] {
                    let mut rx = tx.clone();
                    rx.extend(std::iter::repeat_n(C32::ZERO, 400));
                    if echo {
                        for i in (24..rx.len()).rev() {
                            let v = rx[i - 24] * C32::new(0.3, -0.6);
                            rx[i] += v;
                        }
                    }
                    let llr = wave.demodulate(&rx, bits.len(), 1e-4, if echo { 2.0 } else { 0.0 });
                    let wrong = bits.iter().zip(&llr).filter(|&(&b, &l)| (b == 0) != (l > 0.0)).count();
                    assert_eq!(wrong, 0, "{kind:?} {qam:?} echo {echo}");
                }
            }
        }
    }
}
