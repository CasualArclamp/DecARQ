//! `decarq fast`: the three candidates for the fast levels, each with one extra
//! long LDPC frame in a burst, through the channel model.
//!
//! The figure of merit is the peak power that a candidate needs: a transmitter
//! has a peak limit, so the SNR at the mean power plus the crest factor counts.

use decarq_chan::{Channel, Model, Noise};
use decarq_core::{C32, FS, Rng, SNR_BW_HZ, power};
use decarq_fec::frame::{Frame, FrameType};
use decarq_phy::fast::{Kind, Qam, Wave};

pub struct Config {
    pub kind: Kind,
    pub qam: Qam,
    /// Code bits in the burst: 8192 is rate 1/2.
    pub n: usize,
    pub clip_db: Option<f32>,
}

struct Burst {
    payload: Vec<u8>,
    tx: Vec<C32>,
}

fn shuffle(n: usize) -> Vec<usize> {
    let mut rng = Rng::new(0xFA57 + n as u64);
    let mut p: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        p.swap(i, (rng.next_u64() >> 20) as usize % (i + 1));
    }
    p
}

pub struct Row {
    pub bit_rate: f64,
    pub crest_db: f64,
    /// (SNR, frame error rate) points.
    pub points: Vec<(f32, f64)>,
    /// SNR for a frame error rate of 10 %, from a straight line between points.
    pub snr_db: Option<f64>,
    /// Raw bit error rate with almost no noise (60 dB): the floor of the receiver.
    pub floor_ber: f64,
}

pub fn measure(cfg: &Config, model: &Model, frames: usize, step: f32, start: f32) -> Row {
    let frame = Frame::new(FrameType::ExtraLong, cfg.n);
    let wave = Wave::new(cfg.kind, cfg.qam, cfg.clip_db);
    let order = shuffle(cfg.n);
    let span_ms = model.paths.iter().map(|p| p.delay_ms).fold(0.0, f32::max);
    let mut crest = 0.0;
    let bursts: Vec<(Burst, Vec<u8>)> = (0..frames)
        .map(|f| {
            let mut rng = Rng::new(900 + f as u64);
            let payload: Vec<u8> = (0..FrameType::ExtraLong.payload_bytes()).map(|_| (rng.next_u64() >> 30) as u8).collect();
            let code = frame.encode(&payload);
            let bits: Vec<u8> = order.iter().map(|&i| code[i]).collect();
            let tx = wave.modulate(&bits);
            let peak = tx.iter().map(|v| v.norm_sqr()).fold(0.0, f32::max);
            crest += 10.0 * f64::from(peak / power(&tx)).log10();
            (Burst { payload, tx }, bits)
        })
        .collect();
    let bit_rate = (FrameType::ExtraLong.payload_bytes() * 8) as f64 / (bursts[0].0.tx.len() as f64 / FS);
    // One burst through the channel: the same fade for each candidate and SNR.
    let run = |f: usize, snr_db: f32| -> Vec<f32> {
        let b = &bursts[f].0;
        let mut chan = Channel::new(model, 5000 + f as u64);
        chan.skip((Rng::new(f as u64 + 77).unit() * 2e6) as usize);
        let mut tx = b.tx.clone();
        tx.extend(std::iter::repeat_n(C32::ZERO, 1200));
        let mut rx = chan.process(&tx);
        let p = power(&b.tx);
        Noise::new(31 * f as u64 + (snr_db * 10.0) as i64 as u64, p, snr_db).add(&mut rx);
        let nvar = (f64::from(p) * FS / (SNR_BW_HZ * 10f64.powf(f64::from(snr_db) / 10.0))) as f32;
        wave.demodulate(&rx[chan.latency()..], cfg.n, nvar, span_ms)
    };
    let fer = |snr_db: f32| -> f64 {
        let bad = (0..frames)
            .filter(|&f| {
                let llr = run(f, snr_db);
                let mut plain = vec![0f32; cfg.n];
                order.iter().zip(&llr).for_each(|(&i, &v)| plain[i] = v);
                frame.decode(&plain).as_ref() != Some(&bursts[f].0.payload)
            })
            .count();
        bad as f64 / frames as f64
    };
    let mut points = vec![(start, fer(start))];
    // Down until the frames fail, then up until they pass.
    while points[0].1 <= 0.1 && points[0].0 > start - 12.0 {
        let s = points[0].0 - step;
        points.insert(0, (s, fer(s)));
    }
    while points.last().unwrap().1 > 0.03 && points.last().unwrap().0 < start + 30.0 {
        let s = points.last().unwrap().0 + step;
        points.push((s, fer(s)));
    }
    let snr_db = points.windows(2).find(|w| w[0].1 > 0.1 && w[1].1 <= 0.1).map(|w| {
        let t = (w[0].1 - 0.1) / (w[0].1 - w[1].1);
        f64::from(w[0].0) + t * f64::from(w[1].0 - w[0].0)
    });
    let (mut wrong, mut total) = (0usize, 0usize);
    for (f, burst) in bursts.iter().enumerate().take(20) {
        let llr = run(f, 60.0);
        wrong += llr.iter().zip(&burst.1).filter(|&(&l, &b)| (b == 0) != (l > 0.0)).count();
        total += llr.len();
    }
    Row { bit_rate, crest_db: crest / frames as f64, points, snr_db, floor_ber: wrong as f64 / total as f64 }
}

/// Clip levels of plain OFDM, dB above the mean power: the best of a sweep of
/// 1 to 9 dB on AWGN and on the mid-latitude moderate channel (DESIGN.md
/// section 4). A low code rate tolerates a hard clip.
pub fn ofdm_clip(qam: Qam, n: usize) -> f32 {
    match (qam, n) {
        (Qam::Qpsk | Qam::Qam16, _) => 2.0,
        (Qam::Psk8 | Qam::Qam32, _) => 4.0,
        (Qam::Qam64, 8192..) => 4.0,
        (Qam::Qam64, 6144..) => 5.0,
        (Qam::Qam64, _) => 6.0,
        (Qam::Qam256, 6144..) => 7.0,
        (Qam::Qam256, _) => 8.0,
    }
}

pub fn compare(model: &Model, frames: usize, clip: Option<f32>, only: Option<&str>, top: bool, bridge: bool) {
    let mut modes = vec![(Qam::Qpsk, 8192, -1.0f32), (Qam::Qam16, 8192, 4.0), (Qam::Qam64, 8192, 9.0), (Qam::Qam64, 6144, 12.0)];
    if bridge {
        modes = vec![(Qam::Psk8, 8192, 0.0), (Qam::Qam32, 8192, 5.0)];
    }
    if top {
        modes = vec![(Qam::Qam64, 5120, 17.0), (Qam::Qam256, 6144, 20.0), (Qam::Qam256, 5120, 24.0)];
    }
    let mut configs = Vec::new();
    for (qam, n, start) in modes {
        for kind in [Kind::Ofdm, Kind::DftS, Kind::Single] {
            let keep = only.is_none_or(|o| kind.name().to_lowercase().starts_with(&o.to_lowercase()));
            if keep {
                let clip_db = match kind {
                    Kind::Ofdm => Some(clip.unwrap_or(ofdm_clip(qam, n))),
                    Kind::DftS => clip,
                    Kind::Single => None,
                };
                configs.push((Config { kind, qam, n, clip_db }, start));
            }
        }
    }
    let step = if model.paths.len() == 1 && model.paths[0].spread_hz == 0.0 { 1.0 } else { 2.0 };
    let rows: Vec<Row> = std::thread::scope(|s| {
        let handles: Vec<_> = configs.iter().map(|(c, start)| s.spawn(move || measure(c, model, frames, step, *start))).collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    println!("{}, {frames} frames for each point, frame error rate 10 %", model.name);
    println!("waveform        mod    rate  clip dB  bit/s  crest dB  SNR dB  peak SNR dB  peak Eb/N0 dB  floor BER  points (SNR:FER)");
    for ((c, _), r) in configs.iter().zip(&rows) {
        let rate = FrameType::ExtraLong.k() as f64 / c.n as f64;
        let snr = r.snr_db.map_or("     -".into(), |v| format!("{v:6.1}"));
        let peak = r.snr_db.map_or("          -".into(), |v| format!("{:11.1}", v + r.crest_db));
        let ebn0 = r.snr_db.map_or("            -".into(), |v| format!("{:13.1}", v + r.crest_db - 10.0 * (r.bit_rate / SNR_BW_HZ).log10()));
        let pts: Vec<String> = r.points.iter().map(|p| format!("{:.0}:{:.2}", p.0, p.1)).collect();
        println!(
            "{:14}  {:5}  {:4.2}  {:>7}  {:5.0}  {:8.1}  {snr}  {peak}  {ebn0}  {:9.5}  {}",
            c.kind.name(), c.qam.name(), rate, c.clip_db.map_or("-".into(), |v| format!("{v:.1}")), r.bit_rate, r.crest_db, r.floor_ber, pts.join(" ")
        );
    }
}

/// MFSK shapes for `decarq mfsk`: (tones, guard in samples, groups, tone
/// sets, frame, code bits). The rows with 16 tones and one set are the
/// shapes of the levels in the link. The others are candidates: tone sets
/// (Arclamp: "DSSS MFSK") and 32 tones.
type Shape = (usize, usize, usize, usize, FrameType, usize);
pub const MFSK_LEVELS: [Shape; 16] = [
    (16, 48, 1, 1, FrameType::Long, 2048),
    (16, 0, 1, 2, FrameType::Long, 2048),
    (32, 64, 1, 1, FrameType::Long, 2048),
    (32, 48, 1, 1, FrameType::Long, 2048),
    (32, 0, 1, 2, FrameType::Long, 2048),
    (32, 32, 1, 2, FrameType::Long, 2048),
    (16, 48, 2, 1, FrameType::Long, 2048),
    (16, 0, 2, 2, FrameType::Long, 2048),
    (32, 48, 2, 1, FrameType::Long, 2048),
    (32, 0, 2, 2, FrameType::Long, 2048),
    (32, 32, 2, 2, FrameType::Long, 2048),
    (16, 48, 4, 1, FrameType::Long, 2048),
    (32, 48, 4, 1, FrameType::Long, 2048),
    (32, 0, 4, 2, FrameType::Long, 2048),
    (32, 48, 8, 1, FrameType::Long, 2048),
    (32, 96, 4, 1, FrameType::Long, 2048),
];

/// `decarq mfsk`: frame error rate of the MFSK levels, one frame in a burst,
/// with the burst timing given.
/// Candidates for the 500 profile: 8 tones are 62.5 Hz apart, 16 tones
/// 31.25 Hz. The first row is the shape of the levels in the link.
pub const NARROW_MFSK_LEVELS: [Shape; 11] = [
    (8, 48, 2, 1, FrameType::Long, 2048),
    (8, 0, 2, 2, FrameType::Long, 2048),
    (8, 24, 2, 2, FrameType::Long, 2048),
    (8, 48, 1, 1, FrameType::Long, 2048),
    (8, 0, 1, 2, FrameType::Long, 2048),
    (8, 24, 1, 2, FrameType::Long, 2048),
    (16, 48, 2, 1, FrameType::Long, 2048),
    (16, 48, 4, 1, FrameType::Long, 2048),
    (16, 0, 4, 2, FrameType::Long, 2048),
    (8, 48, 4, 1, FrameType::Long, 2048),
    (8, 96, 2, 1, FrameType::Long, 2048),
];

pub fn mfsk(model: &Model, frames: usize, narrow: bool) {
    use decarq_phy::mfsk::Mfsk;
    let levels: &[Shape] = if narrow { &NARROW_MFSK_LEVELS } else { &MFSK_LEVELS };
    println!("{}, {frames} frames for each point", model.name);
    println!("level  tones  interval Hz  symbol ms  frame  rate  bit/s  SNR for 10 % dB  Eb/N0 dB  points (SNR:FER)");
    let rows: Vec<String> = std::thread::scope(|s| {
        let handles: Vec<_> = levels
            .iter()
            .enumerate()
            .map(|(i, &(tones, guard, groups, sets, ty, n))| {
                s.spawn(move || {
                    let m = Mfsk { tones, guard, groups, narrow, sets };
                    let frame = Frame::new(ty, n);
                    let order = shuffle(n);
                    let fer = |snr_db: f32| -> f64 {
                        let bad = (0..frames)
                            .filter(|&f| {
                                let mut rng = Rng::new(300 + f as u64);
                                let payload: Vec<u8> = (0..ty.payload_bytes()).map(|_| (rng.next_u64() >> 30) as u8).collect();
                                let code = frame.encode(&payload);
                                let bits: Vec<u8> = order.iter().map(|&j| code[j]).collect();
                                let mut tx = m.modulate(&bits);
                                if narrow {
                                    tx = decarq_phy::fast::band_filter_narrow(&tx);
                                }
                                let p = power(&tx);
                                tx.extend(std::iter::repeat_n(C32::ZERO, 1200));
                                let mut chan = Channel::new(model, 7000 + f as u64);
                                chan.skip((Rng::new(f as u64 + 5).unit() * 2e6) as usize);
                                let mut rx = chan.process(&tx);
                                Noise::new(17 * f as u64 + (snr_db * 10.0) as i64 as u64, p, snr_db).add(&mut rx);
                                let llr = m.demodulate(&rx[chan.latency()..], n);
                                let mut plain = vec![0f32; n];
                                order.iter().zip(&llr).for_each(|(&j, &v)| plain[j] = v);
                                frame.decode(&plain).as_ref() != Some(&payload)
                            })
                            .count();
                        bad as f64 / frames as f64
                    };
                    let mut points: Vec<(f32, f64)> = Vec::new();
                    let mut snr = -14.0;
                    while snr <= 24.0 {
                        points.push((snr, fer(snr)));
                        if points.last().unwrap().1 < 0.02 {
                            break;
                        }
                        snr += 2.0;
                    }
                    let at = points.windows(2).find(|w| w[0].1 > 0.1 && w[1].1 <= 0.1).map(|w| {
                        f64::from(w[0].0) + (w[0].1 - 0.1) / (w[0].1 - w[1].1) * f64::from(w[1].0 - w[0].0)
                    });
                    let rate = (ty.payload_bytes() * 8) as f64 / (n.div_ceil(m.bits()) as f64 / m.baud());
                    let pts: Vec<String> = points.iter().map(|p| format!("{:.0}:{:.2}", p.0, p.1)).collect();
                    format!(
                        "F{:<2}    {tones:3}x{groups} s{sets}  {:11.0}  {:9.1}  {:5}  {:4.2}  {rate:5.0}  {:>15}  {:>8}  {}",
                        i + 1,
                        m.spacing_hz(),
                        m.symbol_len() as f64 / FS * 1e3,
                        ty.name(),
                        ty.k() as f64 / n as f64,
                        at.map_or("-".into(), |v| format!("{v:.1}")),
                        at.map_or("-".into(), |v| format!("{:.1}", v - 10.0 * (rate / SNR_BW_HZ).log10())),
                        pts.join(" ")
                    )
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    rows.iter().for_each(|r| println!("{r}"));
}
