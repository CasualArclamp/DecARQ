//! `decarq-mailbox`: the mailbox station. It runs next to a DecARQ modem and
//! answers each station that connects (see `docs/MAIL.md`).
//!
//! Flags: --host H (127.0.0.1), --port P (8515), --dir D (where the mail is).

use decarq_chat::{Client, Event};
use decarq_mail::gateway::{Config, EXAMPLE, Gateway};
use decarq_mail::{Frame, Mailbox, Parser, Store, date, default_dir};
use std::path::PathBuf;

fn stamp() -> String {
    date(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("decarq-mailbox [--host H] [--port P] [--dir D]");
        return;
    }
    let host = value("--host").unwrap_or_else(|| "127.0.0.1".to_string());
    let port: u16 = value("--port").and_then(|v| v.parse().ok()).unwrap_or(8515);
    let dir = value("--dir").map_or_else(|| default_dir("mailbox"), PathBuf::from);
    println!("mail folder: {}", dir.display());
    println!("waits for the modem on {host}:{port}");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("gateway-example.txt"), EXAMPLE);
    let config = match Config::load(&dir) {
        Ok(Some(c)) => {
            println!("internet gateway: {} (answers come to {})", c.address, c.plus("CALL"));
            Some(c)
        }
        Ok(None) => {
            println!("no internet gateway: there is no gateway.txt (see gateway-example.txt)");
            None
        }
        Err(why) => {
            println!("no internet gateway: gateway.txt: {why}");
            None
        }
    };

    let client = Client::start_raw(&host, port, || {});
    let mut mailbox: Option<Mailbox> = None;
    let mut parser = Parser::default();
    let (mut peer, mut linked) = (String::new(), false);
    let events = client.events.lock().unwrap();
    for e in events.iter() {
        match e {
            Event::Tcp(up) => println!("{}  modem {}", stamp(), if up { "connected" } else { "gone" }),
            Event::MyCall(call) => {
                println!("{}  mailbox of {call}", stamp());
                let mut m = Mailbox::new(dir.clone(), &call);
                m.internet = config.is_some();
                // One gateway thread, from the first time that the callsign is known.
                if let (Some(c), true) = (config.clone(), mailbox.is_none()) {
                    let gateway = Gateway::new(c, Store::new(dir.clone()), &call);
                    std::thread::spawn(move || {
                        loop {
                            for line in gateway.round() {
                                println!("{}  {line}", stamp());
                            }
                            std::thread::sleep(std::time::Duration::from_secs(gateway.cfg.poll));
                        }
                    });
                }
                mailbox = Some(m);
            }
            Event::State { state, peer: p } => {
                let now = state == "CONNECTED" || state == "CLOSING";
                if now && !linked {
                    println!("{}  {p} connects", stamp());
                    // A new station: no part of an old frame stays, and no proof.
                    parser = Parser::default();
                    if let Some(m) = mailbox.as_mut() {
                        m.proved = false;
                    }
                } else if !now && linked {
                    println!("{}  {peer} is gone", stamp());
                }
                linked = now;
                peer = p;
            }
            Event::Bytes(bytes) => {
                let Some(mailbox) = mailbox.as_mut() else { continue };
                for frame in parser.feed(&bytes) {
                    let (answer, line) = mailbox.handle(&peer, &frame);
                    println!("{}  {line}", stamp());
                    client.send_bytes(answer.iter().flat_map(Frame::encode).collect());
                }
            }
            _ => {}
        }
    }
}
