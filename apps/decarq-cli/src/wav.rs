//! A recording of the simulated link: complex baseband at 12 kHz to audio at
//! 48 kHz, as an SSB receiver with a 2.8 kHz filter gives it.

use decarq_core::C32;
use std::f64::consts::TAU;
use std::io::Write;

const UP: usize = 4;
const RATE: u32 = 48_000;
/// Audio frequency of the middle of the signal.
const CENTRE_HZ: f64 = 1500.0;
/// Half width of the receiver filter.
const HALF_WIDTH_HZ: f64 = 1400.0;

/// Low-pass filter at 48 kHz (windowed sinc, Blackman), gain `UP`.
fn taps() -> Vec<f32> {
    let n = 255usize;
    let fc = HALF_WIDTH_HZ / f64::from(RATE);
    let mid = (n - 1) as f64 / 2.0;
    (0..n)
        .map(|i| {
            let t = i as f64 - mid;
            let sinc = if t == 0.0 { 2.0 * fc } else { (TAU * fc * t).sin() / (std::f64::consts::PI * t) };
            let w = 0.42 - 0.5 * (TAU * i as f64 / (n - 1) as f64).cos() + 0.08 * (2.0 * TAU * i as f64 / (n - 1) as f64).cos();
            (sinc * w * UP as f64) as f32
        })
        .collect()
}

pub fn write(path: &str, x: &[C32]) -> std::io::Result<()> {
    let h = taps();
    let mut audio = Vec::with_capacity(x.len() * UP);
    for n in 0..x.len() * UP {
        // Output sample n: the taps that meet an input sample (n - k is a multiple of UP).
        let mut acc = C32::ZERO;
        let mut k = n % UP;
        while k < h.len() && k <= n {
            acc += x[(n - k) / UP] * h[k];
            k += UP;
        }
        let ph = TAU * CENTRE_HZ * n as f64 / f64::from(RATE);
        audio.push(acc.re * ph.cos() as f32 - acc.im * ph.sin() as f32);
    }
    // Level: the loudest 0.1 % of samples can clip, as with a receiver AGC that
    // is set for the mean.
    let mut mags: Vec<f32> = audio.iter().map(|v| v.abs()).collect();
    mags.sort_by(f32::total_cmp);
    let top = mags[(mags.len() * 999 / 1000).min(mags.len() - 1)].max(1e-9);
    let scale = 0.7 * 32767.0 / top;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let bytes = (audio.len() * 2) as u32;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + bytes).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&RATE.to_le_bytes())?;
    f.write_all(&(RATE * 2).to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&bytes.to_le_bytes())?;
    for v in audio {
        f.write_all(&((v * scale).clamp(-32767.0, 32767.0) as i16).to_le_bytes())?;
    }
    Ok(())
}
