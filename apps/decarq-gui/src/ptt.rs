//! PTT: how the station keys the transmitter.
//!
//! - `None`: no PTT line. Use it with VOX, or for tests through audio cables.
//! - `Rigctld`: the `T 1` and `T 0` commands of Hamlib `rigctld`, over TCP.
//! - `Rts` and `Dtr`: a control line of a serial port.
//! - `Cat`: the CAT command of the radio (`crate::cat`), which also gives the
//!   frequency and the mode.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::cat::{Cat, Rig};

/// A CAT port: the serial port, or a fake radio.
pub trait Port: std::io::Read + std::io::Write + Send {}
impl<T: std::io::Read + std::io::Write + Send> Port for T {}

/// The CAT port of the radio.
pub type CatPort = Cat<Box<dyn Port>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Method {
    None,
    /// "host:port"; rigctld listens on 4532.
    Rigctld(String),
    Rts(String),
    Dtr(String),
    /// The radio, its serial port and the baud rate.
    Cat(Rig, String, u32),
}

impl Method {
    /// From the settings: `none`, `rigctld`, `rts`, `dtr`, `ft710` or
    /// `ic7300`, the address or the port name, and the CAT baud rate (0: the
    /// default of the radio).
    /// For the log.
    pub fn describe(&self) -> String {
        match self {
            Method::None => "none (VOX)".to_string(),
            Method::Rigctld(a) => format!("rigctld at {a}"),
            Method::Rts(p) => format!("RTS of {p}"),
            Method::Dtr(p) => format!("DTR of {p}"),
            Method::Cat(rig, p, baud) => format!("{} CAT on {p} at {baud} baud", rig.name()),
        }
    }

    pub fn from_parts(kind: &str, target: &str, baud: u32) -> Method {
        let cat = |rig: Rig| Method::Cat(rig, target.to_string(), if baud == 0 { rig.baud() } else { baud });
        match kind {
            "ft710" => cat(Rig::Ft710),
            "ic7300" => cat(Rig::Ic7300),
            "rigctld" => Method::Rigctld(if target.is_empty() { "127.0.0.1:4532".to_string() } else { target.to_string() }),
            "rts" => Method::Rts(target.to_string()),
            "dtr" => Method::Dtr(target.to_string()),
            _ => Method::None,
        }
    }
}

enum Line {
    None,
    Rig(TcpStream),
    Serial(Box<dyn serialport::SerialPort>, bool),
    Cat(CatPort),
}

pub struct Ptt {
    line: Line,
    pub keyed: bool,
}

impl Ptt {
    pub fn open(method: &Method) -> Result<Ptt, String> {
        let line = match method {
            Method::None => Line::None,
            Method::Rigctld(addr) => {
                let stream = TcpStream::connect(addr).map_err(|e| format!("rigctld at {addr}: {e}"))?;
                stream.set_read_timeout(Some(Duration::from_millis(500))).map_err(|e| e.to_string())?;
                stream.set_nodelay(true).map_err(|e| e.to_string())?;
                Line::Rig(stream)
            }
            Method::Rts(port) | Method::Dtr(port) => {
                let mut p = serialport::new(port, 9600).timeout(Duration::from_millis(100)).open().map_err(|e| format!("{port}: {e}"))?;
                // The two lines down at the start: an open port can raise them.
                p.write_request_to_send(false).map_err(|e| e.to_string())?;
                p.write_data_terminal_ready(false).map_err(|e| e.to_string())?;
                Line::Serial(p, matches!(method, Method::Rts(_)))
            }
            Method::Cat(rig, port, baud) => {
                let p: Box<dyn Port> = if std::env::var_os("DECARQ_FAKE_RADIO").is_some() {
                    // A check of the window with no radio (decarq-gui-test).
                    Box::new(crate::cat::fake::Radio::new(*rig))
                } else {
                    // A short read time limit: the CAT code waits by itself.
                    let mut p = serialport::new(port, *baud).timeout(Duration::from_millis(10)).open().map_err(|e| format!("{port}: {e}"))?;
                    // RTS and DTR down: a radio menu can make them key the radio.
                    p.write_request_to_send(false).map_err(|e| e.to_string())?;
                    p.write_data_terminal_ready(false).map_err(|e| e.to_string())?;
                    Box::new(p)
                };
                let mut cat = Cat::new(p, *rig);
                // The radio must answer before the station uses it.
                cat.freq().map_err(|e| format!("{} on {port} at {baud} baud: {e}", rig.name()))?;
                Line::Cat(cat)
            }
        };
        Ok(Ptt { line, keyed: false })
    }

    pub fn set(&mut self, on: bool) -> Result<(), String> {
        match &mut self.line {
            Line::None => {}
            Line::Rig(stream) => {
                stream.write_all(if on { b"T 1\n" } else { b"T 0\n" }).map_err(|e| e.to_string())?;
                let mut reply = String::new();
                BufReader::new(&*stream).read_line(&mut reply).map_err(|e| format!("rigctld: {e}"))?;
                if reply.trim() != "RPRT 0" {
                    return Err(format!("rigctld: {}", reply.trim()));
                }
            }
            Line::Serial(port, rts) => {
                if *rts { port.write_request_to_send(on) } else { port.write_data_terminal_ready(on) }.map_err(|e| e.to_string())?;
            }
            Line::Cat(cat) => cat.ptt(on)?,
        }
        self.keyed = on;
        Ok(())
    }

    /// The radio, when the PTT is by CAT.
    pub fn radio(&mut self) -> Option<&mut CatPort> {
        match &mut self.line {
            Line::Cat(cat) => Some(cat),
            _ => None,
        }
    }
}

impl Drop for Ptt {
    /// The transmitter never stays keyed when the station stops.
    fn drop(&mut self) {
        if self.keyed {
            let _ = self.set(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A fake rigctld: it records the commands and answers `RPRT 0`.
    #[test]
    fn rigctld_gets_key_and_unkey_and_a_drop_unkeys() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            let mut out = stream;
            loop {
                let mut line = String::new();
                if lines.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                got.push(line.trim().to_string());
                out.write_all(b"RPRT 0\n").unwrap();
            }
            got
        });
        let mut ptt = Ptt::open(&Method::Rigctld(addr)).unwrap();
        ptt.set(true).unwrap();
        ptt.set(false).unwrap();
        ptt.set(true).unwrap();
        drop(ptt);
        assert_eq!(server.join().unwrap(), ["T 1", "T 0", "T 1", "T 0"]);
    }
}
