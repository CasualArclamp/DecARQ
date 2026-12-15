//! The TCP interface for applications (see `docs/HOST-API.md`).
//!
//! Two ports on 127.0.0.1: a command port with text lines, and a data port
//! with the bytes of the link. The engine that runs polls this module, so an
//! application stays connected when the engine starts again.

use decarq_link::station::State;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 8515;

pub enum HostCmd {
    /// The width of the next call.
    Width(decarq_core::Profile),
    Connect(String),
    Disconnect,
}

#[derive(Default)]
struct Inner {
    /// Bytes from the applications, not yet with the station.
    tx: Vec<u8>,
    cmds: Vec<HostCmd>,
    data: Vec<TcpStream>,
    control: Vec<TcpStream>,
    /// What the command clients know.
    state: String,
    buffer: usize,
    buffer_at: Option<Instant>,
    call: String,
}

pub struct Host {
    inner: Mutex<Inner>,
    /// The command port, or why there is none.
    pub port: Result<u16, String>,
}

static HOST: OnceLock<Host> = OnceLock::new();

/// The interface, if `start` made one.
pub fn get() -> Option<&'static Host> {
    HOST.get()
}

/// Opens the command port `port` and the data port `port + 1`.
pub fn start(port: u16) -> &'static Host {
    HOST.get_or_init(|| {
        let open = || -> std::io::Result<(TcpListener, TcpListener)> { Ok((TcpListener::bind(("127.0.0.1", port))?, TcpListener::bind(("127.0.0.1", port + 1))?)) };
        let listeners = open();
        let host = Host { inner: Mutex::default(), port: listeners.as_ref().map(|_| port).map_err(|e| format!("TCP port {port}: {e}")) };
        if let Ok((control, data)) = listeners {
            std::thread::spawn(move || accept(control, true));
            std::thread::spawn(move || accept(data, false));
        }
        host
    })
}

fn accept(listener: TcpListener, control: bool) {
    for stream in listener.incoming().flatten() {
        let Some(host) = get() else { return };
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let Ok(mut writer) = stream.try_clone() else { continue };
        {
            let mut g = host.inner.lock().unwrap();
            if control {
                // A new client gets the present state.
                let hello = format!("MYCALL {}\n{}\nBUFFER {}\n", g.call, if g.state.is_empty() { "STATE IDLE" } else { &g.state }, g.buffer);
                if writer.write_all(hello.as_bytes()).is_err() {
                    continue;
                }
                g.control.push(writer);
            } else {
                g.data.push(writer);
            }
        }
        std::thread::spawn(move || if control { read_control(stream, host) } else { read_data(stream, host) });
    }
}

fn read_control(stream: TcpStream, host: &Host) {
    let Ok(mut answer) = stream.try_clone() else { return };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let mut words = line.split_whitespace();
        let cmd = match (words.next().map(str::to_ascii_uppercase).as_deref(), words.next()) {
            (Some("CONNECT"), Some(call)) => HostCmd::Connect(call.to_ascii_uppercase()),
            (Some("DISCONNECT"), None) => HostCmd::Disconnect,
            (Some("WIDTH"), Some("500")) => HostCmd::Width(decarq_core::Profile::P500),
            (Some("WIDTH"), Some("2400")) => HostCmd::Width(decarq_core::Profile::P2400),
            (None, _) => continue,
            _ => {
                let _ = answer.write_all(format!("ERROR not a command: {line}\n").as_bytes());
                continue;
            }
        };
        host.inner.lock().unwrap().cmds.push(cmd);
    }
}

fn read_data(mut stream: TcpStream, host: &Host) {
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                // At most 4 MB wait here: more than that holds the client back.
                loop {
                    let mut g = host.inner.lock().unwrap();
                    if g.tx.len() < 4 << 20 {
                        g.tx.extend_from_slice(&buf[..n]);
                        break;
                    }
                    drop(g);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

fn to_all(clients: &mut Vec<TcpStream>, bytes: &[u8]) {
    clients.retain_mut(|c| c.write_all(bytes).is_ok());
}

impl Host {
    pub fn commands(&self) -> Vec<HostCmd> {
        std::mem::take(&mut self.inner.lock().unwrap().cmds)
    }

    /// Bytes from the applications for the other station.
    pub fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.inner.lock().unwrap().tx)
    }

    /// Bytes from the other station. False with no application on the data port.
    pub fn deliver(&self, bytes: &[u8]) -> bool {
        let mut g = self.inner.lock().unwrap();
        to_all(&mut g.data, bytes);
        !g.data.is_empty()
    }

    /// Tells the command clients what changed. `queue`: bytes that the other
    /// station did not confirm yet.
    pub fn status(&self, call: &str, state: State, peer: &str, queue: usize) {
        let mut g = self.inner.lock().unwrap();
        g.call = call.to_string();
        let line = match state {
            State::Idle => "STATE IDLE".to_string(),
            State::Calling => format!("STATE CALLING {peer}"),
            State::Closing => format!("STATE CLOSING {peer}"),
            _ => format!("STATE CONNECTED {peer}"),
        };
        let mut out = String::new();
        if line != g.state {
            g.state = line.clone();
            out += &line;
            out.push('\n');
        }
        let buffer = queue + g.tx.len();
        // At most four BUFFER lines a second, but an empty buffer at once.
        let due = g.buffer_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
        if buffer != g.buffer && (due || buffer == 0) {
            g.buffer = buffer;
            g.buffer_at = Some(Instant::now());
            out += &format!("BUFFER {buffer}\n");
        }
        if !out.is_empty() {
            to_all(&mut g.control, out.as_bytes());
        }
    }
}
