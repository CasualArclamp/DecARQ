//! The live look at a burst that comes in, on a thread of its own.
//!
//! A look at a long burst takes up to about 130 ms (measured on level 15,
//! long guard), and the burst decode about 250 to 300 ms. On the audio
//! thread, each look stopped the monitor audio, and the monitor clicked each
//! 0.25 s at the high levels. Here the audio thread gives the samples and
//! goes on; the answer comes back later.

use decarq_core::C32;
use decarq_link::{Live, Looker};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};

pub struct Look {
    ask: SyncSender<(u64, Looker, Vec<C32>)>,
    answer: Receiver<(u64, Option<Live>)>,
    /// A question is out.
    busy: bool,
    /// Answers to questions before the last `clear` are old.
    generation: u64,
}

impl Look {
    pub fn new() -> Look {
        let (ask, questions) = mpsc::sync_channel::<(u64, Looker, Vec<C32>)>(1);
        let (tell, answer) = mpsc::channel();
        std::thread::Builder::new()
            .name("live look".to_string())
            .spawn(move || {
                for (generation, looker, rx) in questions {
                    if tell.send((generation, looker.look(&rx))).is_err() {
                        break;
                    }
                }
            })
            .expect("a thread for the live look");
        Look { ask, answer, busy: false, generation: 0 }
    }

    /// Asks for a look at `rx`, unless the last look is not done.
    pub fn ask(&mut self, looker: Looker, rx: &[C32]) {
        if !self.busy && self.ask.try_send((self.generation, looker, rx.to_vec())).is_ok() {
            self.busy = true;
        }
    }

    /// The answer, if one came: `Some(None)` is a look that saw no burst.
    pub fn take(&mut self) -> Option<Option<Live>> {
        loop {
            match self.answer.try_recv() {
                Ok((generation, live)) => {
                    self.busy = false;
                    if generation == self.generation {
                        return Some(live);
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return None,
            }
        }
    }

    /// The burst ended: an answer that is still to come is old.
    pub fn clear(&mut self) {
        self.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use decarq_link::station::{Station, State};
    use decarq_core::Profile;

    /// The answer comes back from the thread, and an answer from before
    /// `clear` does not.
    #[test]
    fn an_old_answer_is_dropped() {
        let mut st = Station::new(Profile::P2400, "N0CALL").unwrap();
        st.state = State::Receiving;
        let looker = st.looker().unwrap();
        let mut look = Look::new();
        look.ask(looker, &vec![C32::ZERO; 3000]);
        let wait = |look: &mut Look| {
            for _ in 0..500 {
                if let Some(x) = look.take() {
                    return Some(x);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            None
        };
        assert_eq!(wait(&mut look).map(|x| x.is_none()), Some(true));
        look.ask(looker, &vec![C32::ZERO; 3000]);
        look.clear();
        assert!(wait(&mut look).is_none());
        // Not busy any more: a new question goes out.
        look.ask(looker, &vec![C32::ZERO; 3000]);
        assert!(wait(&mut look).is_some());
    }
}
