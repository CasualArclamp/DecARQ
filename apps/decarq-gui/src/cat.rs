//! CAT control of two radios over their USB serial port (Arclamp: "can you add
//! cat control for ft-710 and ic-7300"): PTT, the dial frequency, and the
//! data mode.
//!
//! - **Yaesu FT-710:** ASCII commands that end in `;`. `TX1;` keys, `TX0;`
//!   unkeys. `FA;` reads VFO-A as `FA` and 9 digits in Hz; `FA` and 9 digits
//!   sets it. `MD0C;` selects DATA-U on the main side. The Enhanced COM port
//!   of the USB cable, 38400 baud by default (radio menu CAT RATE).
//! - **Icom IC-7300:** CI-V frames `FE FE to from cmd data FD`, the radio at
//!   94h, the PC at E0h. `1C 00 01` keys, `1C 00 00` unkeys. `03` reads the
//!   frequency as 5 BCD bytes, least significant first; `05` and 5 bytes
//!   sets it. `06 01 01` selects USB with filter 1, then `1A 06 01 01` sets
//!   the data mode (USB DATA). The USB COM port, 115200 baud by default (radio
//!   menu CI-V USB Baud Rate). The radio answers `FB` (good) or `FA` (no
//!   good), and it can send frames of its own (CI-V Transceive), which the
//!   station passes over.
//!
//! The transmit audio comes from the USB sound card only when the radio menu
//! selects it for the data mode: FT-710 DATA MOD SOURCE = USB (REAR on some
//! firmware), IC-7300 DATA MOD = USB.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rig {
    Ft710,
    Ic7300,
}

impl Rig {
    pub fn name(self) -> &'static str {
        match self {
            Rig::Ft710 => "FT-710",
            Rig::Ic7300 => "IC-7300",
        }
    }

    /// The default baud rate of the USB serial port.
    pub fn baud(self) -> u32 {
        match self {
            Rig::Ft710 => 38_400,
            Rig::Ic7300 => 115_200,
        }
    }

    /// The name of the data mode on the radio.
    pub fn data_mode(self) -> &'static str {
        match self {
            Rig::Ft710 => "DATA-U",
            Rig::Ic7300 => "USB DATA",
        }
    }
}

const ICOM_RADIO: u8 = 0x94;
const ICOM_PC: u8 = 0xE0;
/// The longest wait for an answer.
const ANSWER: Duration = Duration::from_millis(500);

pub struct Cat<P: Read + Write> {
    port: P,
    pub rig: Rig,
}

impl<P: Read + Write> Cat<P> {
    pub fn new(port: P, rig: Rig) -> Cat<P> {
        Cat { port, rig }
    }

    pub fn ptt(&mut self, on: bool) -> Result<(), String> {
        match self.rig {
            Rig::Ft710 => self.yaesu_set(if on { "TX1;" } else { "TX0;" }),
            Rig::Ic7300 => self.icom_set(&[0x1C, 0x00, u8::from(on)]),
        }
    }

    /// The dial frequency, Hz.
    pub fn freq(&mut self) -> Result<u64, String> {
        match self.rig {
            Rig::Ft710 => {
                let reply = self.yaesu_ask("FA;", "FA")?;
                reply.parse().map_err(|_| format!("FT-710: bad frequency {reply:?}"))
            }
            Rig::Ic7300 => {
                let data = self.icom_ask(&[0x03], 0x03)?;
                bcd_hz(&data).ok_or_else(|| format!("IC-7300: bad frequency {data:02X?}"))
            }
        }
    }

    pub fn set_freq(&mut self, hz: u64) -> Result<(), String> {
        if !(30_000..=74_000_000).contains(&hz) {
            return Err(format!("{hz} Hz is outside the radio"));
        }
        match self.rig {
            Rig::Ft710 => self.yaesu_set(&format!("FA{hz:09};")),
            Rig::Ic7300 => {
                let mut cmd = vec![0x05];
                cmd.extend_from_slice(&hz_bcd(hz));
                self.icom_set(&cmd)
            }
        }
    }

    /// Upper sideband with the data input: DATA-U or USB DATA.
    pub fn set_data_mode(&mut self) -> Result<(), String> {
        match self.rig {
            Rig::Ft710 => self.yaesu_set("MD0C;"),
            Rig::Ic7300 => {
                self.icom_set(&[0x06, 0x01, 0x01])?;
                self.icom_set(&[0x1A, 0x06, 0x01, 0x01])
            }
        }
    }

    /// A Yaesu set command has no answer. A wrong one gives `?;`, so the
    /// station reads the frequency after it to see that the radio is there.
    fn yaesu_set(&mut self, cmd: &str) -> Result<(), String> {
        self.drain();
        self.port.write_all(cmd.as_bytes()).map_err(|e| format!("FT-710: {e}"))?;
        self.port.flush().map_err(|e| format!("FT-710: {e}"))?;
        // A `?;` comes at once; no answer is the good case.
        match self.read_until(b';', Duration::from_millis(60)) {
            Ok(r) if r == b"?;" => Err(format!("FT-710 did not take {cmd}")),
            _ => Ok(()),
        }
    }

    /// Sends a Yaesu read command and gives the text after `head`.
    fn yaesu_ask(&mut self, cmd: &str, head: &str) -> Result<String, String> {
        self.drain();
        self.port.write_all(cmd.as_bytes()).map_err(|e| format!("FT-710: {e}"))?;
        self.port.flush().map_err(|e| format!("FT-710: {e}"))?;
        let end = Instant::now() + ANSWER;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let reply = self.read_until(b';', left).map_err(|_| "FT-710: no answer".to_string())?;
            let text = String::from_utf8_lossy(&reply).to_string();
            if text == "?;" {
                return Err(format!("FT-710 did not take {cmd}"));
            }
            if let Some(rest) = text.strip_prefix(head) {
                return Ok(rest.trim_end_matches(';').to_string());
            }
        }
    }

    fn icom_frame(cmd: &[u8]) -> Vec<u8> {
        let mut f = vec![0xFE, 0xFE, ICOM_RADIO, ICOM_PC];
        f.extend_from_slice(cmd);
        f.push(0xFD);
        f
    }

    /// The next frame from the radio to the PC, as `cmd data`. Echoes of our
    /// own frames and frames to other addresses are passed over.
    fn icom_reply(&mut self, end: Instant) -> Result<Vec<u8>, String> {
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let raw = self.read_until(0xFD, left).map_err(|_| "IC-7300: no answer".to_string())?;
            let Some(start) = raw.windows(2).position(|w| w == [0xFE, 0xFE]) else { continue };
            let f = &raw[start + 2..raw.len() - 1];
            if f.len() >= 3 && f[0] == ICOM_PC && f[1] == ICOM_RADIO {
                return Ok(f[2..].to_vec());
            }
        }
    }

    fn icom_set(&mut self, cmd: &[u8]) -> Result<(), String> {
        self.drain();
        self.port.write_all(&Self::icom_frame(cmd)).map_err(|e| format!("IC-7300: {e}"))?;
        self.port.flush().map_err(|e| format!("IC-7300: {e}"))?;
        let end = Instant::now() + ANSWER;
        loop {
            match self.icom_reply(end)?.as_slice() {
                [0xFB] => return Ok(()),
                [0xFA] => return Err(format!("IC-7300 did not take {cmd:02X?}")),
                _ => {}
            }
        }
    }

    fn icom_ask(&mut self, cmd: &[u8], want: u8) -> Result<Vec<u8>, String> {
        self.drain();
        self.port.write_all(&Self::icom_frame(cmd)).map_err(|e| format!("IC-7300: {e}"))?;
        self.port.flush().map_err(|e| format!("IC-7300: {e}"))?;
        let end = Instant::now() + ANSWER;
        loop {
            let r = self.icom_reply(end)?;
            if r.first() == Some(&want) {
                return Ok(r[1..].to_vec());
            }
            if r == [0xFA] {
                return Err(format!("IC-7300 did not take {cmd:02X?}"));
            }
        }
    }

    /// Bytes up to and with `end`, or an error at the time limit.
    fn read_until(&mut self, end: u8, limit: Duration) -> Result<Vec<u8>, ()> {
        let stop = Instant::now() + limit;
        let mut out = Vec::new();
        let mut byte = [0u8; 1];
        while Instant::now() < stop {
            match self.port.read(&mut byte) {
                Ok(1) => {
                    out.push(byte[0]);
                    if byte[0] == end {
                        return Ok(out);
                    }
                }
                Ok(_) => std::thread::sleep(Duration::from_millis(2)),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {}
                Err(_) => return Err(()),
            }
        }
        Err(())
    }

    /// Old bytes in the port (frames that the radio sent of its own) go.
    /// The serial port has a short read time limit, so this is quick.
    fn drain(&mut self) {
        let mut buf = [0u8; 64];
        for _ in 0..64 {
            match self.port.read(&mut buf) {
                Ok(n) if n > 0 => {}
                _ => return,
            }
        }
    }
}

/// 5 BCD bytes, least significant first, to Hz.
fn bcd_hz(b: &[u8]) -> Option<u64> {
    if b.len() != 5 {
        return None;
    }
    let mut hz = 0u64;
    for &x in b.iter().rev() {
        let (hi, lo) = (x >> 4, x & 15);
        if hi > 9 || lo > 9 {
            return None;
        }
        hz = hz * 100 + u64::from(hi) * 10 + u64::from(lo);
    }
    Some(hz)
}

fn hz_bcd(mut hz: u64) -> [u8; 5] {
    let mut b = [0u8; 5];
    for x in &mut b {
        let two = (hz % 100) as u8;
        *x = ((two / 10) << 4) | (two % 10);
        hz /= 100;
    }
    b
}

pub mod fake {
    //! Fake radios for the tests and for `decarq-gui-test` with
    //! `DECARQ_FAKE_RADIO=1`: they take the commands of the real ones and
    //! answer as the manuals give. No radio is keyed.
    use super::*;
    use std::collections::VecDeque;

    pub struct Radio {
        pub rig: Rig,
        pub hz: u64,
        pub keyed: bool,
        /// Mode as the radio shows it.
        pub mode: String,
        pub log: Vec<String>,
        pending: Vec<u8>,
        out: VecDeque<u8>,
        /// The IC-7300 sends a frame of its own (Transceive) at the start.
        pub chatty: bool,
        /// A CI-V echo of each frame from the PC.
        pub echo: bool,
    }

    impl Radio {
        pub fn new(rig: Rig) -> Radio {
            Radio { rig, hz: 7_047_500, keyed: false, mode: "LSB".into(), log: Vec::new(), pending: Vec::new(), out: VecDeque::new(), chatty: false, echo: false }
        }

        fn yaesu(&mut self, cmd: &str) {
            self.log.push(cmd.to_string());
            let reply = match cmd {
                "TX1;" => {
                    self.keyed = true;
                    None
                }
                "TX0;" => {
                    self.keyed = false;
                    None
                }
                "FA;" => Some(format!("FA{:09};", self.hz)),
                "MD0C;" => {
                    self.mode = "DATA-U".into();
                    None
                }
                c if c.starts_with("FA") && c.len() == 12 => {
                    self.hz = c[2..11].parse().unwrap();
                    None
                }
                _ => Some("?;".to_string()),
            };
            if let Some(r) = reply {
                self.out.extend(r.bytes());
            }
        }

        fn icom(&mut self, f: &[u8]) {
            if self.echo {
                self.out.extend(f);
            }
            assert_eq!(&f[..4], &[0xFE, 0xFE, 0x94, 0xE0]);
            let cmd = &f[4..f.len() - 1];
            self.log.push(format!("{cmd:02X?}"));
            let ok: Vec<u8> = match cmd {
                [0x1C, 0x00, on] => {
                    self.keyed = *on == 1;
                    vec![0xFB]
                }
                [0x03] => {
                    let mut r = vec![0x03];
                    r.extend_from_slice(&hz_bcd(self.hz));
                    r
                }
                [0x05, rest @ ..] => {
                    self.hz = bcd_hz(rest).unwrap();
                    vec![0xFB]
                }
                [0x06, 0x01, 0x01] => {
                    self.mode = "USB".into();
                    vec![0xFB]
                }
                [0x1A, 0x06, 0x01, 0x01] if self.mode == "USB" => {
                    self.mode = "USB DATA".into();
                    vec![0xFB]
                }
                _ => vec![0xFA],
            };
            self.out.extend([0xFE, 0xFE, 0xE0, 0x94]);
            self.out.extend(ok);
            self.out.push_back(0xFD);
        }
    }

    impl Write for Radio {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            for &b in buf {
                self.pending.push(b);
                let end = match self.rig {
                    Rig::Ft710 => b';',
                    Rig::Ic7300 => 0xFD,
                };
                if b == end {
                    let f = std::mem::take(&mut self.pending);
                    match self.rig {
                        Rig::Ft710 => self.yaesu(&String::from_utf8_lossy(&f)),
                        Rig::Ic7300 => self.icom(&f),
                    }
                }
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Read for Radio {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.chatty {
                // A frequency broadcast to all (address 00), as Transceive sends.
                self.chatty = false;
                self.out.extend([0xFE, 0xFE, 0x00, 0x94, 0x00, 0x00, 0x50, 0x10, 0x14, 0x00, 0xFD]);
            }
            match self.out.pop_front() {
                Some(b) if !buf.is_empty() => {
                    buf[0] = b;
                    Ok(1)
                }
                _ => Err(std::io::ErrorKind::TimedOut.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Radio;
    use super::*;

    #[test]
    fn bcd_goes_both_ways() {
        assert_eq!(hz_bcd(14_105_000), [0x00, 0x50, 0x10, 0x14, 0x00]);
        assert_eq!(bcd_hz(&[0x00, 0x50, 0x10, 0x14, 0x00]), Some(14_105_000));
        assert_eq!(bcd_hz(&hz_bcd(3_583_250)), Some(3_583_250));
        assert_eq!(bcd_hz(&[0x0A, 0, 0, 0, 0]), None);
    }

    /// Each rig: key and unkey, read and set the frequency, data mode. The
    /// IC-7300 also with the CI-V echo on and a Transceive frame in the way.
    #[test]
    fn each_rig_takes_the_commands() {
        for (rig, echo) in [(Rig::Ft710, false), (Rig::Ic7300, false), (Rig::Ic7300, true)] {
            let mut radio = Radio::new(rig);
            radio.echo = echo;
            radio.chatty = rig == Rig::Ic7300;
            let mut cat = Cat::new(radio, rig);
            assert_eq!(cat.freq().unwrap(), 7_047_500, "{rig:?}");
            cat.set_freq(14_105_000).unwrap();
            assert_eq!(cat.freq().unwrap(), 14_105_000, "{rig:?}");
            cat.set_data_mode().unwrap();
            assert_eq!(cat.port.mode, rig.data_mode());
            cat.ptt(true).unwrap();
            assert!(cat.port.keyed);
            cat.ptt(false).unwrap();
            assert!(!cat.port.keyed);
            assert!(cat.set_freq(200_000_000).is_err());
        }
    }

    #[test]
    fn the_ft710_commands_are_the_manual_ones() {
        let mut cat = Cat::new(Radio::new(Rig::Ft710), Rig::Ft710);
        cat.set_freq(3_583_250).unwrap();
        cat.set_data_mode().unwrap();
        cat.ptt(true).unwrap();
        cat.ptt(false).unwrap();
        assert_eq!(cat.port.log, ["FA003583250;", "MD0C;", "TX1;", "TX0;"]);
    }
}
