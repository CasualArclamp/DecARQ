//! Mail between stations through a mailbox station (see `docs/MAIL.md`).
//!
//! - [`Message`] and [`Store`]: messages as text files in folders.
//! - [`Frame`] and [`Parser`]: the mail protocol on the byte stream of the link.
//! - [`Mailbox`]: the mailbox station. It keeps mail for a callsign until that
//!   callsign connects.
//! - [`Sync`]: the user station. It sends its outbox and gets its mail.

pub mod gateway;
pub mod identity;

use decarq_chat::{crc32, decode, encode};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The largest message that a station accepts, bytes (not compressed).
pub const MAX_MESSAGE: usize = 256 * 1024;

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Date and time (UTC) from seconds since 1970, with the days-to-date
/// algorithm of H. Hinnant (public domain).
pub fn date(secs: u64) -> String {
    let days = (secs / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", secs / 3600 % 24, secs / 60 % 60)
}

/// True for a callsign as the modem takes it: letters, digits, `/` and `-`.
pub fn is_call(text: &str) -> bool {
    (3..=10).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/' || b == b'-') && text.bytes().any(|b| b.is_ascii_digit())
}

/// A callsign as a folder name.
pub(crate) fn folder(call: &str) -> String {
    call.to_ascii_uppercase().replace('/', "_")
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Message {
    pub id: String,
    pub from: String,
    /// Callsigns or internet addresses, with commas between them.
    pub to: String,
    pub date: String,
    pub subject: String,
    pub body: String,
}

impl Message {
    pub fn new(from: &str, to: &str, subject: &str, body: &str) -> Message {
        let secs = now_secs();
        let one_line = |t: &str| t.replace(['\r', '\n'], " ");
        let mut m = Message { id: String::new(), from: one_line(from), to: one_line(to), date: date(secs), subject: one_line(subject), body: body.replace("\r\n", "\n") };
        // The identifier is also a file name: letters and digits only.
        let name: String = from.chars().filter(char::is_ascii_alphanumeric).take(20).collect::<String>().to_ascii_uppercase();
        m.id = format!("{name}-{secs:x}-{:08x}", crc32(0, m.text().as_bytes()));
        m
    }

    /// The message as text: header lines, an empty line, the body.
    pub fn text(&self) -> String {
        format!("Message-ID: {}\nFrom: {}\nTo: {}\nDate: {}\nSubject: {}\n\n{}", self.id, self.from, self.to, self.date, self.subject, self.body)
    }

    pub fn parse(text: &str) -> Option<Message> {
        let (head, body) = text.split_once("\n\n").unwrap_or((text, ""));
        let mut m = Message { body: body.to_string(), ..Message::default() };
        for line in head.lines() {
            let (name, value) = line.split_once(':')?;
            let value = value.trim().to_string();
            match name.to_ascii_lowercase().as_str() {
                "message-id" => m.id = value,
                "from" => m.from = value,
                "to" => m.to = value,
                "date" => m.date = value,
                "subject" => m.subject = value,
                _ => {}
            }
        }
        // The identifier is a file name: no path characters.
        let safe = !m.id.is_empty() && m.id.len() <= 80 && m.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        (safe && !m.from.is_empty() && !m.to.is_empty()).then_some(m)
    }

    pub fn recipients(&self) -> Vec<String> {
        self.to.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
    }
}

/// Messages as `<id>.txt` files in the folders of a root folder.
#[derive(Clone)]
pub struct Store {
    pub root: PathBuf,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Store {
        Store { root: root.into() }
    }

    fn path(&self, folder: &str, id: &str) -> PathBuf {
        self.root.join(folder).join(format!("{id}.txt"))
    }

    pub fn put(&self, folder: &str, m: &Message) -> std::io::Result<()> {
        std::fs::create_dir_all(self.root.join(folder))?;
        std::fs::write(self.path(folder, &m.id), m.text())
    }

    pub fn get(&self, folder: &str, id: &str) -> Option<Message> {
        Message::parse(&std::fs::read_to_string(self.path(folder, id)).ok()?)
    }

    /// The messages of a folder, the oldest first.
    pub fn list(&self, folder: &str) -> Vec<Message> {
        let Ok(dir) = std::fs::read_dir(self.root.join(folder)) else { return Vec::new() };
        let mut all: Vec<(std::time::SystemTime, Message)> = dir
            .flatten()
            .filter_map(|e| {
                let m = Message::parse(&std::fs::read_to_string(e.path()).ok()?)?;
                Some((e.metadata().ok()?.modified().ok()?, m))
            })
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.id.cmp(&b.1.id)));
        all.into_iter().map(|a| a.1).collect()
    }

    pub fn remove(&self, folder: &str, id: &str) -> bool {
        std::fs::remove_file(self.path(folder, id)).is_ok()
    }

    pub fn shift(&self, from: &str, to: &str, id: &str) -> bool {
        let _ = std::fs::create_dir_all(self.root.join(to));
        std::fs::rename(self.path(from, id), self.path(to, id)).is_ok()
    }
}

pub(crate) fn deflate(bytes: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let _ = e.write_all(bytes);
    e.finish().unwrap_or_default()
}

/// `None` for bytes that are not a deflate stream, or that are too long.
fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(bytes).take(MAX_MESSAGE as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() <= MAX_MESSAGE).then_some(out)
}

/// One unit of the mail protocol:
///
///   0x02 "M " VERB { " " arg } " " length " " crc32 "\n" body
///
/// Each argument has `%XX` for each byte that is not a letter, a digit, `.`,
/// `_` or `-`. The body is `length` bytes, and the CRC-32 is that of the body.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub verb: String,
    pub args: Vec<String>,
    pub body: Vec<u8>,
}

impl Frame {
    pub fn new(verb: &str, args: &[&str]) -> Frame {
        Frame { verb: verb.to_string(), args: args.iter().map(|a| a.to_string()).collect(), body: Vec::new() }
    }

    pub fn with(mut self, body: Vec<u8>) -> Frame {
        self.body = body;
        self
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut line = format!("\u{2}M {}", self.verb);
        for a in &self.args {
            line.push(' ');
            line += &if a.is_empty() { "%".to_string() } else { encode(a) };
        }
        let mut out = format!("{line} {} {:08x}\n", self.body.len(), crc32(0, &self.body)).into_bytes();
        out.extend_from_slice(&self.body);
        out
    }

    fn arg(&self, i: usize) -> &str {
        self.args.get(i).map_or("", String::as_str)
    }
}

/// Takes the byte stream of the link apart. Lines of other applications
/// (chat) go by.
#[derive(Default)]
pub struct Parser {
    line: Vec<u8>,
    /// The frame that waits for its body, and the CRC-32 that it must have.
    open: Option<(Frame, usize, u32)>,
}

impl Parser {
    pub fn feed(&mut self, mut bytes: &[u8]) -> Vec<Frame> {
        let mut out = Vec::new();
        loop {
            if let Some((frame, len, crc)) = &mut self.open {
                let n = (*len - frame.body.len()).min(bytes.len());
                frame.body.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                if frame.body.len() < *len {
                    return out;
                }
                let (frame, _, crc) = (frame.clone(), *len, *crc);
                self.open = None;
                if crc32(0, &frame.body) == crc {
                    out.push(frame);
                }
                continue;
            }
            let Some(end) = bytes.iter().position(|&b| b == b'\n') else {
                self.line.extend_from_slice(bytes);
                // A line with no end is not mail: do not keep it all.
                if self.line.len() > 4096 {
                    self.line.clear();
                }
                return out;
            };
            self.line.extend_from_slice(&bytes[..end]);
            bytes = &bytes[end + 1..];
            let line = std::mem::take(&mut self.line);
            // The mark can come after bytes of another application that have
            // no line end (a chat file): look for the last mark in the line.
            let Some(at) = line.windows(3).rposition(|w| w == b"\x02M ") else { continue };
            let Ok(text) = std::str::from_utf8(&line[at + 3..]) else { continue };
            let mut words: Vec<&str> = text.split(' ').collect();
            if words.len() < 3 {
                continue;
            }
            let crc = u32::from_str_radix(words.pop().unwrap(), 16);
            let len = words.pop().unwrap().parse::<usize>();
            let (Ok(crc), Ok(len)) = (crc, len) else { continue };
            if len > MAX_MESSAGE + 1024 {
                continue;
            }
            let frame = Frame { verb: words[0].to_string(), args: words[1..].iter().map(|a| if *a == "%" { String::new() } else { decode(a) }).collect(), body: Vec::new() };
            self.open = Some((frame, len, crc));
        }
    }
}

/// The mailbox station. It answers each frame of the station that is
/// connected. The callsign of the link is the identity of that station.
pub struct Mailbox {
    pub store: Store,
    pub call: String,
    /// The mailbox has an internet gateway (see [`gateway`]).
    pub internet: bool,
    /// The station of the link gave its proof of identity (see [`identity`]).
    pub proved: bool,
}

/// The folder of the mail that waits for a callsign.
pub(crate) fn held(call: &str) -> String {
    format!("held/{}", folder(call))
}

impl Mailbox {
    pub fn new(root: impl Into<PathBuf>, call: &str) -> Mailbox {
        Mailbox { store: Store::new(root), call: call.to_ascii_uppercase(), internet: false, proved: false }
    }

    /// The answer to one frame of `peer`, and a line for the log.
    pub fn handle(&mut self, peer: &str, frame: &Frame) -> (Vec<Frame>, String) {
        let err = |why: &str| (vec![Frame::new("ERR", &[why])], format!("{peer}: {} refused: {why}", frame.verb));
        if !is_call(peer) {
            return err("no callsign");
        }
        if !self.proved && ["SEND", "LIST", "GET", "DEL"].contains(&frame.verb.as_str()) {
            return err("no proof of identity");
        }
        match frame.verb.as_str() {
            "HELLO" => (vec![Frame::new("HELLO", &[&self.call, "1"])], format!("{peer}: hello")),
            // Its answer has its own verbs, because the answers come in the sequence of the commands.
            "AUTH" => match identity::check(&self.store, &self.call, peer, frame, identity::now_ms()) {
                Ok(proof) => {
                    self.proved = true;
                    let first = if proof == identity::Proof::FirstKey { " (first key of this callsign, kept)" } else { "" };
                    (vec![Frame::new("AUTHOK", &[])], format!("{peer}: proof of identity{first}"))
                }
                Err(why) => (vec![Frame::new("AUTHERR", &[&why])], format!("{peer}: proof of identity refused: {why}")),
            },
            "SEND" => {
                let Some(mut m) = inflate(&frame.body).and_then(|b| String::from_utf8(b).ok()).and_then(|t| Message::parse(&t)) else {
                    return err("not a message");
                };
                // The link tells who the sender is, not the message.
                m.from = peer.to_ascii_uppercase();
                let to = m.recipients();
                if to.is_empty() || to.len() > 20 {
                    return err("no recipient, or more than 20");
                }
                if let Some(bad) = to.iter().find(|t| !is_call(t) && !gateway::is_address(t)) {
                    return if bad.contains('@') { err("not an address") } else { err("not a callsign") };
                }
                let (calls, addresses): (Vec<&String>, Vec<&String>) = to.iter().partition(|t| is_call(t));
                if !addresses.is_empty() && !self.internet {
                    return err("no internet gateway at this mailbox");
                }
                let mut done = calls.iter().try_for_each(|t| self.store.put(&held(t), &m));
                if !addresses.is_empty() {
                    // The answers of these addresses can come back to this station.
                    done = done.and_then(|()| addresses.iter().try_for_each(|a| gateway::accept(&self.store, &m.from, a))).and_then(|()| self.store.put("internet-out", &m));
                }
                if done.is_err() {
                    return err("mailbox cannot write");
                }
                (vec![Frame::new("OK", &[&m.id])], format!("{peer}: message {} for {}", m.id, to.join(", ")))
            }
            "LIST" => {
                let all = self.store.list(&held(peer));
                let text: String = all.iter().map(|m| format!("{} {} {} {}\n", m.id, m.text().len(), encode(&m.from), encode(&m.subject))).collect();
                (vec![Frame::new("LISTING", &[&all.len().to_string()]).with(text.into_bytes())], format!("{peer}: list, {} messages", all.len()))
            }
            "GET" => match self.store.get(&held(peer), frame.arg(0)) {
                Some(m) => (vec![Frame::new("MSG", &[&m.id]).with(deflate(m.text().as_bytes()))], format!("{peer}: gets {}", m.id)),
                None => err("no such message"),
            },
            "DEL" => {
                if self.store.remove(&held(peer), frame.arg(0)) {
                    (vec![Frame::new("OK", &[frame.arg(0)])], format!("{peer}: deletes {}", frame.arg(0)))
                } else {
                    err("no such message")
                }
            }
            "BYE" => (vec![Frame::new("BYE", &[])], format!("{peer}: bye")),
            _ => err("not a command"),
        }
    }
}

/// What a [`Sync`] did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub sent: Vec<String>,
    /// Messages that the mailbox refused, and why.
    pub refused: Vec<(String, String)>,
    pub received: Vec<String>,
    /// Why the mailbox did not accept the proof of identity.
    pub no_proof: Option<String>,
    pub done: bool,
}

/// The user station: one visit to a mailbox. It sends each message of
/// `outbox`, then it gets and deletes each message that the mailbox holds.
/// The folders are `outbox`, `sent` and `inbox`.
pub struct Sync {
    store: Store,
    out: Vec<Message>,
    to_get: Vec<String>,
    bye_sent: bool,
    pub report: Report,
}

impl Sync {
    pub fn new(store: Store) -> Sync {
        let out = store.list("outbox");
        Sync { store, out, to_get: Vec::new(), bye_sent: false, report: Report::default() }
    }

    /// How many messages are still to send, and still to get.
    pub fn left(&self) -> (usize, usize) {
        (self.out.len(), self.to_get.len())
    }

    /// The first frames, after the link is up. The commands go in groups, not
    /// one for each turn of the link, because each turn costs air time.
    /// `call` is this station, and `mailbox` is the station that it visits.
    pub fn start(&mut self, call: &str, mailbox: &str) -> Vec<Frame> {
        let mut frames = vec![Frame::new("HELLO", &["1"])];
        match identity::Identity::of(&self.store) {
            Ok(id) => frames.push(id.auth(mailbox, call, identity::now_ms())),
            Err(why) => self.report.no_proof = Some(why),
        }
        frames.extend(self.out.iter().map(|m| Frame::new("SEND", &[]).with(deflate(m.text().as_bytes()))));
        frames.push(Frame::new("LIST", &[]));
        frames
    }

    /// One answer to a GET is here. After the last one: delete what is safe
    /// on the disk here, and end the visit.
    fn got_one(&mut self) -> Vec<Frame> {
        if !self.to_get.is_empty() {
            return Vec::new();
        }
        let mut frames: Vec<Frame> = self.report.received.iter().map(|id| Frame::new("DEL", &[id])).collect();
        frames.extend(self.bye());
        frames
    }

    fn bye(&mut self) -> Vec<Frame> {
        if std::mem::replace(&mut self.bye_sent, true) { Vec::new() } else { vec![Frame::new("BYE", &[])] }
    }

    /// The answer to one frame of the mailbox. The mailbox answers the
    /// commands in their sequence.
    pub fn on_frame(&mut self, frame: &Frame) -> Vec<Frame> {
        match frame.verb.as_str() {
            // The answer to a SEND.
            "OK" | "ERR" if !self.out.is_empty() => {
                let m = self.out.remove(0);
                if frame.verb == "OK" {
                    self.store.shift("outbox", "sent", &m.id);
                    self.report.sent.push(m.id);
                } else {
                    self.report.refused.push((m.id, frame.arg(0).to_string()));
                }
                Vec::new()
            }
            "LISTING" => {
                self.to_get = String::from_utf8_lossy(&frame.body).lines().filter_map(|l| l.split(' ').next().map(str::to_string)).filter(|id| !id.is_empty()).collect();
                if self.to_get.is_empty() {
                    return self.bye();
                }
                self.to_get.iter().map(|id| Frame::new("GET", &[id])).collect()
            }
            // The answer to a GET.
            "MSG" | "ERR" if !self.to_get.is_empty() => {
                let id = self.to_get.remove(0);
                let message = if frame.verb == "MSG" { inflate(&frame.body).and_then(|b| String::from_utf8(b).ok()).and_then(|t| Message::parse(&t)) } else { None };
                match message {
                    Some(m) if m.id == id && self.store.put("inbox", &m).is_ok() => self.report.received.push(id),
                    _ => self.report.refused.push((id, "cannot read or keep the message".to_string())),
                }
                self.got_one()
            }
            "BYE" => {
                self.report.done = true;
                Vec::new()
            }
            "AUTHERR" => {
                self.report.no_proof = Some(frame.arg(0).to_string());
                Vec::new()
            }
            // The mailbox refused LIST: the visit has no more steps.
            "ERR" => self.bye(),
            // HELLO, AUTHOK, and the answers to DEL.
            _ => Vec::new(),
        }
    }
}

/// The default folder for mail: `%APPDATA%\DecARQ\<name>`.
pub fn default_dir(name: &str) -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| Path::new(".").to_path_buf()).join("DecARQ").join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("decarq-mail-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_date_is_right() {
        assert_eq!(date(0), "1970-01-01 00:00 UTC");
        assert_eq!(date(1_797_051_600), "2026-12-12 05:00 UTC");
        assert_eq!(date(951_782_400), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn a_message_goes_to_text_and_back() {
        let m = Message::new("ab1cde", "XY9ZZZ, CD2EFG", "Net on Sunday", "Line one\n\nLine three: with a colon\n");
        assert_eq!(Message::parse(&m.text()), Some(m.clone()));
        assert_eq!(m.recipients(), ["XY9ZZZ", "CD2EFG"]);
        assert!(Message::parse("Message-ID: ../x\nFrom: A\nTo: B\n\n").is_none());
    }

    #[test]
    fn frames_come_out_of_a_stream_with_chat_in_it() {
        let a = Frame::new("SEND", &[]).with(vec![0, 10, 2, 255, 10]);
        let b = Frame::new("ERR", &["no such message", ""]);
        let mut stream = b"hello from chat\n".to_vec();
        stream.extend(a.encode());
        stream.extend(b"\x01FILE x 3 00000000\nabc");
        stream.extend(b.encode());
        let mut parser = Parser::default();
        let got: Vec<Frame> = stream.chunks(7).flat_map(|c| parser.feed(c)).collect();
        assert_eq!(got, [a, b]);
    }

    /// Two user stations and a mailbox, with no radio: AB1CDE leaves a
    /// message for CD2EFG, and CD2EFG gets it at its visit.
    #[test]
    fn a_message_waits_at_the_mailbox_for_its_callsign() {
        let root = scratch("flow");
        let mut mailbox = Mailbox::new(root.join("box"), "XY9ZZZ");
        let visit = |mailbox: &mut Mailbox, call: &str, store: &Store| -> Report {
            let mut sync = Sync::new(store.clone());
            let mut parser = (Parser::default(), Parser::default());
            mailbox.proved = false;
            let mut to_box: Vec<u8> = sync.start(call, "XY9ZZZ").iter().flat_map(Frame::encode).collect();
            for _ in 0..50 {
                let mut to_user = Vec::new();
                for f in parser.0.feed(&to_box) {
                    to_user.extend(mailbox.handle(call, &f).0.iter().flat_map(Frame::encode));
                }
                to_box = parser.1.feed(&to_user).iter().flat_map(|f| sync.on_frame(f)).flat_map(|f| f.encode()).collect();
                if sync.report.done {
                    break;
                }
            }
            sync.report
        };

        let a = Store::new(root.join("a"));
        let m = Message::new("AB1CDE", "CD2EFG", "Hello", &"The quick brown fox. ".repeat(40));
        let internet = Message::new("AB1CDE", "someone@example.com", "To the internet", "x");
        a.put("outbox", &m).unwrap();
        a.put("outbox", &internet).unwrap();
        let report = visit(&mut mailbox, "AB1CDE", &a);
        assert!(report.done && report.received.is_empty());
        assert_eq!(report.sent, std::slice::from_ref(&m.id));
        assert_eq!(report.refused, [(internet.id.clone(), "no internet gateway at this mailbox".to_string())]);
        assert!(a.get("sent", &m.id).is_some() && a.get("outbox", &internet.id).is_some());

        // A station with another callsign does not see the message.
        let other = Store::new(root.join("other"));
        assert!(visit(&mut mailbox, "EF3GHI", &other).received.is_empty());

        let c = Store::new(root.join("c"));
        let report = visit(&mut mailbox, "CD2EFG", &c);
        assert_eq!(report.received, std::slice::from_ref(&m.id));
        assert_eq!(c.get("inbox", &m.id), Some(m.clone()));
        // The mailbox does not keep it, so a second visit gets nothing.
        assert!(visit(&mut mailbox, "CD2EFG", &c).received.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A station with a different key uses the callsign of AB1CDE. It gets
    /// no mail and it leaves no mail.
    #[test]
    fn a_false_station_gets_nothing() {
        let root = scratch("false");
        let mut mailbox = Mailbox::new(root.join("box"), "XY9ZZZ");
        let visit = |mailbox: &mut Mailbox, store: &Store| -> Report {
            mailbox.proved = false;
            let mut sync = Sync::new(store.clone());
            let mut parser = (Parser::default(), Parser::default());
            let mut to_box: Vec<u8> = sync.start("AB1CDE", "XY9ZZZ").iter().flat_map(Frame::encode).collect();
            for _ in 0..50 {
                let mut to_user = Vec::new();
                for f in parser.0.feed(&to_box) {
                    to_user.extend(mailbox.handle("AB1CDE", &f).0.iter().flat_map(Frame::encode));
                }
                to_box = parser.1.feed(&to_user).iter().flat_map(|f| sync.on_frame(f)).flat_map(|f| f.encode()).collect();
                if sync.report.done {
                    break;
                }
            }
            sync.report
        };
        let owner = Store::new(root.join("owner"));
        assert_eq!(visit(&mut mailbox, &owner).no_proof, None);
        let waits = Message::new("CD2EFG", "AB1CDE", "For the owner", "x");
        mailbox.store.put("held/AB1CDE", &waits).unwrap();

        let false_station = Store::new(root.join("false"));
        let forged = Message::new("AB1CDE", "CD2EFG", "Not from the owner", "x");
        false_station.put("outbox", &forged).unwrap();
        let report = visit(&mut mailbox, &false_station);
        assert!(report.done && report.sent.is_empty() && report.received.is_empty());
        assert_eq!(report.no_proof.as_deref(), Some("a different key is known for this callsign"));
        assert_eq!(report.refused, [(forged.id.clone(), "no proof of identity".to_string())]);
        assert!(mailbox.store.list("held/CD2EFG").is_empty() && false_station.get("outbox", &forged.id).is_some());

        std::thread::sleep(std::time::Duration::from_millis(2));
        let report = visit(&mut mailbox, &owner);
        assert_eq!((report.no_proof, report.received), (None, vec![waits.id]));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_mailbox_sets_the_sender_from_the_link() {
        let root = scratch("from");
        let mut mailbox = Mailbox::new(&root, "XY9ZZZ");
        mailbox.proved = true;
        let forged = Message::new("ZZ0FAKE", "CD2EFG", "s", "b");
        let (answer, _) = mailbox.handle("AB1CDE", &Frame::new("SEND", &[]).with(deflate(forged.text().as_bytes())));
        assert_eq!(answer[0].verb, "OK");
        assert_eq!(mailbox.store.list("held/CD2EFG")[0].from, "AB1CDE");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
