//! `decarq fec`: the code candidates against the finite-length bound, on BPSK
//! with white noise. The figure is the Eb/N0 for a frame error rate of 1 %.

use decarq_core::Rng;
use decarq_fec::ldpc::{Algo, KB, Ldpc};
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
    println!("| Rate | k | n | Bound | Polar, list 8 | Polar, list 32 | LDPC, min-sum | LDPC, sum-product |");
    println!("|---|---|---|---|---|---|---|---|");
    for inv in [2usize, 4].into_iter().filter(|r| only_rate.is_none_or(|o| o == *r)) {
        for z in [4usize, 8, 16, 32, 64, 256] {
            let (k, n) = (KB * z, KB * z * inv);
            if k > max_k {
                continue;
            }
            let rate = 1.0 / inv as f64;
            let limit = bound::ebn0_db(n, k, TARGET);
            let max = if n <= 1024 { 3000 } else if n <= 4096 { 1500 } else { 400 };

            let polar = Polar::new(n, k, 16, limit + 10.0 * rate.log10() + 1.0);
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
            let ldpc_trial = |algo: Algo| {
                let ldpc = &ldpc;
                move |seed: u64, sigma: f32| {
                    let mut rng = Rng::new(seed);
                    let info: Vec<u8> = (0..ldpc.k()).map(|_| rng.bit()).collect();
                    let llr = channel(&ldpc.encode(&info)[..n], sigma, &mut rng);
                    ldpc.decode(&llr, 50, algo).0 != info
                }
            };
            let lm = threshold(&ldpc_trial(Algo::MinSum), rate, limit, max);
            let ls = threshold(&ldpc_trial(Algo::SumProduct), rate, limit, max);
            let cell = |v: f64| if v.is_nan() { "-".to_string() } else { format!("{v:.2} ({:+.2})", v - limit) };
            println!("| 1/{inv} | {k} | {n} | {limit:.2} | {} | {} | {} | {} |", cell(p8), cell(p32), cell(lm), cell(ls));
        }
    }
}

/// `decarq ldpc-search`: grow the base matrix row by row and print it.
pub fn search(punct: usize, tries: usize, seed: u64, ext: usize) {
    use decarq_fec::design;
    use decarq_fec::ldpc::CORE;
    // The core: each column in 3 of the 4 rows; a column that is not sent in all 4.
    let core: Vec<Vec<usize>> =
        (0..CORE).map(|i| (0..KB).filter(|&j| j < punct || i % CORE != j % CORE).collect()).collect();
    let found = design::search(core, KB, punct, ext, tries, seed);
    println!("row  rate   threshold  limit   gap    information columns");
    let mut gaps = Vec::new();
    for (i, row) in found.rows.iter().enumerate() {
        if i + 1 < CORE {
            continue;
        }
        let rate = KB as f64 / (KB - punct + i + 1) as f64;
        let (t, l) = (found.thresholds[i], design::limit(rate));
        gaps.push(t - l);
        println!("{i:3}  {rate:.3}  {t:9.2}  {l:5.2}  {:5.2}  {row:?}", t - l);
    }
    println!("mean gap {:.3} dB, worst {:.3} dB", gaps.iter().sum::<f64>() / gaps.len() as f64, gaps.iter().cloned().fold(0.0, f64::max));
    println!("{:?}", &found.rows[CORE..]);
}

/// `decarq ldpc-curve`: frame errors and the size of the errors, for a diagnosis.
pub fn curve(z: usize, inv: usize, from: f64, frames: u64) {
    let ldpc = Ldpc::new(z);
    let n = KB * z * inv;
    let rate = 1.0 / inv as f64;
    println!("k {} n {n}", ldpc.k());
    println!("Eb/N0  frame errors  mean wrong bits  smallest  largest");
    for step in 0..8 {
        let db = from + 0.5 * f64::from(step);
        let sigma = (1.0 / (2.0 * rate * 10f64.powf(db / 10.0))).sqrt() as f32;
        let wrong: Vec<usize> = (1..=frames)
            .map(|seed| {
                let mut rng = Rng::new(seed);
                let info: Vec<u8> = (0..ldpc.k()).map(|_| rng.bit()).collect();
                let llr = channel(&ldpc.encode(&info)[..n], sigma, &mut rng);
                let (out, ok) = ldpc.decode(&llr, 50, Algo::SumProduct);
                let bad: Vec<(usize, usize)> = (0..info.len()).filter(|&i| out[i] != info[i]).map(|i| (i / z, i % z)).collect();
                if !bad.is_empty() && bad.len() < 14 && db >= 2.0 {
                    println!("  checks hold: {ok}; wrong (column, index): {bad:?}");
                }
                bad.len()
            })
            .filter(|&w| w > 0)
            .collect();
        println!(
            "{db:5.1}  {:12}  {:15.1}  {:8}  {:7}",
            wrong.len(),
            wrong.iter().sum::<usize>() as f64 / wrong.len().max(1) as f64,
            wrong.iter().min().unwrap_or(&0),
            wrong.iter().max().unwrap_or(&0)
        );
    }
}
