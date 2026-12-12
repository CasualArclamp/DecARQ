//! The chat protocol and the connection to the modem, for the window
//! (`decarq-chat`) and the console program (`decarq-chat-cli`).
//!
//! The modem is `decarq-gui`; its TCP interface is in `docs/HOST-API.md`. A
//! line of text goes to the other station as it is. A file goes as a header
//! line and then its bytes:
//!
//!   0x01 "FILE" name-in-percent-code size crc32-hex "\n" bytes

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// CRC-32 (IEEE 802.3), bit by bit.
pub fn crc32(crc: u32, bytes: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in bytes {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(c & 1));
        }
    }
    !c
}

/// A file name with only safe characters; all others as %XX.
pub fn encode(name: &str) -> String {
    name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"._-".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn decode(text: &str) -> String {
    let b = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// A path in `dir` for a received file: the name with no folders, and a
/// number added if a file of that name is there.
pub fn target(dir: &Path, name: &str) -> PathBuf {
    let name = Path::new(name).file_name().and_then(|n| n.to_str()).filter(|n| !n.is_empty() && *n != "..").unwrap_or("file").to_string();
    let mut path = dir.join(&name);
    let mut n = 1;
    while path.exists() {
        n += 1;
        let p = Path::new(&name);
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
        path = dir.join(match p.extension().and_then(|e| e.to_str()) {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        });
    }
    path
}

/// What the modem and the other station tell the program.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The connection to the modem is up or down.
    Tcp(bool),
    MyCall(String),
    /// `IDLE`, `CALLING`, `CONNECTED` or `CLOSING`, and the other station.
    State { state: String, peer: String },
    /// Bytes that the other station did not confirm yet.
    Buffer(usize),
    /// A line from the other station.
    Text(String),
    FileStart { name: String, size: u64 },
    FileProgress { name: String, got: u64, size: u64 },
    FileDone { name: String, path: PathBuf, size: u64, seconds: f64, ok: bool },
    Note(String),
    /// The bytes of the link as they are: only from [`Client::start_raw`].
    Bytes(Vec<u8>),
}

/// What comes in on the data port: lines of text, and files.
pub struct Incoming {
    pub dir: PathBuf,
    line: Vec<u8>,
    file: Option<FileIn>,
}

struct FileIn {
    name: String,
    path: PathBuf,
    out: std::fs::File,
    size: u64,
    got: u64,
    crc: u32,
    want_crc: u32,
    start: Instant,
    shown: u64,
}

impl Incoming {
    pub fn new(dir: PathBuf) -> Incoming {
        Incoming { dir, line: Vec::new(), file: None }
    }

    /// True between two items: no part of a line or a file waits.
    pub fn at_rest(&self) -> bool {
        self.file.is_none() && self.line.is_empty()
    }

    pub fn feed(&mut self, mut bytes: &[u8], emit: &mut dyn FnMut(Event)) {
        loop {
            if self.file.as_ref().is_some_and(|f| f.got == f.size) {
                let f = self.file.take().unwrap();
                emit(Event::FileDone { name: f.name, path: f.path, size: f.size, seconds: f.start.elapsed().as_secs_f64(), ok: f.crc == f.want_crc });
            }
            if bytes.is_empty() {
                return;
            }
            if let Some(f) = &mut self.file {
                let n = ((f.size - f.got).min(bytes.len() as u64)) as usize;
                let _ = f.out.write_all(&bytes[..n]);
                f.crc = crc32(f.crc, &bytes[..n]);
                f.got += n as u64;
                bytes = &bytes[n..];
                // Progress in steps of 2 %.
                let step = f.got * 50 / f.size.max(1);
                if step > f.shown {
                    f.shown = step;
                    emit(Event::FileProgress { name: f.name.clone(), got: f.got, size: f.size });
                }
                continue;
            }
            let Some(end) = bytes.iter().position(|&b| b == b'\n') else {
                self.line.extend_from_slice(bytes);
                return;
            };
            self.line.extend_from_slice(&bytes[..end]);
            bytes = &bytes[end + 1..];
            let line = std::mem::take(&mut self.line);
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches('\r');
            match text.strip_prefix("\u{1}FILE ") {
                Some(header) => self.open(header, emit),
                // 0x02 starts a line of another application (mail): not chat.
                None if text.starts_with('\u{2}') => {}
                None => emit(Event::Text(text.to_string())),
            }
        }
    }

    fn open(&mut self, header: &str, emit: &mut dyn FnMut(Event)) {
        let w: Vec<&str> = header.split(' ').collect();
        let parsed = (w.len() == 3).then(|| Some((decode(w[0]), w[1].parse::<u64>().ok()?, u32::from_str_radix(w[2], 16).ok()?))).flatten();
        let Some((name, size, want_crc)) = parsed else {
            emit(Event::Note(format!("a file header that this program cannot read: {header}")));
            return;
        };
        let _ = std::fs::create_dir_all(&self.dir);
        let path = target(&self.dir, &name);
        match std::fs::File::create(&path) {
            Ok(out) => {
                emit(Event::FileStart { name: name.clone(), size });
                self.file = Some(FileIn { name, path, out, size, got: 0, crc: 0, want_crc, start: Instant::now(), shown: 0 });
            }
            Err(why) => emit(Event::Note(format!("cannot write {}: {why}", path.display()))),
        }
    }
}

/// The connection to the modem. It connects again when the modem starts again.
pub struct Client {
    pub events: Mutex<Receiver<Event>>,
    out: Sender<Vec<u8>>,
    control: Arc<Mutex<Option<TcpStream>>>,
    data: Arc<Mutex<Option<TcpStream>>>,
    stop: Arc<AtomicBool>,
}

impl Client {
    /// `wake` runs after each event (a window uses it to draw again).
    pub fn start(host: &str, port: u16, dir: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Client {
        Client::open(host, port, Some(dir), wake)
    }

    /// As [`Client::start`], for an application with its own protocol: the
    /// bytes of the link come as [`Event::Bytes`].
    pub fn start_raw(host: &str, port: u16, wake: impl Fn() + Send + Sync + 'static) -> Client {
        Client::open(host, port, None, wake)
    }

    fn open(host: &str, port: u16, dir: Option<PathBuf>, wake: impl Fn() + Send + Sync + 'static) -> Client {
        let (tx, events) = channel();
        let (out, jobs) = channel::<Vec<u8>>();
        let control = Arc::new(Mutex::new(None::<TcpStream>));
        let data = Arc::new(Mutex::new(None::<TcpStream>));
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(wake);
        let emit = move |e: Event| {
            let _ = tx.send(e);
            wake();
        };
        // The writer: one job after the other, so a file and a line do not mix.
        {
            let (data, emit) = (data.clone(), emit.clone());
            std::thread::spawn(move || {
                for job in jobs {
                    let stream = data.lock().unwrap().as_ref().and_then(|s| s.try_clone().ok());
                    if !stream.is_some_and(|mut s| s.write_all(&job).is_ok()) {
                        emit(Event::Note("no modem: the data is not sent".to_string()));
                    }
                }
            });
        }
        {
            let (control, data, stop, host) = (control.clone(), data.clone(), stop.clone(), host.to_string());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let open = |p: u16| TcpStream::connect((host.as_str(), p)).ok();
                    let (Some(c), Some(d)) = (open(port), open(port + 1)) else {
                        std::thread::sleep(Duration::from_millis(700));
                        continue;
                    };
                    let _ = d.set_nodelay(true);
                    *control.lock().unwrap() = c.try_clone().ok();
                    *data.lock().unwrap() = d.try_clone().ok();
                    emit(Event::Tcp(true));
                    let reader = {
                        let (emit, mut d, dir) = (emit.clone(), d, dir.clone());
                        std::thread::spawn(move || {
                            let mut incoming = dir.map(Incoming::new);
                            let mut buf = [0u8; 4096];
                            while let Ok(n) = d.read(&mut buf) {
                                if n == 0 {
                                    break;
                                }
                                match &mut incoming {
                                    Some(i) => i.feed(&buf[..n], &mut |e| emit(e)),
                                    None => emit(Event::Bytes(buf[..n].to_vec())),
                                }
                            }
                        })
                    };
                    let mut peer = String::new();
                    for line in BufReader::new(&c).lines().map_while(Result::ok) {
                        let mut w = line.split_whitespace();
                        match (w.next(), w.next(), w.next()) {
                            (Some("MYCALL"), Some(call), _) => emit(Event::MyCall(call.to_string())),
                            (Some("BUFFER"), Some(n), _) => emit(Event::Buffer(n.parse().unwrap_or(0))),
                            (Some("STATE"), Some(state), p) => {
                                if let Some(p) = p {
                                    peer = p.to_string();
                                }
                                emit(Event::State { state: state.to_string(), peer: peer.clone() });
                            }
                            (Some("ERROR"), _, _) => emit(Event::Note(format!("modem: {line}"))),
                            _ => {}
                        }
                    }
                    *control.lock().unwrap() = None;
                    if let Some(d) = data.lock().unwrap().take() {
                        let _ = d.shutdown(Shutdown::Both);
                    }
                    let _ = reader.join();
                    emit(Event::Tcp(false));
                }
            });
        }
        Client { events: Mutex::new(events), out, control, data, stop }
    }

    /// A command line for the modem. False with no modem.
    pub fn command(&self, line: &str) -> bool {
        self.control.lock().unwrap().as_mut().is_some_and(|c| c.write_all(format!("{line}\n").as_bytes()).is_ok())
    }

    pub fn send_bytes(&self, bytes: Vec<u8>) {
        let _ = self.out.send(bytes);
    }

    pub fn send_text(&self, line: &str) {
        let _ = self.out.send(format!("{line}\n").into_bytes());
    }

    /// The name and the size of the file that goes out.
    pub fn send_file(&self, path: &Path) -> Result<(String, usize), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
        let mut job = format!("\u{1}FILE {} {} {:08x}\n", encode(&name), bytes.len(), crc32(0, &bytes)).into_bytes();
        let size = bytes.len();
        job.extend(bytes);
        let _ = self.out.send(job);
        Ok((name, size))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for s in [&self.control, &self.data] {
            if let Some(s) = s.lock().unwrap().take() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_crc32() {
        assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xCBF4_3926);
    }

    #[test]
    fn a_name_goes_through_the_header() {
        let name = "my file (1) \u{fc}.txt";
        assert!(!encode(name).contains(' '));
        assert_eq!(decode(&encode(name)), name);
    }

    /// Text, a file in pieces, an empty file, then text: the stream comes
    /// apart correctly, and a name with folders stays in the folder for
    /// received files.
    #[test]
    fn a_stream_with_text_and_files_comes_apart() {
        let dir = std::env::temp_dir().join(format!("decarq-chat-test-{}", std::process::id()));
        let body: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut stream = b"hello\n".to_vec();
        stream.extend(format!("\u{1}FILE {} {} {:08x}\n", encode("../up/data.bin"), body.len(), crc32(0, &body)).bytes());
        stream.extend(&body);
        stream.extend(b"\x01FILE empty 0 00000000\nbye\n");
        let mut incoming = Incoming::new(dir.clone());
        let mut events = Vec::new();
        for piece in stream.chunks(333) {
            incoming.feed(piece, &mut |e| events.push(e));
        }
        assert!(incoming.at_rest());
        assert_eq!(std::fs::read(dir.join("data.bin")).unwrap(), body);
        assert_eq!(events.first(), Some(&Event::Text("hello".to_string())));
        assert_eq!(events.last(), Some(&Event::Text("bye".to_string())));
        let done: Vec<bool> = events.iter().filter_map(|e| if let Event::FileDone { ok, .. } = e { Some(*ok) } else { None }).collect();
        assert_eq!(done, [true, true]);
        std::fs::remove_file(dir.join("data.bin")).unwrap();
        std::fs::remove_file(dir.join("empty")).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
