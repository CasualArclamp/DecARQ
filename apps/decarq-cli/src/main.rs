//! The DecARQ command line: measurement commands on the channel model.

use decarq_core::{Profile, Rng, power};
use decarq_phy::dsss::{Dsss, PILOT};
use decarq_phy::probe::{Preamble, Sounding, acquire};
use decarq_phy::{pulse, select};

mod fast;
mod ffofdm;
mod fec;
mod wav;

const USAGE: &str = "usage:
  decarq channels
  decarq sound --channel KEY --snr DB [--profile 500|2400|2750] [--offset HZ] [--runs N] [--short]
  decarq levels [--profile P]
  decarq arq   --channel KEY --snr DB [--to DB --step DB] [--seconds N] [--level N] [--seed N]
               [--ramp DB] [--wav FILE]   (FILE: the link as a listener hears it, 48 kHz)
  decarq fast  --channel KEY [--frames N] [--clip DB] [--only ofdm|dft|single] [--top] [--bridge]
  decarq session --channel KEY --snr DB [--script a:2000,b:4000] [--together] [--runs N] [--seed N] [--wav FILE]
  decarq stream --channel KEY --snr DB [--profile 500|2400] [--runs N] [--max S] [--log]
  decarq mfsk  --channel KEY [--frames N] [--profile 500]
  decarq ffofdm --channel KEY [--frames N] [--profile 500]
  decarq fec   [--max-k N] [--rate 2|4]
  decarq ldpc-search [--punct N] [--tries N] [--seed N] [--rows N]
  decarq ber   --channel KEY --snr DB --sf N [--qpsk] [--bits N] [--profile P] [--offset HZ] [--runs N]";

/// Options as `--name value` pairs; `--qpsk` has no value.
struct Args(Vec<String>);

impl Args {
    fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().position(|a| a == name).and_then(|i| self.0.get(i + 1)).map(String::as_str)
    }
    fn num<T: std::str::FromStr>(&self, name: &str, default: T) -> T {
        self.get(name).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
    fn flag(&self, name: &str) -> bool {
        self.0.iter().any(|a| a == name)
    }
}

fn main() {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let args = Args(all.clone());
    let profile = Profile::from_name(args.get("--profile").unwrap_or("2400")).expect("profile: 500, 2400 or 2750");
    let model = || decarq_chan::model(args.get("--channel").unwrap_or("awgn")).expect("unknown channel; see `decarq channels`");
    let snr: f32 = args.num("--snr", 10.0);
    let offset: f64 = args.num("--offset", 0.0);
    let runs: u64 = args.num("--runs", 20);
    match all.first().map(String::as_str) {
        Some("channels") => {
            for m in decarq_chan::models() {
                println!("{:8} {}", m.key, m.name);
                for p in &m.paths {
                    println!("         {:4.1} ms  {:5.1} dB  shift {:5.2} Hz  spread {:5.2} Hz", p.delay_ms, p.gain_db, p.shift_hz, p.spread_hz);
                }
            }
        }
        Some("sound") => {
            let pre = if args.flag("--short") { Preamble::short(profile) } else { Preamble::connect(profile) };
            let burst = pulse::shape(profile, &pre.chips());
            let model = model();
            println!("{}, {snr} dB, offset {offset} Hz, preamble {:.2} s", model.name, pre.seconds());
            println!("run  quality  offset Hz  SNR dB  span ms  rms ms  spread Hz  guard  symbol  family");
            let mut found: Vec<Sounding> = Vec::new();
            for run in 0..runs {
                match acquire(&pre, &decarq_chan::pass(&burst, &model, snr, offset, run + 1)) {
                    Some((_, s)) => {
                        let l = select::select(&s);
                        println!(
                            "{run:3}  {:7.1}  {:9.2}  {:6.1}  {:7.2}  {:6.2}  {:9.2}  {:5}  {:6.1}  {:?}",
                            s.quality, s.carrier_hz, s.snr_db, s.delay_span_ms, s.delay_rms_ms, s.doppler_hz, l.guard_ms, l.symbol_ms, l.family
                        );
                        found.push(s);
                    }
                    None => println!("{run:3}  not found"),
                }
            }
            let n = found.len().max(1) as f32;
            let mean = |f: fn(&Sounding) -> f32| found.iter().map(f).sum::<f32>() / n;
            println!(
                "found {} of {runs}; mean: offset {:.2} Hz, SNR {:.1} dB, span {:.2} ms, rms {:.2} ms, spread {:.2} Hz",
                found.len(),
                mean(|s| s.carrier_hz),
                mean(|s| s.snr_db),
                mean(|s| s.delay_span_ms),
                mean(|s| s.delay_rms_ms),
                mean(|s| s.doppler_hz)
            );
        }
        Some("ber") => {
            let modem = Dsss { pre: Preamble::connect(profile), sf: args.num("--sf", 16), qpsk: args.flag("--qpsk"), code: 0 };
            let nbits: usize = args.num("--bits", 2000);
            let model = model();
            let (mut errs, mut total, mut lost) = (0usize, 0usize, 0u64);
            let mut crest = 0f32;
            for run in 0..runs {
                let mut rng = Rng::new(1000 + run);
                let bits: Vec<u8> = (0..nbits).map(|_| rng.bit()).collect();
                let burst = modem.modulate(&bits);
                let peak = burst.iter().map(|v| v.norm_sqr()).fold(0f32, f32::max);
                crest = crest.max(10.0 * (peak / power(&burst)).log10());
                let llr = acquire(&modem.pre, &decarq_chan::pass(&burst, &model, snr, offset, run + 1))
                    .and_then(|(mf, s)| modem.demodulate(&mf, &s, nbits, modem.pilot_window(&s)));
                match llr {
                    Some(llr) => {
                        errs += llr.iter().zip(&bits).filter(|&(l, &b)| (*l < 0.0) != (b == 1)).count();
                        total += nbits;
                    }
                    None => lost += 1,
                }
            }
            // Energy of one coded bit over N0: SNR * 2400 / coded rate, less the pilot.
            let ebn0 = f64::from(1.0 - PILOT) * 10f64.powf(f64::from(snr) / 10.0) * decarq_core::SNR_BW_HZ / modem.coded_rate();
            println!(
                "{}, {snr} dB, SF {}, {}: {:.0} coded bit/s, coded Eb/N0 {:.1} dB, crest {:.1} dB",
                model.name,
                modem.sf,
                if modem.qpsk { "QPSK" } else { "BPSK" },
                modem.coded_rate(),
                10.0 * ebn0.log10(),
                crest
            );
            println!(
                "bursts lost {lost} of {runs}; raw BER {:.4} ({errs} of {total}); AWGN theory {:.4}",
                errs as f64 / total.max(1) as f64,
                q_func((2.0 * ebn0).sqrt())
            );
        }
        Some("stream") => {
            // Two stations on a continuous channel, as sound cards give it.
            let model = model();
            let runs: u64 = args.num("--runs", 1);
            let max: f64 = args.num("--max", 600.0);
            for seed in 1..=runs {
                let first: usize = args.num("--bytes", 600);
                let r = decarq_link::stream::run_width(profile, &model, snr, &[(0, first), (1, 1500), (0, 200)], seed, max, [0.0; 2]);
                if args.flag("--log") {
                    r.log.iter().for_each(|l| println!("{l}"));
                }
                println!(
                    "{} {snr} dB seed {seed}: connected {} closed {} right {} delivered {:?} overlaps {} bursts {} time {:.0} s load {:.3}",
                    model.key,
                    r.connected,
                    r.closed,
                    r.right,
                    r.delivered,
                    r.overlaps,
                    r.log.len(),
                    r.seconds,
                    r.load
                );
            }
        }
        Some("levels") => {
            println!("level  waveform    frame        frames  code bits  payload bit/s  select at dB");
            for (i, l) in decarq_link::levels(profile).iter().enumerate() {
                let wave = match l.wave {
                    decarq_link::Wave::Dsss { sf, qpsk } => format!("{} SF{sf}", if qpsk { "QPSK" } else { "BPSK" }),
                    decarq_link::Wave::Ofdm { qam, .. } => format!("OFDM {}", qam.name()),
                    decarq_link::Wave::Mfsk { tones, groups, .. } => if groups > 1 { format!("MFSK {tones}x{groups}") } else { format!("MFSK {tones}") },
                    decarq_link::Wave::Sofdm { .. } => "OFDM-S QPSK".to_string(),
                    decarq_link::Wave::Dofdm { .. } => "D-OFDM DQPSK".to_string(),
                };
                println!("{:5}  {wave:10}  {:11}  {:6}  {:9}  {:13.0}  {:12.1}", i + 1, l.frame.name(), l.frames, l.bits, l.net_rate(profile), l.snr_db);
            }
        }
        Some("arq") => {
            let model = model();
            let level = args.get("--level").and_then(|v| v.parse::<usize>().ok()).map(|n| n - 1);
            let (to, step): (f32, f32) = (args.num("--to", snr), args.num("--step", 3.0));
            println!("{}, {} s for each line, level {}", model.name, args.num("--seconds", 300.0), level.map_or("by rate control".to_string(), |l| (l + 1).to_string()));
            println!("SNR dB  bit/s  bursts  repeats  lost ACKs  not identified  wrong bytes  no burst  no ACK preamble  ACK not decoded  bursts at levels 1-15");
            let mut db = snr;
            while db <= to + 1e-3 {
                let o = decarq_link::sim::run(&decarq_link::sim::Setup {
                    profile, model: &model, snr_db: db, seconds: args.num("--seconds", 300.0), level, seed: args.num("--seed", 1),
                    ramp_db: args.num("--ramp", 0.0), record: args.get("--wav").is_some(),
                    guard: args.get("--guard").map(|g| match g { "short" => decarq_phy::fast::Guard::Short, "long" => decarq_phy::fast::Guard::Long, _ => decarq_phy::fast::Guard::Medium }),
                });
                println!(
                    "{db:6.1}  {:5.0}  {:6}  {:7}  {:9}  {:14}  {:11}  {:8}  {:15}  {:15}  {:?}",
                    o.throughput(), o.bursts, o.repeats, o.lost_acks, o.not_identified, o.wrong_bytes, o.no_burst, o.no_ack_preamble, o.ack_not_decoded, o.at_level
                );
                if let Some(path) = args.get("--wav") {
                    for (t, level, snr) in &o.events {
                        println!("  {t:6.1} s  level {:2}  SNR {snr:5.1} dB", level + 1);
                    }
                    wav::write(path, &o.audio).expect("cannot write the WAV file");
                    println!("  wrote {path}: {:.0} s", o.audio.len() as f64 / 12_000.0);
                }
                db += step;
            }
        }
        Some("fast") => fast::compare(&model(), args.num("--frames", 100), args.get("--clip").and_then(|v| v.parse().ok()), args.get("--only"), args.flag("--top"), args.flag("--bridge")),
        Some("session") => {
            let model = model();
            let script: Vec<(usize, usize)> = args
                .get("--script")
                .unwrap_or("a:2000,b:4000,a:300,b:300")
                .split(',')
                .filter_map(|m| {
                    let (who, bytes) = m.split_once(':')?;
                    Some((usize::from(who.trim().eq_ignore_ascii_case("b")), bytes.trim().parse().ok()?))
                })
                .collect();
            let runs: u64 = args.num("--runs", 1);
            println!("{}, {snr} dB, messages {script:?}", model.name);
            let mut sum = (0u32, 0u32, 0f64, 0f64, 0usize, 0usize, 0usize);
            for run in 0..runs {
                let o = decarq_link::sim::session(&decarq_link::sim::Script {
                    profile, model: &model, snr_db: snr, seed: args.num("--seed", 1u64) + run, messages: &script,
                    together: args.flag("--together"), max_seconds: args.num("--max", 1800.0), record: args.get("--wav").is_some(),
                });
                if runs == 1 {
                    for (t, who, label) in &o.log {
                        println!("{t:8.2} s  {}  {label}", decarq_link::sim::CALLS[*who]);
                    }
                    if let Some(path) = args.get("--wav") {
                        wav::write(path, &o.audio).expect("cannot write the WAV file");
                        println!("wrote {path}: {:.0} s", o.audio.len() as f64 / 12_000.0);
                    }
                }
                println!(
                    "run {run}: connect {} in {} tries, {:.0} s, bytes {:?}, wrong {}, turns {}, collisions {}, {}",
                    o.connect_s.map_or("no".to_string(), |t| format!("at {t:.1} s")), o.connect_tries, o.seconds, o.delivered, o.wrong_bytes, o.turns, o.collisions,
                    if o.complete { "complete" } else { "NOT complete" }
                );
                sum.0 += u32::from(o.connect_s.is_some());
                sum.1 += u32::from(o.complete);
                sum.2 += o.connect_s.unwrap_or(0.0);
                sum.3 += o.seconds;
                sum.4 += o.wrong_bytes;
                sum.5 += o.collisions;
                sum.6 += o.connect_tries as usize;
            }
            if runs > 1 {
                let c = f64::from(sum.0.max(1));
                println!(
                    "connected {} of {runs}, complete {} of {runs}, mean connect time {:.1} s, mean tries {:.2}, mean session {:.0} s, wrong bytes {}, collisions {}",
                    sum.0, sum.1, sum.2 / c, sum.6 as f64 / runs as f64, sum.3 / runs as f64, sum.4, sum.5
                );
            }
        }
        Some("mfsk") => fast::mfsk(&model(), args.num("--frames", 100), profile == Profile::P500),
        Some("ffofdm") => ffofdm::run(&model(), args.num("--frames", 100), profile == Profile::P500),
        Some("fec") => fec::compare(args.num("--max-k", 1024), args.get("--rate").and_then(|r| r.parse().ok())),
        Some("ldpc-search") => fec::search(args.num("--punct", 0), args.num("--tries", 12), args.num("--seed", 1), args.num("--rows", 60)),
        Some("ldpc-curve") => fec::curve(args.num("--z", 64), args.num("--inv", 4), args.num("--from", 0.0), args.num("--frames", 300)),
        _ => eprintln!("{USAGE}"),
    }
}

/// The Gaussian tail function, from the Abramowitz and Stegun 26.2.17 fit.
fn q_func(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.231_641_9 * x);
    let poly = t * (0.319_381_530 + t * (-0.356_563_782 + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    (-x * x / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt() * poly
}
