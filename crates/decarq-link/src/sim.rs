//! Two stations and the channel model between them: the loopback of the first
//! milestone. Time counts in samples at 12 kHz.

use crate::{Ack, LEVELS, Receiver, Sender};
use decarq_chan::{Channel, Model, Noise};
use decarq_core::{C32, FS, Profile, power};

/// Time for a radio to go from transmit to receive or back (DESIGN.md: the
/// default before the stations measure it).
const SWITCH_S: f64 = 0.15;

pub struct Setup<'a> {
    pub profile: Profile,
    pub model: &'a Model,
    pub snr_db: f32,
    pub seconds: f64,
    /// `Some(n)`: stay at level n. `None`: the receiver selects the level.
    pub level: Option<usize>,
    pub seed: u64,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub seconds: f64,
    pub delivered_bytes: usize,
    pub wrong_bytes: usize,
    pub bursts: usize,
    pub repeats: usize,
    pub lost_acks: usize,
    pub not_identified: usize,
    /// Cycles where the receiver found no data burst, where the sender found no
    /// ACK preamble, and where the ACK frame did not decode.
    pub no_burst: usize,
    pub no_ack_preamble: usize,
    pub ack_not_decoded: usize,
    /// Data bursts at each level.
    pub at_level: [usize; LEVELS.len()],
}

impl Outcome {
    /// Payload bits each second, all overhead counted.
    pub fn throughput(&self) -> f64 {
        (self.delivered_bytes * 8) as f64 / self.seconds
    }
}

/// One burst through one direction of the channel, with noise.
fn pass(chan: &mut Channel, burst: &[C32], snr_db: f32, seed: u64) -> Vec<C32> {
    let mut tx = vec![C32::ZERO; 1200];
    tx.extend_from_slice(burst);
    tx.extend(std::iter::repeat_n(C32::ZERO, 1200));
    let mut rx = chan.process(&tx);
    Noise::new(seed, power(burst), snr_db).add(&mut rx);
    rx
}

pub fn run(setup: &Setup) -> Outcome {
    let switch = (SWITCH_S * FS) as usize;
    // The two directions fade independently (draft: a real path is the same both ways).
    let mut forward = Channel::new(setup.model, setup.seed);
    let mut back = Channel::new(setup.model, setup.seed ^ 0xBAC0);
    let mut sender = Sender::new(setup.profile, setup.level.unwrap_or(0), setup.seed);
    let mut receiver = Receiver::new(setup.profile);
    let mut out = Outcome::default();
    let ack_len = |fast| Ack { expect: 0, level: 0, got_level: 0 }.burst(setup.profile, fast).len();
    let ack_len = [ack_len(false), ack_len(true)];
    let mut now = 0usize;
    let mut n = 0u64;
    while (now as f64) < setup.seconds * FS {
        n += 1;
        out.at_level[sender.level] += 1;
        let burst = sender.burst();
        let rx = pass(&mut forward, &burst, setup.snr_db, setup.seed.wrapping_add(n * 2));
        back.skip(rx.len() + switch);
        forward.skip(switch);
        now += rx.len() + switch;
        // The ACK slot.
        // The sender listens for the ACK class that it asked for, for that long.
        let asked = sender.fast_ack;
        let slot = ack_len[usize::from(asked)] + 2400;
        let reply = receiver.on_burst(&rx);
        if reply.is_none() {
            out.no_burst += 1;
        }
        let ack = reply.and_then(|(a, fast)| {
            let rxa = pass(&mut back, &a.burst(setup.profile, fast), setup.snr_db, setup.seed.wrapping_add(n * 2 + 1));
            let mut found = false;
            let got = if fast == asked { Ack::receive(setup.profile, &rxa, fast, &mut found) } else { None };
            if got.is_none() {
                if found { out.ack_not_decoded += 1 } else { out.no_ack_preamble += 1 }
            }
            got
        });
        forward.skip(slot + switch);
        back.skip(switch);
        now += slot + switch;
        sender.on_ack(ack, setup.level.is_some());
    }
    out.seconds = now as f64 / FS;
    out.delivered_bytes = sender.delivered_bytes;
    out.bursts = sender.bursts;
    out.repeats = sender.repeats;
    out.lost_acks = sender.lost_acks;
    out.not_identified = receiver.not_identified;
    // What the receiver gave out must be the stream, and it must have all that
    // the sender counts as through.
    out.wrong_bytes = receiver.delivered.iter().enumerate().filter(|&(i, &b)| b != crate::stream_byte(setup.seed, i)).count()
        + sender.delivered_bytes.saturating_sub(receiver.delivered.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strong_steady_link_delivers_right_data_at_the_top_level() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: 12.0, seconds: 60.0, level: None, seed: 1 });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.at_level[LEVELS.len() - 1] > 3, "{o:?}");
        assert!(o.throughput() > 200.0, "{o:?}");
    }

    #[test]
    fn a_weak_link_still_delivers_right_data() {
        let model = decarq_chan::model("awgn").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: -11.0, seconds: 90.0, level: None, seed: 2 });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.delivered_bytes > 0, "{o:?}");
    }

    /// The sender changes level with data in flight here. Before the ACK had a
    /// stream position, this run gave 145 wrong bytes.
    #[test]
    fn level_changes_on_a_fading_link_lose_no_data() {
        let model = decarq_chan::model("mm").unwrap();
        let o = run(&Setup { profile: Profile::P2400, model: &model, snr_db: -10.0, seconds: 400.0, level: None, seed: 1 });
        assert_eq!(o.wrong_bytes, 0);
        assert!(o.delivered_bytes > 300, "{o:?}");
    }
}
