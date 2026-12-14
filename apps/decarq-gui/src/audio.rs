//! Audio from the radio: a sound card input, made into 12 kHz complex
//! baseband with the centre at 1500 Hz.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use decarq_core::C32;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const RATE: f64 = 48_000.0;
const CENTRE_HZ: f64 = 1500.0;
const DOWN: usize = 4;

/// Names of the input and the output devices, the default one first.
pub fn devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let first = |mut names: Vec<String>, default: Option<String>| {
        if let Some(i) = default.and_then(|d| names.iter().position(|n| *n == d)) {
            names.swap(0, i);
        }
        names
    };
    let ins = host.input_devices().map(|it| it.map(|d| d.to_string()).collect()).unwrap_or_default();
    let outs = host.output_devices().map(|it| it.map(|d| d.to_string()).collect()).unwrap_or_default();
    (first(ins, host.default_input_device().map(|d| d.to_string())), first(outs, host.default_output_device().map(|d| d.to_string())))
}

/// 48 kHz real audio in, 12 kHz complex baseband out.
pub struct Down {
    taps: Vec<f32>,
    past: VecDeque<C32>,
    n: u64,
}

impl Default for Down {
    fn default() -> Self {
        Down::new()
    }
}

impl Down {
    pub fn new() -> Down {
        // Low-pass before the decimation by 4: a windowed sinc with the cut at
        // 3.5 kHz. The signal goes to 1.4 kHz; what is above 4.6 kHz would
        // fold onto it.
        let len = 65;
        let mid = (len / 2) as f32;
        let fc = 3500.0 / RATE as f32;
        let taps = (0..len)
            .map(|i| {
                let t = i as f32 - mid;
                let x = std::f32::consts::TAU * fc * t;
                let sinc = if t == 0.0 { 1.0 } else { x.sin() / x };
                let window = 0.5 + 0.5 * (std::f32::consts::PI * t / (mid + 1.0)).cos();
                // The factor 2 gives back the half that the mixer takes away.
                2.0 * 2.0 * fc * sinc * window
            })
            .collect();
        Down { taps, past: std::iter::repeat_n(C32::ZERO, len).collect(), n: 0 }
    }

    pub fn push(&mut self, audio: &[f32], out: &mut Vec<C32>) {
        for &v in audio {
            let ph = -std::f64::consts::TAU * CENTRE_HZ * self.n as f64 / RATE;
            self.past.pop_front();
            self.past.push_back(C32::new(ph.cos() as f32, ph.sin() as f32) * v);
            self.n += 1;
            if self.n.is_multiple_of(DOWN as u64) {
                out.push(self.past.iter().zip(&self.taps).map(|(x, h)| x * h).sum());
            }
        }
    }
}

pub struct Input {
    _stream: cpal::Stream,
    pub name: String,
    queue: Arc<Mutex<VecDeque<C32>>>,
    /// A second copy of the samples, for the waterfall and the monitor.
    tap: Arc<Mutex<VecDeque<C32>>>,
}

/// The second copy of the input samples. The waterfall and the monitor
/// read it on their own thread, so a slow decode does not stop them.
#[derive(Clone)]
pub struct Tap(Arc<Mutex<VecDeque<C32>>>);

impl Tap {
    /// The baseband samples since the last call.
    pub fn take(&self) -> Vec<C32> {
        self.0.lock().unwrap().drain(..).collect()
    }
}

impl Input {
    pub fn open(device: Option<&str>) -> Result<Input, String> {
        let host = cpal::default_host();
        let device = match device {
            Some(name) => host
                .input_devices()
                .map_err(|e| e.to_string())?
                .find(|d| d.to_string().eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("no input device named {name:?}"))?,
            None => host.default_input_device().ok_or("no default input device")?,
        };
        let name = device.to_string();
        let config = device.default_input_config().map_err(|e| e.to_string())?;
        if config.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!("{name}: sample format {:?} is not supported", config.sample_format()));
        }
        let channels = config.channels() as usize;
        // Device samples for each 48 kHz sample.
        let step = f64::from(config.sample_rate()) / RATE;
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let shared = queue.clone();
        let tap = Arc::new(Mutex::new(VecDeque::new()));
        let tap_shared = tap.clone();
        let mut down = Down::new();
        let mut pending: Vec<f32> = Vec::new();
        let mut pos = 0.0f64;
        let mut at48 = Vec::new();
        let mut base = Vec::new();
        let stream = device
            .build_input_stream(
                config.config(),
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    // The first channel only: a radio is mono.
                    pending.extend(data.chunks(channels).map(|f| f[0]));
                    at48.clear();
                    while (pos as usize) + 1 < pending.len() {
                        let i = pos as usize;
                        let frac = (pos - i as f64) as f32;
                        at48.push(pending[i] * (1.0 - frac) + pending[i + 1] * frac);
                        pos += step;
                    }
                    let used = (pos as usize).min(pending.len());
                    pending.drain(..used);
                    pos -= used as f64;
                    base.clear();
                    down.push(&at48, &mut base);
                    for queue in [&shared, &tap_shared] {
                        let mut q = queue.lock().unwrap();
                        q.extend(base.iter().copied());
                        // Nobody reads: keep the last 20 s.
                        let over = q.len().saturating_sub(240_000);
                        q.drain(..over);
                    }
                },
                |e| eprintln!("audio input error: {e}"),
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Input { _stream: stream, name, queue, tap })
    }

    /// The baseband samples since the last call.
    pub fn take(&self) -> Vec<C32> {
        self.queue.lock().unwrap().drain(..).collect()
    }

    pub fn tap(&self) -> Tap {
        Tap(self.tap.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An audio tone at 1800 Hz comes out at +300 Hz with its amplitude, and
    /// nothing comes out at -300 Hz.
    #[test]
    fn the_input_moves_audio_to_baseband() {
        let audio: Vec<f32> = (0..48_000).map(|n| (std::f32::consts::TAU * 1800.0 * n as f32 / 48_000.0).cos()).collect();
        let mut out = Vec::new();
        Down::new().push(&audio, &mut out);
        assert_eq!(out.len(), 12_000);
        let tone = |hz: f32| {
            let sum: C32 = out.iter().enumerate().skip(100).map(|(n, v)| v * C32::from_polar(1.0, -std::f32::consts::TAU * hz * n as f32 / 12_000.0)).sum();
            sum.norm() / (out.len() - 100) as f32
        };
        assert!((tone(300.0) - 1.0).abs() < 0.05, "level {}", tone(300.0));
        assert!(tone(-300.0) < 0.01, "image {}", tone(-300.0));
    }

    /// Prints the device names: `cargo test -p decarq-gui list_devices -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs sound hardware"]
    fn list_devices() {
        let (ins, outs) = devices();
        ins.iter().for_each(|n| println!("in:  {n}"));
        outs.iter().for_each(|n| println!("out: {n}"));
    }

    /// Output then input gives the baseband back.
    #[test]
    fn output_then_input_is_transparent() {
        use crate::monitor::{Feed, Shared};
        let shared = Shared::radio(1.0);
        let mut feed = Feed::new(shared.clone());
        let x: Vec<C32> = (0..6000).map(|n| C32::from_polar(1.0, std::f32::consts::TAU * -700.0 * n as f32 / 12_000.0)).collect();
        feed.push(&x, 1.0);
        let audio = shared.drain_for_test();
        let mut out = Vec::new();
        Down::new().push(&audio, &mut out);
        let tone: C32 = out.iter().enumerate().skip(200).map(|(n, v)| v * C32::from_polar(1.0, std::f32::consts::TAU * 700.0 * n as f32 / 12_000.0)).sum();
        let level = tone.norm() / (out.len() - 200) as f32;
        assert!((level - 1.0).abs() < 0.05, "level {level}");
    }
}
