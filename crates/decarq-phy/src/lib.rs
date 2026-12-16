//! The DecARQ waveforms. All signals are complex baseband at 12 kHz, centred on
//! the audio centre frequency (DESIGN.md section 2).

pub mod codes;
pub mod dsss;
pub mod fast;
pub mod hop;
pub mod mfsk;
pub mod probe;
pub mod pulse;
pub mod select;
pub mod dofdm;
pub mod sofdm;

#[cfg(test)]
mod tests {
    use crate::dsss::Dsss;
    use crate::probe::{Preamble, Sounding, acquire};
    use crate::pulse;
    use decarq_chan::{model, pass};
    use decarq_core::{C32, Profile, Rng};

    fn sound(profile: Profile, key: &str, snr: f32, offset: f64, seed: u64) -> Option<Sounding> {
        let pre = Preamble::connect(profile);
        let burst = pulse::shape(profile, &pre.chips());
        acquire(&pre, &pass(&burst, &model(key).unwrap(), snr, offset, seed)).map(|(_, s)| s)
    }

    #[test]
    fn the_preamble_points_are_two_groups_on_a_two_path_channel() {
        use decarq_chan::{Model, Path};
        // Two steady paths 7 ms apart, the second one 6 dB down. With equal
        // paths the channel has deep nulls: 14 % of the points are then far
        // from the groups (measured), where all were in four groups before.
        let m = Model { key: "t", name: "t", paths: vec![Path::new(0.0, 0.0, 0.0, 0.0), Path::new(7.0, -6.0, 0.0, 0.0)] };
        let pre = Preamble::connect(Profile::P2400);
        let burst = crate::dsss::tone(&pre, 4096, 512);
        let rx = pass(&burst, &m, 25.0, 3.0, 9);
        let (mf, s) = acquire(&pre, &rx).expect("found");
        let points = crate::probe::chip_points(&pre, &mf, &s, 3000);
        assert!(points.len() > 1000);
        // BPSK: all points near +1 or -1 on the real axis.
        let far = points.iter().filter(|p| (p.re.abs() - 1.0).abs() > 0.4 || p.im.abs() > 0.4).count();
        assert!(far * 20 < points.len(), "{far} of {} points are far from the two groups", points.len());
    }

    #[test]
    fn sounding_reads_a_steady_channel() {
        for profile in Profile::ALL {
            let s = sound(profile, "awgn", 10.0, 37.3, 1).expect("found");
            assert!((s.carrier_hz - 37.3).abs() < 0.5, "{} offset {}", profile.name(), s.carrier_hz);
            assert!((s.snr_db - 10.0).abs() < 2.0, "{} snr {}", profile.name(), s.snr_db);
            assert_eq!(s.delay_span_ms, 0.0);
            assert!(s.doppler_hz < 0.5, "{} spread {}", profile.name(), s.doppler_hz);
        }
    }

    #[test]
    fn sounding_finds_a_weak_burst() {
        let s = sound(Profile::P2400, "awgn", -15.0, -81.0, 2).expect("found");
        assert!((s.carrier_hz + 81.0).abs() < 1.0, "offset {}", s.carrier_hz);
        assert!((s.snr_db + 15.0).abs() < 2.5, "snr {}", s.snr_db);
    }

    #[test]
    fn sounding_reads_two_fading_paths() {
        let runs: Vec<Sounding> = (1..=8).filter_map(|seed| sound(Profile::P2400, "md", 8.0, 0.0, seed)).collect();
        assert!(runs.len() >= 7);
        let n = runs.len() as f32;
        let span = runs.iter().map(|s| s.delay_span_ms).sum::<f32>() / n;
        let spread = runs.iter().map(|s| s.doppler_hz).sum::<f32>() / n;
        assert!((span - 2.0).abs() < 0.4, "span {span}");
        assert!((0.4..2.0).contains(&spread), "spread {spread}");
    }

    #[test]
    fn dsss_error_rate_is_near_theory_on_a_steady_channel() {
        // -8 dB, SF 16, BPSK: coded Eb/N0 3.9 dB, theory 0.0137.
        let modem = Dsss { pre: Preamble::connect(Profile::P2400), sf: 16, qpsk: false, code: 0 };
        let (mut errs, mut total) = (0, 0);
        for seed in 1..=4 {
            let mut rng = Rng::new(seed);
            let bits: Vec<u8> = (0..2000).map(|_| rng.bit()).collect();
            let rx: Vec<C32> = pass(&modem.modulate(&bits), &model("awgn").unwrap(), -8.0, 20.0, seed);
            let (mf, s) = acquire(&modem.pre, &rx).expect("found");
            let llr = modem.demodulate(&mf, &s, bits.len(), modem.pilot_window(&s)).expect("in range");
            errs += llr.iter().zip(&bits).filter(|&(l, &b)| (*l < 0.0) != (b == 1)).count();
            total += bits.len();
        }
        let ber = errs as f64 / total as f64;
        assert!((0.008..0.025).contains(&ber), "ber {ber}");
    }
}
