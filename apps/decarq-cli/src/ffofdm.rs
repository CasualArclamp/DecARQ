//! `decarq ffofdm`: OFDM with short symbols for a channel that changes fast
//! (Arclamp: "is there something better than MFSK for flutter"). A measurement
//! only; no level of the link uses it.
//!
//! Three receivers:
//!
//! - **Differential in frequency:** each carrier carries the phase step from
//!   the carrier below it, QPSK. The receiver needs no channel estimate: it
//!   uses only that the channel is about the same on two carriers next to each
//!   other, in the same symbol.
//! - **Differential in time** (Arclamp: "measure D-OFDM"): each carrier carries
//!   the phase step from the same carrier in the symbol before, QPSK. The
//!   first symbol is a reference. The receiver uses only that the channel is
//!   about the same in two symbols, so the guard can be as long as the delay
//!   span, but the symbol must be short against the fade time.
//! - **Coherent with pilots:** QPSK, a pilot on each third carrier, which moves
//!   by one carrier each symbol. The receiver interpolates the pilots in
//!   frequency, then smooths over three symbols in time.
//!
//! The figure is the SNR for 10 % frame errors with one long LDPC frame in a
//! burst, as in `decarq mfsk`, with the burst timing given.

use decarq_chan::{Channel, Model, Noise};
use decarq_core::{C32, FS, Rng, power};
use decarq_fec::frame::{Frame, FrameType};
use decarq_phy::fast::{band_filter, fft};

#[derive(Clone, Copy)]
struct Shape {
    /// FFT length and guard, samples at 12 kHz.
    n: usize,
    cp: usize,
    /// Carriers -half..=half.
    half: isize,
    differential: bool,
    /// Differential in time, not in frequency.
    time: bool,
}

impl Shape {
    fn carriers(&self) -> usize {
        (2 * self.half + 1) as usize
    }

    fn is_pilot(&self, s: usize, j: usize) -> bool {
        !self.differential && (j + s).is_multiple_of(3)
    }

    /// Data cells of symbol `s`.
    fn cells(&self, s: usize) -> usize {
        if self.differential && self.time {
            if s == 0 { 0 } else { self.carriers() }
        } else if self.differential { self.carriers() - 1 } else { (0..self.carriers()).filter(|&j| !self.is_pilot(s, j)).count() }
    }

    fn bin(&self, j: usize) -> usize {
        (j as isize - self.half).rem_euclid(self.n as isize) as usize
    }

    fn symbols_for(&self, nbits: usize) -> usize {
        let mut cells = 0;
        let mut s = 0;
        while 2 * cells < nbits {
            cells += self.cells(s);
            s += 1;
        }
        s
    }

    fn name(&self) -> String {
        format!(
            "{} n{} ({:.0} Hz, {:.1}+{:.1} ms)",
            if self.differential && self.time { "DQPSK-t " } else if self.differential { "DQPSK-f " } else { "QPSK+pil" },
            self.n,
            FS / self.n as f64,
            self.n as f64 / FS * 1e3,
            self.cp as f64 / FS * 1e3
        )
    }

    fn qpsk(b0: u8, b1: u8) -> C32 {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        C32::new(if b0 == 0 { h } else { -h }, if b1 == 0 { h } else { -h })
    }

    fn modulate(&self, bits: &[u8]) -> Vec<C32> {
        let symbols = self.symbols_for(bits.len());
        let mut it = bits.iter().copied().chain(std::iter::repeat(0));
        let mut out = Vec::new();
        // Differential in time: the cells of the symbol before. The reference
        // symbol has fixed random QPSK cells, for a low crest factor.
        let mut refs = Rng::new(0x71ED);
        let mut last: Vec<C32> = (0..self.carriers()).map(|_| Self::qpsk(refs.bit(), refs.bit())).collect();
        for s in 0..symbols {
            let mut x = vec![C32::ZERO; self.n];
            let mut prev = C32::new(1.0, 0.0);
            for j in 0..self.carriers() {
                let v = if self.differential && self.time {
                    if s > 0 {
                        // The step has the points 0, 90, 180 and 270 degrees.
                        last[j] *= Self::qpsk(it.next().unwrap(), it.next().unwrap()) * C32::from_polar(1.0, -std::f32::consts::FRAC_PI_4);
                    }
                    last[j]
                } else if self.differential {
                    if j > 0 {
                        prev *= Self::qpsk(it.next().unwrap(), it.next().unwrap());
                    }
                    prev
                } else if self.is_pilot(s, j) {
                    C32::new(1.0, 0.0)
                } else {
                    Self::qpsk(it.next().unwrap(), it.next().unwrap())
                };
                x[self.bin(j)] = v;
            }
            fft(&mut x, true);
            // The guard can be longer than the symbol: the samples repeat.
            out.extend((0..self.n + self.cp).map(|t| x[(t + self.n * self.cp.div_ceil(self.n) - self.cp) % self.n]));
        }
        out
    }

    /// Soft bits. `rx[0]` is the first sample of the burst on the first path.
    fn demodulate(&self, rx: &[C32], nbits: usize) -> Vec<f32> {
        let symbols = self.symbols_for(nbits);
        let len = self.n + self.cp;
        // The FFT window starts a quarter of the guard early.
        let adv = self.cp / 4;
        let grids: Vec<Vec<C32>> = (0..symbols)
            .map(|s| {
                let start = s * len + self.cp - adv;
                let mut x: Vec<C32> = (0..self.n).map(|i| rx.get(start + i).copied().unwrap_or(C32::ZERO)).collect();
                fft(&mut x, false);
                // Undo the early window: a phase slope over the carriers.
                (0..self.carriers())
                    .map(|j| {
                        let k = j as f32 - self.half as f32;
                        let a = std::f32::consts::TAU * k * adv as f32 / self.n as f32;
                        x[self.bin(j)] * C32::new(a.cos(), a.sin())
                    })
                    .collect()
            })
            .collect();
        let mut out = Vec::with_capacity(nbits);
        if self.differential {
            let quarter = C32::from_polar(1.0, std::f32::consts::FRAC_PI_4);
            let mut d: Vec<Vec<C32>> = if self.time {
                grids.windows(2).map(|w| w[1].iter().zip(&w[0]).map(|(a, b)| a * b.conj() * quarter).collect()).collect()
            } else {
                grids.iter().map(|g| (1..g.len()).map(|j| g[j] * g[j - 1].conj()).collect()).collect()
            };
            // A timing error turns each step by the same angle. The fourth
            // power removes the QPSK data; the mean of it gives 4 times the
            // angle, plus the 180 degrees of the 45-degree points.
            let m: C32 = d.iter().flatten().map(|v| {
                let v2 = v * v;
                v2 * v2 / v.norm_sqr().max(1e-30)
            }).sum();
            let turn = (-m).arg() / 4.0;
            let fix = C32::new(turn.cos(), -turn.sin());
            d.iter_mut().flatten().for_each(|v| *v *= fix);
            // Noise of a product: from the spread of the points about the
            // nearest QPSK point, at the mean amplitude.
            // A product d = (s + n1)(r + n2)* has the noise s n2* + n1 r*,
            // of variance 2 A^2 sigma^2, with A^2 the mean of |d|. The
            // previous carrier is the reference, with the noise 2 sigma^2 in
            // all: the soft bit is 2 sqrt(2) Re(d) A^2 / var(d) (derived).
            let (mut err, mut amp, mut count) = (0f64, 0f64, 0f64);
            for v in d.iter().flatten() {
                let q = C32::new(v.re.signum(), v.im.signum()) * (v.norm() * std::f32::consts::FRAC_1_SQRT_2);
                err += f64::from((v - q).norm_sqr());
                amp += f64::from(v.norm());
                count += 1.0;
            }
            let k = (2.0 * std::f64::consts::SQRT_2 * (amp / count) / (err / count).max(1e-30)) as f32;
            for v in d.iter().flatten() {
                out.push(k * v.re);
                out.push(k * v.im);
            }
        } else {
            // Least squares at the pilots, linear in frequency.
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
                        .map(|j| {
                            let a = raw[s.saturating_sub(1)][j];
                            let c = raw[(s + 1).min(symbols - 1)][j];
                            a * 0.25 + raw[s][j] * 0.5 + c * 0.25
                        })
                        .collect()
                })
                .collect();
            let mut var = 0f64;
            let mut count = 0f64;
            for (s, g) in grids.iter().enumerate() {
                for j in 0..self.carriers() {
                    if !self.is_pilot(s, j) {
                        let z = g[j] * h[s][j].conj() / h[s][j].norm_sqr().max(1e-30);
                        let q = C32::new(z.re.signum(), z.im.signum()) * std::f32::consts::FRAC_1_SQRT_2;
                        var += f64::from((g[j] - h[s][j] * q).norm_sqr());
                        count += 1.0;
                    }
                }
            }
            let var = (var / count).max(1e-30) as f32;
            for (s, g) in grids.iter().enumerate() {
                for j in 0..self.carriers() {
                    if !self.is_pilot(s, j) {
                        let z = g[j] * h[s][j].conj();
                        out.push(2.0 * std::f32::consts::SQRT_2 * z.re / var);
                        out.push(2.0 * std::f32::consts::SQRT_2 * z.im / var);
                    }
                }
            }
        }
        out.truncate(nbits);
        out
    }

    /// Payload bits each second of the data part.
    fn rate(&self, ty: FrameType, nbits: usize) -> f64 {
        (ty.payload_bytes() * 8) as f64 / (self.symbols_for(nbits) * (self.n + self.cp)) as f64 * FS
    }
}

fn shuffle(n: usize) -> Vec<usize> {
    let mut rng = Rng::new(0xFF0F + n as u64);
    let mut p: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        p.swap(i, (rng.next_u64() >> 20) as usize % (i + 1));
    }
    p
}

pub fn run(model: &Model, frames: usize, narrow: bool) {
    let sh = |n: usize, cp: usize, half: isize, differential: bool, time: bool| Shape { n, cp, half, differential, time };
    let wide = vec![
        (sh(64, 16, 6, false, false), 2048),
        (sh(64, 16, 6, true, false), 2048),
        (sh(64, 16, 6, true, true), 2048),
        (sh(64, 48, 6, true, true), 2048),
        (sh(64, 48, 6, true, true), 4096),
        (sh(64, 72, 6, true, true), 2048),
        (sh(64, 96, 6, true, true), 2048),
        (sh(32, 48, 3, true, true), 2048),
        (sh(32, 16, 3, true, true), 2048),
        (sh(128, 48, 12, true, true), 2048),
        (sh(128, 96, 12, true, true), 2048),
    ];
    // Candidates for the 500 profile.
    let thin = vec![
        (sh(128, 16, 2, false, false), 2048),
        (sh(128, 16, 2, true, true), 2048),
        (sh(128, 48, 2, true, true), 2048),
        (sh(128, 48, 2, true, true), 4096),
        (sh(128, 72, 2, true, true), 2048),
        (sh(128, 96, 2, true, true), 2048),
        (sh(64, 16, 1, true, true), 2048),
        (sh(64, 48, 1, true, true), 2048),
        (sh(64, 96, 1, true, true), 2048),
        (sh(256, 48, 4, true, true), 2048),
    ];
    let shapes = if narrow { thin } else { wide };
    let band_filter = if narrow { decarq_phy::fast::band_filter_narrow } else { band_filter };
    let ty = FrameType::Long;
    println!("{}, {frames} frames for each point", model.name);
    println!("receiver                       rate  bit/s  SNR for 10 % dB  points (SNR:FER)");
    let rows: Vec<String> = std::thread::scope(|sc| {
        let handles: Vec<_> = shapes
            .iter()
            .map(|&(shape, n)| {
                sc.spawn(move || {
                    let frame = Frame::new(ty, n);
                    let order = shuffle(n);
                    let fer = |snr_db: f32| -> f64 {
                        let bad = (0..frames)
                            .filter(|&f| {
                                let mut rng = Rng::new(500 + f as u64);
                                let payload: Vec<u8> = (0..ty.payload_bytes()).map(|_| (rng.next_u64() >> 30) as u8).collect();
                                let code = frame.encode(&payload);
                                let bits: Vec<u8> = order.iter().map(|&j| code[j]).collect();
                                let mut tx = band_filter(&shape.modulate(&bits));
                                let p = power(&tx);
                                tx.extend(std::iter::repeat_n(C32::ZERO, 1200));
                                let mut chan = Channel::new(model, 9000 + f as u64);
                                chan.skip((Rng::new(f as u64 + 5).unit() * 2e6) as usize);
                                let mut rx = chan.process(&tx);
                                Noise::new(19 * f as u64 + (snr_db * 10.0) as i64 as u64, p, snr_db).add(&mut rx);
                                // The band filter has no delay: its taps are centred.
                                let llr = shape.demodulate(&rx[chan.latency()..], n);
                                let mut plain = vec![0f32; n];
                                order.iter().zip(&llr).for_each(|(&j, &v)| plain[j] = v);
                                frame.decode(&plain).as_ref() != Some(&payload)
                            })
                            .count();
                        bad as f64 / frames as f64
                    };
                    // Crest factor: the 99.9 % point of |x|^2 over the mean.
                    let crest = {
                        let mut rng = Rng::new(1);
                        let bits: Vec<u8> = (0..20 * n).map(|_| (rng.next_u64() >> 40) as u8 & 1).collect();
                        let tx = band_filter(&shape.modulate(&bits));
                        let mut p: Vec<f32> = tx.iter().map(|z| z.norm_sqr()).collect();
                        let mean = p.iter().sum::<f32>() / p.len() as f32;
                        p.sort_by(f32::total_cmp);
                        10.0 * (p[p.len() * 999 / 1000] / mean).log10()
                    };
                    let mut points: Vec<(f32, f64)> = Vec::new();
                    let mut snr = -6.0;
                    while snr <= 30.0 {
                        points.push((snr, fer(snr)));
                        if points.last().unwrap().1 < 0.02 {
                            break;
                        }
                        snr += 2.0;
                    }
                    let at = points.windows(2).find(|w| w[0].1 > 0.1 && w[1].1 <= 0.1).map(|w| {
                        f64::from(w[0].0) + (w[0].1 - 0.1) / (w[0].1 - w[1].1) * f64::from(w[1].0 - w[0].0)
                    });
                    let pts: Vec<String> = points.iter().map(|p| format!("{:.0}:{:.2}", p.0, p.1)).collect();
                    format!(
                        "{}  {:4.2}  {:5.0}  crest {crest:4.1} dB  {:>15}  {}",
                        shape.name(),
                        ty.k() as f64 / n as f64,
                        shape.rate(ty, n),
                        at.map_or("-".into(), |v| format!("{v:.1}")),
                        pts.join(" ")
                    )
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    rows.iter().for_each(|r| println!("{r}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With no noise, both receivers give each bit back, through the band
    /// filter.
    #[test]
    fn the_bits_come_back_with_no_noise() {
        for (differential, time) in [(true, false), (true, true), (false, false)] {
            let s = Shape { n: 64, cp: 16, half: 6, differential, time };
            let mut rng = Rng::new(3);
            let bits: Vec<u8> = (0..2048).map(|_| (rng.next_u64() >> 40) as u8 & 1).collect();
            let llr = s.demodulate(&band_filter(&s.modulate(&bits)), bits.len());
            assert!(bits.iter().zip(&llr).all(|(b, l)| (*b == 0) == (*l > 0.0)), "{differential} {time}");
        }
    }
}
