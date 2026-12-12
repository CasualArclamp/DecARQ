//! The internet gateway of a mailbox station (see `docs/MAIL.md`, part 2).
//!
//! - Out: a message for an address with `@` goes out through SMTP. Its
//!   `Reply-To` is the plus address of the radio user (`box+CALL@domain`).
//! - In: the gateway reads the mailbox on the internet with IMAP. The part
//!   after `+` is the callsign. Only a sender that the radio user wrote to
//!   before gets through (the accept list).
//!
//! The folders of the store: `internet-out` (the queue), `internet-sent`,
//! `internet-failed`, and `accept/<CALL>.txt`.

use crate::{Message, Store, folder, held, is_call};
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{SmtpTransport, Transport};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// The settings of the gateway: `gateway.txt` in the folder of the mailbox,
/// with one `key=value` in each line.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// The address of the mailbox on the internet, `name@domain`.
    pub address: String,
    pub user: String,
    pub password: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub imap_host: String,
    pub imap_port: u16,
    /// `false` is for a test server on this computer only.
    pub tls: bool,
    /// Seconds between two rounds.
    pub poll: u64,
    /// The largest text of an incoming message that goes on the air, bytes.
    pub max_bytes: usize,
    /// The largest number of outgoing messages in 24 hours.
    pub max_per_day: usize,
}

pub const EXAMPLE: &str = "\
# The internet gateway of this mailbox. Copy this file to gateway.txt.
# Use an account that is only for the gateway, with an app password.
address=mybox@gmail.com
user=mybox@gmail.com
password=
smtp_host=smtp.gmail.com
smtp_port=587
imap_host=imap.gmail.com
imap_port=993
poll=120
max_bytes=8000
max_per_day=100
";

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut c = Config { address: String::new(), user: String::new(), password: String::new(), smtp_host: String::new(), smtp_port: 587, imap_host: String::new(), imap_port: 993, tls: true, poll: 120, max_bytes: 8000, max_per_day: 100 };
        for (k, v) in text.lines().filter(|l| !l.trim_start().starts_with('#')).filter_map(|l| l.split_once('=')) {
            let v = v.trim();
            let number = || v.parse::<u64>().map_err(|_| format!("{k}: {v} is not a number"));
            match k.trim() {
                "address" => c.address = v.to_string(),
                "user" => c.user = v.to_string(),
                "password" => c.password = v.to_string(),
                "smtp_host" => c.smtp_host = v.to_string(),
                "smtp_port" => c.smtp_port = number()? as u16,
                "imap_host" => c.imap_host = v.to_string(),
                "imap_port" => c.imap_port = number()? as u16,
                "tls" => c.tls = v != "no",
                "poll" => c.poll = number()?.max(10),
                "max_bytes" => c.max_bytes = number()? as usize,
                "max_per_day" => c.max_per_day = number()? as usize,
                other => return Err(format!("{other} is not a setting")),
            }
        }
        if !is_address(&c.address) {
            return Err("address must be name@domain".to_string());
        }
        if c.user.is_empty() {
            c.user = c.address.clone();
        }
        for (name, value) in [("password", &c.password), ("smtp_host", &c.smtp_host), ("imap_host", &c.imap_host)] {
            if value.is_empty() {
                return Err(format!("{name} is empty"));
            }
        }
        if !c.tls && !["127.0.0.1", "localhost"].contains(&c.smtp_host.as_str()) {
            return Err("tls=no is only for a server on this computer".to_string());
        }
        Ok(c)
    }

    /// `Ok(None)` when the mailbox has no `gateway.txt`.
    pub fn load(dir: &Path) -> Result<Option<Config>, String> {
        match std::fs::read_to_string(dir.join("gateway.txt")) {
            Ok(text) => Config::parse(&text).map(Some),
            Err(_) => Ok(None),
        }
    }

    /// The address that an answer for `call` comes back to.
    pub fn plus(&self, call: &str) -> String {
        let (name, domain) = self.address.split_once('@').unwrap_or((&self.address, ""));
        format!("{name}+{}@{domain}", folder(call))
    }
}

/// True for an internet address that the gateway takes: `name@domain.tld`.
pub fn is_address(text: &str) -> bool {
    let Some((name, domain)) = text.split_once('@') else { return false };
    text.len() <= 100
        && !name.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && text.bytes().all(|b| b.is_ascii_graphic() && !b"@<>(),;:\\\"[]".contains(&b) || b == b'@')
        && text.bytes().filter(|&b| b == b'@').count() == 1
}

/// The addresses that `call` wrote to. Mail from the internet for `call`
/// gets through only from these.
pub fn accepted(store: &Store, call: &str) -> Vec<String> {
    std::fs::read_to_string(store.root.join("accept").join(format!("{}.txt", folder(call)))).unwrap_or_default().lines().map(str::to_string).collect()
}

pub fn accept(store: &Store, call: &str, address: &str) -> std::io::Result<()> {
    let address = address.to_ascii_lowercase();
    let mut all = accepted(store, call);
    if all.contains(&address) {
        return Ok(());
    }
    all.push(address);
    std::fs::create_dir_all(store.root.join("accept"))?;
    std::fs::write(store.root.join("accept").join(format!("{}.txt", folder(call))), all.join("\n"))
}

/// The callsign in a plus address of this mailbox, from the header lines of
/// a message (`To`, `Cc`, `Delivered-To`, in any of them).
pub fn call_of(header: &str, address: &str) -> Option<String> {
    let (name, domain) = address.split_once('@')?;
    let lower = header.to_ascii_lowercase();
    let (start, end) = (format!("{}+", name.to_ascii_lowercase()), format!("@{}", domain.to_ascii_lowercase()));
    let mut from = 0;
    while let Some(at) = lower[from..].find(&start) {
        let rest = &lower[from + at + start.len()..];
        if let Some(len) = rest.find(&end) {
            let call = rest[..len].to_ascii_uppercase().replace('_', "/");
            if is_call(&call) {
                return Some(call);
            }
        }
        from += at + start.len();
    }
    None
}

/// The text of an incoming message for the air: no quoted earlier message,
/// and not more than `max` bytes.
pub fn air_text(text: &str, max: usize) -> String {
    let mut out = String::new();
    for line in text.replace("\r\n", "\n").lines() {
        let t = line.trim();
        // The start of the quoted earlier message.
        if t.starts_with("-----Original Message") || (t.starts_with("On ") && t.ends_with("wrote:")) || (t.starts_with("Am ") && t.ends_with("schrieb:")) {
            break;
        }
        if t.starts_with('>') {
            continue;
        }
        out += line.trim_end();
        out.push('\n');
    }
    let mut out = out.trim().to_string();
    if out.len() > max {
        let mut cut = max;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out += "\n[The gateway cut the message here.]";
    }
    out
}

pub struct Gateway {
    pub cfg: Config,
    pub store: Store,
    /// The callsign of the mailbox station.
    pub call: String,
}

fn stamp() -> String {
    crate::date(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()))
}

impl Gateway {
    pub fn new(cfg: Config, store: Store, call: &str) -> Gateway {
        Gateway { cfg, store, call: call.to_ascii_uppercase() }
    }

    /// One round: send the queue, then read the mailbox on the internet.
    /// The result is the lines for the log.
    pub fn round(&self) -> Vec<String> {
        let mut log = self.send_queue();
        if let Err(why) = self.read_inbox(&mut log) {
            log.push(format!("gateway: cannot read the internet mailbox: {why}"));
        }
        log
    }

    fn sent_today(&self) -> usize {
        let Ok(dir) = std::fs::read_dir(self.store.root.join("internet-sent")) else { return 0 };
        let day = Duration::from_secs(86_400);
        dir.flatten().filter(|e| e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age < day))).count()
    }

    fn email(&self, m: &Message, to: &[String]) -> Result<lettre::Message, String> {
        let bad = |e: &dyn std::fmt::Display| e.to_string();
        let from = lettre::message::Mailbox::new(Some(format!("{} via DecARQ", m.from)), self.cfg.address.parse().map_err(|e| bad(&e))?);
        let mut b = lettre::Message::builder().from(from).reply_to(self.cfg.plus(&m.from).parse().map_err(|e| bad(&e))?).subject(m.subject.clone());
        for t in to {
            b = b.to(t.parse().map_err(|e| bad(&e))?);
        }
        let body = format!(
            "{}\n\n-- \nSent by amateur radio from {} through the DecARQ mailbox {}.\nYour answer goes on the air in clear text. Keep it short, with no attachments.\n",
            m.body.trim_end(),
            m.from,
            self.call
        );
        b.header(ContentType::TEXT_PLAIN).body(body).map_err(|e| bad(&e))
    }

    fn transport(&self) -> Result<SmtpTransport, String> {
        let c = &self.cfg;
        let b = if !c.tls {
            SmtpTransport::builder_dangerous(&c.smtp_host)
        } else if c.smtp_port == 465 {
            SmtpTransport::relay(&c.smtp_host).map_err(|e| e.to_string())?
        } else {
            SmtpTransport::starttls_relay(&c.smtp_host).map_err(|e| e.to_string())?
        };
        Ok(b.port(c.smtp_port).credentials(Credentials::new(c.user.clone(), c.password.clone())).timeout(Some(Duration::from_secs(30))).build())
    }

    fn send_queue(&self) -> Vec<String> {
        let mut log = Vec::new();
        let queue = self.store.list("internet-out");
        if queue.is_empty() {
            return log;
        }
        let transport = match self.transport() {
            Ok(t) => t,
            Err(why) => return vec![format!("gateway: no SMTP: {why}")],
        };
        let mut today = self.sent_today();
        for m in queue {
            if today >= self.cfg.max_per_day {
                log.push(format!("gateway: the limit of {} messages in 24 hours stops {}", self.cfg.max_per_day, m.id));
                break;
            }
            let to: Vec<String> = m.recipients().into_iter().filter(|t| is_address(t)).collect();
            let result = self.email(&m, &to).map_err(|why| (true, why)).and_then(|email| transport.send(&email).map_err(|e| (e.is_permanent(), e.to_string())));
            match result {
                Ok(_) => {
                    self.store.shift("internet-out", "internet-sent", &m.id);
                    // The file time is the time of the send, for the limit.
                    let _ = self.store.put("internet-sent", &m);
                    today += 1;
                    log.push(format!("gateway: {} from {} went out to {}", m.id, m.from, to.join(", ")));
                }
                // The server refused the message: tell the radio user.
                Err((true, why)) => {
                    self.store.shift("internet-out", "internet-failed", &m.id);
                    let note = Message::new(&self.call, &m.from, &format!("Not delivered: {}", m.subject), &format!("The mail server refused your message to {}.\n{why}", to.join(", ")));
                    let _ = self.store.put(&held(&m.from), &note);
                    log.push(format!("gateway: {} refused: {why}", m.id));
                }
                // A fault that can go away: the message stays in the queue.
                Err((false, why)) => {
                    log.push(format!("gateway: {} waits: {why}", m.id));
                    break;
                }
            }
        }
        log
    }

    fn read_inbox(&self, log: &mut Vec<String>) -> Result<(), String> {
        let c = &self.cfg;
        let bad = |e: imap::Error| e.to_string();
        if c.tls {
            let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
            let client = imap::connect((c.imap_host.as_str(), c.imap_port), &c.imap_host, &tls).map_err(bad)?;
            let mut session = client.login(&c.user, &c.password).map_err(|e| bad(e.0))?;
            self.read_session(&mut session, log)
        } else {
            let stream = std::net::TcpStream::connect((c.imap_host.as_str(), c.imap_port)).map_err(|e| e.to_string())?;
            let mut client = imap::Client::new(stream);
            client.read_greeting().map_err(bad)?;
            let mut session = client.login(&c.user, &c.password).map_err(|e| bad(e.0))?;
            self.read_session(&mut session, log)
        }
    }

    fn read_session<T: Read + Write>(&self, session: &mut imap::Session<T>, log: &mut Vec<String>) -> Result<(), String> {
        let bad = |e: imap::Error| e.to_string();
        session.select("INBOX").map_err(bad)?;
        let mut uids: Vec<u32> = session.uid_search("UNSEEN").map_err(bad)?.into_iter().collect();
        uids.sort_unstable();
        for uid in uids {
            let fetched = session.uid_fetch(uid.to_string(), "BODY.PEEK[]").map_err(bad)?;
            let line = match fetched.iter().find_map(|f| f.body()) {
                Some(raw) => self.take(raw),
                None => "gateway: a message with no content stays on the internet".to_string(),
            };
            log.push(line);
            // Each message is looked at one time only.
            session.uid_store(uid.to_string(), "+FLAGS (\\Seen)").map_err(bad)?;
        }
        let _ = session.logout();
        Ok(())
    }

    /// One message from the internet: to the radio user, or not. The result
    /// is the line for the log.
    pub fn take(&self, raw: &[u8]) -> String {
        let text = String::from_utf8_lossy(raw);
        let header = text.split("\r\n\r\n").next().unwrap_or("").split("\n\n").next().unwrap_or("");
        let Some(parsed) = mail_parser::MessageParser::default().parse(raw) else {
            return "gateway: a message that is not mail stays on the internet".to_string();
        };
        let Some(sender) = parsed.from().and_then(|a| a.first()).and_then(|a| a.address()).map(str::to_ascii_lowercase) else {
            return "gateway: a message with no sender stays on the internet".to_string();
        };
        let Some(call) = call_of(header, &self.cfg.address) else {
            return format!("gateway: mail from {sender} has no callsign in its address; it stays on the internet");
        };
        if sender == self.cfg.address.to_ascii_lowercase() || !accepted(&self.store, &call).contains(&sender) {
            return format!("gateway: {sender} is not on the accept list of {call}; the mail stays on the internet");
        }
        let body = air_text(&parsed.body_text(0).unwrap_or_default(), self.cfg.max_bytes);
        let mut m = Message::new(&sender, &call, parsed.subject().unwrap_or(""), &body);
        m.date = stamp();
        match self.store.put(&held(&call), &m) {
            Ok(()) => format!("gateway: mail from {sender} waits for {call} ({} bytes)", body.len()),
            Err(e) => format!("gateway: cannot keep mail for {call}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Frame, Mailbox, deflate};
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{Receiver, channel};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("decarq-gateway-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// An SMTP server for one message, on this computer. It gives what
    /// came after DATA.
    fn fake_smtp() -> (u16, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut lines = BufReader::new(stream).lines();
            out.write_all(b"220 test ESMTP\r\n").unwrap();
            let (mut data, mut in_data) = (String::new(), false);
            while let Some(Ok(line)) = lines.next() {
                if in_data {
                    if line == "." {
                        in_data = false;
                        tx.send(std::mem::take(&mut data)).unwrap();
                        out.write_all(b"250 OK\r\n").unwrap();
                    } else {
                        data += &line;
                        data.push('\n');
                    }
                    continue;
                }
                let verb = line.split(' ').next().unwrap_or("").to_ascii_uppercase();
                let answer: &[u8] = match verb.as_str() {
                    "EHLO" => b"250-test\r\n250 AUTH PLAIN LOGIN\r\n",
                    "AUTH" => b"235 OK\r\n",
                    "DATA" => {
                        in_data = true;
                        b"354 go\r\n"
                    }
                    "QUIT" => b"221 bye\r\n",
                    _ => b"250 OK\r\n",
                };
                out.write_all(answer).unwrap();
            }
        });
        (port, rx)
    }

    /// An IMAP server with these unseen messages, on this computer. It
    /// gives the UID of each message that gets the Seen flag.
    fn fake_imap(messages: Vec<String>) -> (u16, Receiver<u32>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let (stream, _): (TcpStream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            out.write_all(b"* OK ready\r\n").unwrap();
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let (tag, rest) = line.split_once(' ').unwrap();
                let upper = rest.to_ascii_uppercase();
                let number = || upper.split(' ').nth(2).and_then(|n| n.parse::<u32>().ok()).unwrap();
                let mut answer = Vec::new();
                if upper.starts_with("SELECT") {
                    answer.extend(format!("* {} EXISTS\r\n", messages.len()).bytes());
                } else if upper.starts_with("UID SEARCH") {
                    let all: Vec<String> = (1..=messages.len()).map(|n| n.to_string()).collect();
                    answer.extend(format!("* SEARCH {}\r\n", all.join(" ")).bytes());
                } else if upper.starts_with("UID FETCH") {
                    let n = number();
                    let m = &messages[n as usize - 1];
                    answer.extend(format!("* {n} FETCH (UID {n} BODY[] {{{}}}\r\n{m})\r\n", m.len()).bytes());
                } else if upper.starts_with("UID STORE") {
                    tx.send(number()).unwrap();
                } else if upper.starts_with("LOGOUT") {
                    answer.extend(b"* BYE\r\n");
                }
                answer.extend(format!("{tag} OK done\r\n").bytes());
                out.write_all(&answer).unwrap();
            }
        });
        (port, rx)
    }

    #[test]
    fn addresses_and_plus_addresses() {
        assert!(is_address("someone@example.com") && is_address("a.b+c@mail.example.org"));
        for bad in ["someone", "a@b", "a b@example.com", "a@@example.com", "<a@example.com>", "a@example.com,b@example.com", "@example.com"] {
            assert!(!is_address(bad), "{bad}");
        }
        let header = "Delivered-To: mybox+ab1cde@gmail.com\nTo: \"Radio\" <MyBox+AB1CDE@Gmail.com>\nFrom: x@example.com";
        assert_eq!(call_of(header, "mybox@gmail.com"), Some("AB1CDE".to_string()));
        assert_eq!(call_of("To: mybox+xy9zzz_p@gmail.com", "mybox@gmail.com"), Some("XY9ZZZ/P".to_string()));
        assert_eq!(call_of("To: mybox@gmail.com", "mybox@gmail.com"), None);
        assert_eq!(call_of("To: other+AB1CDE@gmail.com", "mybox@gmail.com"), None);
    }

    #[test]
    fn the_air_text_has_no_quoted_message_and_a_limit() {
        let text = "Yes, at 10:00.\r\n\r\nSee you.\r\n\r\nOn Sat, 12 Dec 2026, AB1CDE via DecARQ wrote:\r\n> Can I come?\r\n";
        assert_eq!(air_text(text, 8000), "Yes, at 10:00.\n\nSee you.");
        assert_eq!(air_text("one\n> old\ntwo", 8000), "one\ntwo");
        let long = air_text(&"ä".repeat(100), 21);
        assert!(long.starts_with(&"ä".repeat(10)) && long.ends_with("cut the message here.]") && !long.starts_with(&"ä".repeat(11)));
    }

    #[test]
    fn the_settings_file() {
        let c = Config::parse(EXAMPLE.replace("password=", "password=abcd efgh").as_str()).unwrap();
        assert_eq!((c.smtp_port, c.imap_port, c.tls, c.plus("AB1CDE/P").as_str()), (587, 993, true, "mybox+AB1CDE_P@gmail.com"));
        assert!(Config::parse(EXAMPLE).unwrap_err().contains("password"));
        assert!(Config::parse(&EXAMPLE.replace("password=", "password=x\ntls=no")).is_err());
    }

    /// A radio user writes to an internet address. The message goes out
    /// through SMTP. Two answers come in through IMAP: one from that address
    /// and one from a stranger. Only the first one waits for the radio user.
    #[test]
    fn mail_goes_out_and_only_an_accepted_answer_comes_in() {
        let root = scratch("flow");
        let mut mailbox = Mailbox::new(&root, "XY9ZZZ");
        let m = Message::new("ME", "Friend@Example.com, CD2EFG", "Visit on Saturday", "Can I come at 10:00?\n");
        let send = Frame::new("SEND", &[]).with(deflate(m.text().as_bytes()));
        assert_eq!(mailbox.handle("AB1CDE", &send).0[0].args, ["no proof of identity"]);
        mailbox.proved = true;
        assert_eq!(mailbox.handle("AB1CDE", &send).0[0].args, ["no internet gateway at this mailbox"]);
        mailbox.internet = true;
        mailbox.proved = true;
        assert_eq!(mailbox.handle("AB1CDE", &send).0[0].verb, "OK");
        assert_eq!(accepted(&mailbox.store, "AB1CDE"), ["friend@example.com"]);
        assert_eq!(mailbox.store.list("held/CD2EFG").len(), 1);

        let answer = |from: &str, text: &str| format!("From: Someone <{from}>\r\nTo: mybox+AB1CDE@example.net\r\nSubject: Re: Visit on Saturday\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n\r\nOn Sat, AB1CDE via DecARQ wrote:\r\n> Can I come at 10:00?\r\n");
        let (smtp_port, smtp) = fake_smtp();
        let (imap_port, seen) = fake_imap(vec![answer("friend@example.com", "Yes, at 10:00."), answer("stranger@example.org", "Buy now")]);
        let settings = format!("address=mybox@example.net\npassword=test\nsmtp_host=127.0.0.1\nsmtp_port={smtp_port}\nimap_host=127.0.0.1\nimap_port={imap_port}\ntls=no\n");
        let gateway = Gateway::new(Config::parse(&settings).unwrap(), mailbox.store.clone(), "XY9ZZZ");
        let log = gateway.round();

        let data = smtp.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("no SMTP data; log: {log:?}"));
        for part in ["Reply-To: mybox+AB1CDE@example.net", "To: Friend@Example.com", "Subject: Visit on Saturday", "Can I come at 10:00?", "Sent by amateur radio from AB1CDE through the DecARQ mailbox XY9ZZZ."] {
            assert!(data.contains(part), "{part} is not in:\n{data}");
        }
        assert!(data.contains("From: \"AB1CDE via DecARQ\" <mybox@example.net>") || data.contains("From: AB1CDE via DecARQ <mybox@example.net>"), "{data}");
        assert!(!data.contains("CD2EFG"), "a callsign recipient went to the internet:\n{data}");
        assert!(mailbox.store.list("internet-out").is_empty() && mailbox.store.list("internet-sent").len() == 1);

        assert_eq!((seen.recv().unwrap(), seen.recv().unwrap()), (1, 2), "log: {log:?}");
        let held = mailbox.store.list("held/AB1CDE");
        assert_eq!(held.len(), 1, "log: {log:?}");
        assert_eq!((held[0].from.as_str(), held[0].to.as_str(), held[0].subject.as_str(), held[0].body.as_str()), ("friend@example.com", "AB1CDE", "Re: Visit on Saturday", "Yes, at 10:00."));
        assert!(log.iter().any(|l| l.contains("stranger@example.org is not on the accept list of AB1CDE")), "{log:?}");
        // The radio user gets the answer at the next visit.
        let listing = &mailbox.handle("AB1CDE", &Frame::new("LIST", &[])).0[0];
        assert_eq!(listing.args, ["1"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
