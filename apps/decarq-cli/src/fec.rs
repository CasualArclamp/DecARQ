//! `decarq fec`: the code candidates against the finite-length bound, on BPSK
//! with white noise. The figure is the Eb/N0 for a frame error rate of 1 %.

use decarq_core::Rng;
use decarq_fec::ldpc::{KB, Ldpc};
use decarq_fec::polar::Polar;
use decarq_fec::bound;
use std::sync::atomic::{AtomicUsize, Ordering};

const TARGET: f64 = 0.01;

/// Frame error rate of `trial(seed, sigma)` (true = error), on all CPU cores.
/// Stops at 40 errors or `max` frames.
fn fer(trial: &(dyn Fn(u64, f32) -> bool + Sync), rate: f64, ebn0_db: f64, max: usize) -> f64 {
    let sigma = (1.0 / (2.0 * rate * 10f64.powf(ebn0_db / 10.0))).sqrt() as f32;
    let (frames, errors) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            s.spawn(|| {
                loop {
                    let f = frames.fetch_add(1, Ordering::Relaxed);
                    if f >= max || errors.load(Ordering::Relaxed) >= 40 {
                        frames.fetch_sub(1, Ordering::Relaxed);
                        break;
                    }
                    if trial(f as u64 + 1, sigma) {
                        errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    errors.load(Ordering::Relaxed) as f64 / frames.load(Ordering::Relaxed).max(1) as f64
}

/// Eb/N0 at which the frame error rate crosses 1 %: steps of 0.25 dB up from
/// `start`, then a straight line in log(FER) between the last two points.
fn threshold(trial: &(dyn Fn(u64, f32) -> bool + Sync), rate: f64, start: f64, max: usize) -> f64 {
    let mut prev: Option<(f64, f64)> = None;
    let mut db = (start * 4.0).floor() / 4.0;
    loop {
        let f = fer(trial, rate, db, max);
        if f <= TARGET {
            return match prev {
                Some((pdb, pf)) if f > 0.0 => pdb + 0.25 * (pf.ln() - TARGET.ln()) / (pf.ln() - f.ln()),
                _ => db,
            };
        }
        prev = Some((db, f));
        db += 0.25;
        if db > start + 12.0 {
            return f64::NAN;
        }
    }
}

/// Code bits with noise, as soft bits.
fn channel(cw: &[u8], sigma: f32, rng: &mut Rng) -> Vec<f32> {
    cw.iter()
        .map(|&b| 2.0 * ((1.0 - 2.0 * f32::from(b)) + sigma * rng.gauss().re * std::f32::consts::SQRT_2) / (sigma * sigma))
        .collect()
}

pub fn compare(max_k: usize, only_rate: Option<usize>) {
    println!("Eb/N0 in dB for a frame error rate of 1 %, BPSK, white noise. k includes a CRC-16.");
    println!("| Rate | k | n | Bound | Polar, list 8 | Polar, list 32 | LDPC, 50 iterations |");
    println!("|---|---|---|---|---|---|---|");
    for inv in [2usize, 4].into_iter().filter(|r| only_rate.is_none_or(|o| o == *r)) {
        for z in [4usize, 8, 16, 32, 64, 256] {
            let (k, n) = (KB * z, KB * z * inv);
            if k > max_k {
                continue;
            }
            let rate = 1.0 / inv as f64;
            let limit = bound::ebn0_db(n, k, TARGET);
            let max = if n <= 1024 { 3000 } else if n <= 4096 { 1500 } else { 400 };

            let polar = Polar::new(n, k, limit + 10.0 * rate.log10() + 1.0);
            let polar_trial = |list: usize| {
                let polar = &polar;
                move |seed: u64, sigma: f32| {
                    let mut rng = Rng::new(seed);
                    let payload: Vec<u8> = (0..polar.payload()).map(|_| rng.bit()).collect();
                    let llr = channel(&polar.encode(&payload), sigma, &mut rng);
                    polar.decode(&llr, list).as_deref() != Some(&payload[..])
                }
            };
            let p8 = if n <= 4096 { threshold(&polar_trial(8), rate, limit, max) } else { f64::NAN };
            let p32 = if n <= 1024 { threshold(&polar_trial(32), rate, limit, max) } else { f64::NAN };

            let ldpc = Ldpc::new(z);
            let ldpc_trial = |seed: u64, sigma: f32| {
                let mut rng = Rng::new(seed);
                let info: Vec<u8> = (0..ldpc.k()).map(|_| rng.bit()).collect();
                let llr = channel(&ldpc.encode(&info)[..n], sigma, &mut rng);
                ldpc.decode(&llr, 50).0 != info
            };
            let l = threshold(&ldpc_trial, rate, limit, max);
            let cell = |v: f64| if v.is_nan() { "-".to_string() } else { format!("{v:.2} (+{:.2})", v - limit) };
            println!("| 1/{inv} | {k} | {n} | {limit:.2} | {} | {} | {} |", cell(p8), cell(p32), cell(l));
        }
    }
}
