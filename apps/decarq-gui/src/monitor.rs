//! Audio output: the monitor (what the local station hears, on the speakers)
//! and the transmit audio to the radio.
//!
//! The engine gives 12 kHz complex baseband. The monitor makes 48 kHz audio
//! with the centre at 1500 Hz, as a radio gives it, and plays it.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use decarq_core::C32;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const UP: usize = 4;
const RATE: f64 = 48_000.0;
const CENTRE_HZ: f64 = 1500.0;
/// The monitor gain at the top of the volume slider.
pub const MONITOR_TOP: f32 = 0.25;

/// The most audio that waits for the speakers. More than this is dropped:
/// the clock of the simulation can be faster than real time.
const MONITOR_QUEUE: usize = 24_000;
/// The transmit queue holds the longest burst (6.6 s) with a margin.
const RADIO_QUEUE: usize = 480_000;

/// Shared between the engine (writes), the window (controls) and the sound
/// callback (reads).
pub struct Shared {
    queue: Mutex<VecDeque<f32>>,
    pub on: AtomicBool,
    volume: AtomicU32,
    max_queue: usize,
}

impl Shared {
    pub fn new() -> Arc<Shared> {
        Arc::new(Shared { queue: Mutex::new(VecDeque::new()), on: AtomicBool::new(false), volume: AtomicU32::new((0.3 * MONITOR_TOP).to_bits()), max_queue: MONITOR_QUEUE })
    }

    /// The output to the radio: always on, `drive` from 0 to 1.
    pub fn radio(drive: f32) -> Arc<Shared> {
        Arc::new(Shared { queue: Mutex::new(VecDeque::new()), on: AtomicBool::new(true), volume: AtomicU32::new(drive.to_bits()), max_queue: RADIO_QUEUE })
    }

    #[cfg(test)]
    pub fn drain_for_test(&self) -> Vec<f32> {
        self.queue.lock().unwrap().drain(..).collect()
    }

    /// Samples that wait for the sound card.
    pub fn queued(&self) -> usize {
        self.queue.lock().unwrap().len()
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }

    pub fn set_volume(&self, v: f32) {
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// The engine side: baseband in, audio into the queue.
pub struct Feed {
    shared: Arc<Shared>,
    taps: Vec<f32>,
    /// The last baseband samples, for the interpolation filter.
    past: VecDeque<C32>,
    n: u64,
}

impl Feed {
    pub fn new(shared: Arc<Shared>) -> Feed {
        // Low-pass for the interpolation by 4: a windowed sinc with the cut at
        // 3 kHz, between the signal (to 1.4 kHz) and its first image (10.6 kHz).
        let len = 16 * UP + 1;
        let mid = (len / 2) as f32;
        let taps = (0..len)
            .map(|i| {
                let t = i as f32 - mid;
                let x = std::f32::consts::PI * t * 6000.0 / RATE as f32;
                let sinc = if t == 0.0 { 1.0 } else { x.sin() / x };
                let window = 0.5 + 0.5 * (std::f32::consts::PI * t / (mid + 1.0)).cos();
                sinc * window * 6000.0 / RATE as f32 * UP as f32
            })
            .collect();
        Feed { shared, taps, past: std::iter::repeat_n(C32::ZERO, 17).collect(), n: 0 }
    }

    /// `scale` brings the signal to about 0.25 of full scale.
    pub fn push(&mut self, x: &[C32], scale: f32) {
        if !self.shared.on.load(Ordering::Relaxed) {
            return;
        }
        let mut audio = Vec::with_capacity(x.len() * UP);
        for &v in x {
            self.past.pop_front();
            self.past.push_back(v);
            for phase in 0..UP {
                // Output sample: the taps that meet an input sample.
                let mut acc = C32::ZERO;
                for (j, s) in self.past.iter().rev().enumerate() {
                    if let Some(&h) = self.taps.get(phase + j * UP) {
                        acc += s * h;
                    }
                }
                let ph = std::f64::consts::TAU * CENTRE_HZ * self.n as f64 / RATE;
                audio.push((acc.re * ph.cos() as f32 - acc.im * ph.sin() as f32) * scale);
                self.n += 1;
            }
        }
        let mut q = self.shared.queue.lock().unwrap();
        if q.len() + audio.len() <= self.shared.max_queue {
            q.extend(audio);
        }
    }
}

/// Opens an output device by name, or the default speakers. The stream plays
/// while the value lives.
pub fn open(shared: Arc<Shared>, device: Option<&str>) -> Result<(cpal::Stream, String), String> {
    let host = cpal::default_host();
    let device = match device {
        Some(name) => host
            .output_devices()
            .map_err(|e| e.to_string())?
            .find(|d| d.to_string().eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("no output device named {name:?}"))?,
        None => host.default_output_device().ok_or("no default output device")?,
    };
    let name = device.to_string();
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("{name}: sample format {:?} is not supported", config.sample_format()));
    }
    let channels = config.channels() as usize;
    let step = RATE / f64::from(config.sample_rate());
    let mut pending: Vec<f32> = Vec::new();
    let mut pos = 0.0f64;
    let stream = device
        .build_output_stream(
            config.config(),
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let frames = out.len() / channels;
                let needed = (pos + step * frames as f64).ceil() as usize + 2;
                if pending.len() < needed {
                    let mut q = shared.queue.lock().unwrap();
                    let take = (needed - pending.len()).min(q.len());
                    pending.extend(q.drain(..take));
                }
                let volume = if shared.on.load(Ordering::Relaxed) { shared.volume() } else { 0.0 };
                for frame in out.chunks_mut(channels) {
                    let i = pos as usize;
                    let sample = if i + 1 < pending.len() {
                        let frac = (pos - i as f64) as f32;
                        pending[i] * (1.0 - frac) + pending[i + 1] * frac
                    } else {
                        0.0
                    };
                    frame.fill((sample * volume).clamp(-1.0, 1.0));
                    pos += step;
                }
                // With nothing left to play, the position starts again at
                // zero. If it did not, the silence would count as played
                // audio, and the start of the next burst would be lost.
                if pos as usize + 1 >= pending.len() {
                    pending.clear();
                    pos = 0.0;
                } else {
                    let used = pos as usize;
                    pending.drain(..used);
                    pos -= used as f64;
                }
            },
            |e| eprintln!("audio output error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A baseband tone at +300 Hz comes out at 1800 Hz with its level kept,
    /// and the first image (12 000 - 1800 Hz) is more than 40 dB down.
    #[test]
    fn the_monitor_moves_a_tone_to_audio() {
        let shared = Shared::new();
        shared.on.store(true, Ordering::Relaxed);
        let mut feed = Feed::new(shared.clone());
        let x: Vec<C32> = (0..4000).map(|n| C32::from_polar(1.0, std::f32::consts::TAU * 300.0 * n as f32 / 12_000.0)).collect();
        feed.push(&x, 1.0);
        let audio: Vec<f32> = shared.queue.lock().unwrap().iter().copied().collect();
        assert_eq!(audio.len(), 16_000);
        let tone = |hz: f64| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (n, &v) in audio.iter().enumerate().skip(400) {
                let ph = std::f64::consts::TAU * hz * n as f64 / RATE;
                re += f64::from(v) * ph.cos();
                im += f64::from(v) * ph.sin();
            }
            2.0 * (re * re + im * im).sqrt() / (audio.len() - 400) as f64
        };
        assert!((tone(1800.0) - 1.0).abs() < 0.05, "level {}", tone(1800.0));
        assert!(tone(10_200.0) < 0.01, "image {}", tone(10_200.0));
        assert!(tone(1200.0) < 0.01, "wrong sideband {}", tone(1200.0));
    }
}
