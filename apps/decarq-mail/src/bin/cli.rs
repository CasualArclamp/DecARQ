//! `decarq-mail-cli`: mail for a user station, from a console.
//!
//!   decarq-mail-cli write --to CALL[,CALL] --subject TEXT (--body TEXT | --file PATH)
//!   decarq-mail-cli list [inbox|outbox|sent]
//!   decarq-mail-cli read ID
//!   decarq-mail-cli sync MAILBOX-CALL
//!
//! Flags: --host H (127.0.0.1), --port P (8515), --dir D (where the mail is),
//! --timeout SECONDS (600) for `sync`.

use decarq_chat::{Client, Event};
use decarq_mail::{Frame, Message, Parser, Store, Sync, default_dir, is_call};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}

fn sync(store: Store, host: &str, port: u16, mailbox: &str, timeout: f64) {
    let client = Client::start_raw(host, port, || {});
    let events = client.events.lock().unwrap();
    let mut sync = Sync::new(store);
    let mut parser = Parser::default();
    let (mut call, mut linked, mut asked) = (String::new(), false, false);
    let start = Instant::now();
    let send = |frames: Vec<Frame>| client.send_bytes(frames.iter().flat_map(Frame::encode).collect());
    loop {
        let left = timeout - start.elapsed().as_secs_f64();
        if left <= 0.0 {
            client.command("DISCONNECT");
            fail("no result in time");
        }
        let Ok(e) = events.recv_timeout(Duration::from_secs_f64(left.min(3.0))) else {
            if call.is_empty() && start.elapsed().as_secs_f64() > 3.0 {
                fail(&format!("no modem on {host}:{port}. Start decarq-gui first."));
            }
            continue;
        };
        match e {
            Event::MyCall(c) => {
                call = c;
                if !asked {
                    asked = true;
                    println!("{call} calls the mailbox {mailbox}");
                    client.command(&format!("CONNECT {mailbox}"));
                }
            }
            Event::State { state, .. } => match (state.as_str(), linked) {
                ("CONNECTED", false) => {
                    linked = true;
                    println!("connected");
                    let first = sync.start(&call, mailbox);
                    send(first);
                }
                ("IDLE", true) => break,
                _ => {}
            },
            Event::Bytes(bytes) => {
                for frame in parser.feed(&bytes) {
                    let answer = sync.on_frame(&frame);
                    send(answer);
                    if sync.report.done {
                        client.command("DISCONNECT");
                    }
                }
            }
            Event::Tcp(false) => fail("the modem closed the connection"),
            _ => {}
        }
    }
    let r = &sync.report;
    println!("sent {}, received {}, refused {}", r.sent.len(), r.received.len(), r.refused.len());
    if let Some(why) = &r.no_proof {
        println!("  the mailbox did not accept the proof of identity: {why}");
    }
    for (id, why) in &r.refused {
        println!("  refused {id}: {why}");
    }
    for id in &r.received {
        println!("  new: {id}");
    }
    if !r.done {
        fail("the link ended before the visit was complete");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let host = value("--host").unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = value("--port").and_then(|v| v.parse().ok()).unwrap_or(8515);
    let store = Store::new(value("--dir").map_or_else(|| default_dir("mail"), PathBuf::from));
    let show = |folder: &str| {
        for m in store.list(folder) {
            println!("{}  {}  {} -> {}  {}", m.id, m.date, m.from, m.to, m.subject);
        }
    };
    match (args.first().map(String::as_str), args.get(1).filter(|a| !a.starts_with("--"))) {
        (Some("write"), _) => {
            let to = value("--to").unwrap_or_else(|| fail("write: --to is necessary"));
            let body = match (value("--body"), value("--file")) {
                (Some(text), _) => text,
                (None, Some(path)) => std::fs::read_to_string(&path).unwrap_or_else(|e| fail(&format!("cannot read {path}: {e}"))),
                _ => fail("write: --body or --file is necessary"),
            };
            // The mailbox puts the callsign of the link in place of this name.
            let m = Message::new(&value("--from").unwrap_or_else(|| "ME".to_string()), &to, &value("--subject").unwrap_or_default(), &body);
            store.put("outbox", &m).unwrap_or_else(|e| fail(&format!("cannot write: {e}")));
            println!("in the outbox: {}", m.id);
        }
        (Some("list"), folder) => show(folder.map_or("inbox", String::as_str)),
        (Some("read"), Some(id)) => match ["inbox", "sent", "outbox"].iter().find_map(|f| store.get(f, id)) {
            Some(m) => println!("{}", m.text()),
            None => fail("no such message"),
        },
        (Some("sync"), Some(mailbox)) if is_call(mailbox) => {
            sync(store, &host, port, &mailbox.to_ascii_uppercase(), value("--timeout").and_then(|v| v.parse().ok()).unwrap_or(600.0));
        }
        _ => fail("decarq-mail-cli write|list|read|sync: see docs/MAIL.md"),
    }
}
