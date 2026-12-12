//! `decarq-chat`: chat and file transfer through a DecARQ modem.
//!
//! The program connects to the TCP interface of `decarq-gui` (see
//! `docs/HOST-API.md`). A line of text goes to the other station. A file goes
//! as a header line and then its bytes:
//!
//!   0x01 "FILE" name-in-percent-code size crc32-hex "\n" bytes
//!
//! Flags: --host H (127.0.0.1), --port P (8515; the data port is P + 1),
//! --dir D (where received files go; default `received`).
//!
//! Commands: /connect CALL, /disconnect, /send PATH, /wait SECONDS,
//! /wait sent, /help, /quit. `/wait` is for a script on standard input.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HELP: &str = "\
  text              send a line to the other station
  /connect CALL     call a station
  /disconnect       end the link
  /send PATH        send a file
  /wait SECONDS     wait (for scripts)
  /wait sent        wait until the other station has all data
  /quit             leave the program";

/// CRC-32 (IEEE 802.3), bit by bit.
fn crc32(crc: u32, bytes: &[u8]) -> u32 {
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
fn encode(name: &str) -> String {
    name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"._-".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn decode(text: &str) -> String {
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
fn target(dir: &Path, name: &str) -> PathBuf {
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

#[derive(Default)]
struct Shared {
    /// Bytes that the other station did not confirm: from BUFFER lines.
    /// `usize::MAX` after a write, until the modem reports.
    buffer: AtomicUsize,
    connected: AtomicBool,
    peer: Mutex<String>,
    call: Mutex<String>,
    closed: AtomicBool,
}

/// What comes in on the data port: lines of text, and files.
struct Incoming {
    dir: PathBuf,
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
    fn feed(&mut self, mut bytes: &[u8], peer: &str) {
        while !bytes.is_empty() {
            if let Some(f) = &mut self.file {
                let n = ((f.size - f.got).min(bytes.len() as u64)) as usize;
                let _ = f.out.write_all(&bytes[..n]);
                f.crc = crc32(f.crc, &bytes[..n]);
                f.got += n as u64;
                bytes = &bytes[n..];
                let tenth = f.got * 10 / f.size.max(1);
                if tenth > f.shown && f.got < f.size {
                    f.shown = tenth;
                    println!("  {}: {} %", f.name, tenth * 10);
                }
                if f.got == f.size {
                    let f = self.file.take().unwrap();
                    let s = f.start.elapsed().as_secs_f64().max(0.001);
                    if f.crc == f.want_crc {
                        println!("* file received: {} ({} bytes, {:.0} s, {:.0} bit/s)", f.path.display(), f.size, s, f.size as f64 * 8.0 / s);
                    } else {
                        println!("* file {} has a wrong checksum: it is kept as {}", f.name, f.path.display());
                    }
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
                Some(header) => self.open(header),
                None => println!("{peer}> {text}"),
            }
        }
    }

    fn open(&mut self, header: &str) {
        let w: Vec<&str> = header.split(' ').collect();
        let parsed = (w.len() == 3).then(|| Some((decode(w[0]), w[1].parse::<u64>().ok()?, u32::from_str_radix(w[2], 16).ok()?))).flatten();
        let Some((name, size, want_crc)) = parsed else {
            println!("* a file header that this program cannot read: {header}");
            return;
        };
        let _ = std::fs::create_dir_all(&self.dir);
        let path = target(&self.dir, &name);
        match std::fs::File::create(&path) {
            Ok(out) => {
                println!("* file comes in: {name}, {size} bytes");
                self.file = Some(FileIn { name, path, out, size, got: 0, crc: 0, want_crc, start: Instant::now(), shown: 0 });
                if size == 0 {
                    self.feed(&[], "");
                    let f = self.file.take().unwrap();
                    println!("* file received: {} (0 bytes)", f.path.display());
                }
            }
            Err(why) => println!("* cannot write {}: {why}", path.display()),
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("decarq-chat [--host H] [--port P] [--dir D]\n{HELP}");
        return;
    }
    let host = value("--host").unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = value("--port").and_then(|v| v.parse().ok()).unwrap_or(8515);
    let dir = PathBuf::from(value("--dir").unwrap_or_else(|| "received".to_string()));

    let open = |p: u16| TcpStream::connect((host.as_str(), p)).map_err(|e| format!("no modem on {host}:{p} ({e}). Start decarq-gui first."));
    let (mut control, mut data) = match (open(port), open(port + 1)) {
        (Ok(c), Ok(d)) => (c, d),
        (Err(why), _) | (_, Err(why)) => {
            eprintln!("{why}");
            std::process::exit(1);
        }
    };
    let _ = data.set_nodelay(true);
    let shared = Arc::new(Shared::default());

    // Events of the modem.
    {
        let (shared, stream) = (shared.clone(), control.try_clone().expect("socket"));
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let mut w = line.split_whitespace();
                match (w.next(), w.next(), w.next()) {
                    (Some("MYCALL"), Some(call), _) => {
                        *shared.call.lock().unwrap() = call.to_string();
                        println!("* modem of {call}. /help shows the commands.");
                    }
                    (Some("BUFFER"), Some(n), _) => shared.buffer.store(n.parse().unwrap_or(0), Ordering::SeqCst),
                    (Some("STATE"), Some(state), peer) => {
                        // A link that closes is still a link.
                        let was = shared.connected.swap(state == "CONNECTED" || state == "CLOSING", Ordering::SeqCst);
                        if let Some(p) = peer {
                            *shared.peer.lock().unwrap() = p.to_string();
                        }
                        let peer = shared.peer.lock().unwrap().clone();
                        match state {
                            "CONNECTED" if !was => println!("* connected to {peer}"),
                            "CALLING" => println!("* calls {peer}"),
                            "IDLE" if was => println!("* disconnected from {peer}"),
                            "IDLE" => println!("* not connected"),
                            _ => {}
                        }
                    }
                    (Some("ERROR"), _, _) => println!("* modem: {line}"),
                    _ => {}
                }
            }
            shared.closed.store(true, Ordering::SeqCst);
            println!("* the modem closed the connection");
        });
    }
    // Data from the other station.
    {
        let (shared, mut stream) = (shared.clone(), data.try_clone().expect("socket"));
        let mut incoming = Incoming { dir, line: Vec::new(), file: None };
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let peer = shared.peer.lock().unwrap().clone();
                incoming.feed(&buf[..n], &peer);
            }
        });
    }

    let mut write = |bytes: &[u8]| {
        shared.buffer.store(usize::MAX, Ordering::SeqCst);
        if data.write_all(bytes).is_err() {
            println!("* the modem closed the connection");
        }
    };
    let warn = |shared: &Shared| {
        if !shared.connected.load(Ordering::SeqCst) {
            println!("* not connected: the modem keeps this until a link is up");
        }
    };
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if shared.closed.load(Ordering::SeqCst) {
            break;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        let (cmd, rest) = line.split_once(' ').map_or((line, ""), |(a, b)| (a, b.trim()));
        match cmd {
            "" => {}
            "/quit" | "/exit" => break,
            "/help" => println!("{HELP}"),
            "/connect" if !rest.is_empty() => {
                let _ = control.write_all(format!("CONNECT {rest}\n").as_bytes());
            }
            "/disconnect" => {
                let _ = control.write_all(b"DISCONNECT\n");
            }
            "/wait" if rest == "sent" => {
                // The modem reports a buffer after each write; then it must be empty.
                while shared.buffer.load(Ordering::SeqCst) != 0 && !shared.closed.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            "/wait" => std::thread::sleep(Duration::from_secs_f64(rest.parse().unwrap_or(1.0))),
            "/send" if !rest.is_empty() => {
                let path = Path::new(rest.trim_matches('"'));
                match std::fs::read(path) {
                    Ok(bytes) => {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                        warn(&shared);
                        write(format!("\u{1}FILE {} {} {:08x}\n", encode(name), bytes.len(), crc32(0, &bytes)).as_bytes());
                        write(&bytes);
                        println!("* file goes out: {name}, {} bytes. /wait sent waits for the end.", bytes.len());
                    }
                    Err(why) => println!("* cannot read {}: {why}", path.display()),
                }
            }
            c if c.starts_with('/') => println!("* not a command: {line}\n{HELP}"),
            _ => {
                warn(&shared);
                write(format!("{line}\n").as_bytes());
                println!("{}> {line}", shared.call.lock().unwrap());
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
        let name = "my file (1) ü.txt";
        assert!(!encode(name).contains(' '));
        assert_eq!(decode(&encode(name)), name);
    }

    /// Text, a file in pieces, then text: the stream comes apart correctly,
    /// and a name with folders stays in the folder for received files.
    #[test]
    fn a_stream_with_text_and_a_file_comes_apart() {
        let dir = std::env::temp_dir().join(format!("decarq-chat-test-{}", std::process::id()));
        let body: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut stream = b"hello\n".to_vec();
        stream.extend(format!("\u{1}FILE {} {} {:08x}\n", encode("../up/data.bin"), body.len(), crc32(0, &body)).bytes());
        stream.extend(&body);
        stream.extend(b"bye\n");
        let mut incoming = Incoming { dir: dir.clone(), line: Vec::new(), file: None };
        for piece in stream.chunks(333) {
            incoming.feed(piece, "X");
        }
        assert!(incoming.file.is_none() && incoming.line.is_empty());
        assert_eq!(std::fs::read(dir.join("data.bin")).unwrap(), body);
        std::fs::remove_file(dir.join("data.bin")).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
