//! The proof of identity of a user station (see `docs/MAIL.md`).
//!
//! A user station has an Ed25519 key. At each visit it signs the callsign of
//! the mailbox, its own callsign and the time. The mailbox keeps the first
//! public key that it sees for a callsign. After that, only a station with
//! that key can use the callsign.
//!
//! The signature tells who the sender is. It hides nothing: the messages
//! stay in clear.

use crate::{Frame, Store, folder};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

/// The mailbox accepts a time that is this near to its own clock, ms.
pub const CLOCK_WINDOW_MS: u64 = 15 * 60 * 1000;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64 with the URL alphabet and no padding (RFC 4648, section 5). Each
/// character goes into a frame argument as it is.
pub fn b64(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

pub fn un_b64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let symbols: Vec<u32> = text.bytes().map(|c| ALPHABET.iter().position(|&a| a == c).map(|p| p as u32)).collect::<Option<_>>()?;
    for chunk in symbols.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let n = chunk.iter().fold(0u32, |n, &s| n << 6 | s) << (6 * (4 - chunk.len()));
        out.extend((0..chunk.len() - 1).map(|i| (n >> (16 - 8 * i)) as u8));
    }
    Some(out)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The bytes that the user station signs.
fn statement(mailbox: &str, call: &str, time_ms: u64) -> Vec<u8> {
    format!("DecARQ mail visit\n{}\n{}\n{time_ms}", mailbox.to_ascii_uppercase(), call.to_ascii_uppercase()).into_bytes()
}

/// The key of a user station: `identity.key` in its mail folder.
pub struct Identity {
    key: SigningKey,
}

impl Identity {
    /// The key of the mail folder. The first call makes it.
    pub fn of(store: &Store) -> Result<Identity, String> {
        let path = store.root.join("identity.key");
        if let Ok(text) = std::fs::read_to_string(&path) {
            let secret: [u8; 32] = un_b64(text.trim()).and_then(|b| b.try_into().ok()).ok_or("identity.key is damaged")?;
            return Ok(Identity { key: SigningKey::from_bytes(&secret) });
        }
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|e| format!("no random numbers: {e}"))?;
        std::fs::create_dir_all(&store.root).and_then(|()| std::fs::write(&path, b64(&secret))).map_err(|e| format!("cannot write identity.key: {e}"))?;
        Ok(Identity { key: SigningKey::from_bytes(&secret) })
    }

    pub fn public(&self) -> String {
        b64(self.key.verifying_key().as_bytes())
    }

    /// `AUTH public-key time signature`, for a visit of `call` to `mailbox`.
    pub fn auth(&self, mailbox: &str, call: &str, time_ms: u64) -> Frame {
        let signature = self.key.sign(&statement(mailbox, call, time_ms));
        Frame::new("AUTH", &[&self.public(), &time_ms.to_string(), &b64(&signature.to_bytes())])
    }
}

/// What the mailbox found in an `AUTH` frame that it accepts.
#[derive(Debug, PartialEq)]
pub enum Proof {
    /// The first key of this callsign: the mailbox keeps it.
    FirstKey,
    Known,
}

/// The check of an `AUTH` frame at the mailbox `mailbox`, for the station
/// `call` of the link. The folder `keys` has, for each callsign, the public
/// key and the time of the last visit.
pub fn check(store: &Store, mailbox: &str, call: &str, frame: &Frame, now_ms: u64) -> Result<Proof, String> {
    let [public, time, signature] = frame.args.as_slice() else { return Err("AUTH needs a key, a time and a signature".to_string()) };
    let time_ms: u64 = time.parse().map_err(|_| "the time is not a number")?;
    let key_bytes: [u8; 32] = un_b64(public).and_then(|b| b.try_into().ok()).ok_or("the key is not 32 bytes")?;
    let sig_bytes: [u8; 64] = un_b64(signature).and_then(|b| b.try_into().ok()).ok_or("the signature is not 64 bytes")?;
    let key = VerifyingKey::from_bytes(&key_bytes).map_err(|_| "the key is not a key")?;
    key.verify(&statement(mailbox, call, time_ms), &Signature::from_bytes(&sig_bytes)).map_err(|_| "the signature is wrong")?;
    if time_ms.abs_diff(now_ms) > CLOCK_WINDOW_MS {
        return Err(format!("the clocks differ by {} minutes; set the clock", time_ms.abs_diff(now_ms) / 60_000));
    }
    let path = store.root.join("keys").join(format!("{}.txt", folder(call)));
    let known = std::fs::read_to_string(&path).ok();
    let proof = match known.as_deref().map(|t| t.lines().collect::<Vec<_>>()).as_deref() {
        Some([known_key, last, ..]) => {
            if known_key != public {
                return Err("a different key is known for this callsign".to_string());
            }
            // A copy of an earlier visit has an old time.
            if last.parse::<u64>().is_ok_and(|last| time_ms <= last) {
                return Err("this proof was used before".to_string());
            }
            Proof::Known
        }
        _ => Proof::FirstKey,
    };
    std::fs::create_dir_all(store.root.join("keys")).and_then(|()| std::fs::write(&path, format!("{public}\n{time_ms}\n"))).map_err(|_| "mailbox cannot write")?;
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("decarq-identity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn base64_goes_there_and_back() {
        assert_eq!((b64(b""), b64(b"f"), b64(b"fo"), b64(b"foo"), b64(b"foob")), (String::new(), "Zg".into(), "Zm8".into(), "Zm9v".into(), "Zm9vYg".into()));
        assert_eq!(b64(&[0xfb, 0xff]), "-_8");
        for n in 0..70usize {
            let bytes: Vec<u8> = (0..n).map(|i| (i * 37 + n) as u8).collect();
            assert_eq!(un_b64(&b64(&bytes)), Some(bytes));
        }
        assert_eq!(un_b64("Zm9v="), None);
        assert_eq!(un_b64("Z"), None);
    }

    #[test]
    fn only_the_station_with_the_first_key_can_use_a_callsign() {
        let root = scratch("keys");
        let mailbox = Store::new(root.join("box"));
        let owner = Identity::of(&Store::new(root.join("owner"))).unwrap();
        let other = Identity::of(&Store::new(root.join("other"))).unwrap();
        // The key stays the same when the folder is opened again.
        assert_eq!(Identity::of(&Store::new(root.join("owner"))).unwrap().public(), owner.public());
        assert_ne!(owner.public(), other.public());
        let now = 1_797_000_000_000;

        let first = owner.auth("XY9ZZZ", "AB1CDE", now);
        assert_eq!(check(&mailbox, "XY9ZZZ", "AB1CDE", &first, now + 2000), Ok(Proof::FirstKey));
        assert_eq!(check(&mailbox, "XY9ZZZ", "AB1CDE", &owner.auth("xy9zzz", "ab1cde", now + 5000), now + 6000), Ok(Proof::Known));

        // A copy of an earlier visit.
        assert_eq!(check(&mailbox, "XY9ZZZ", "AB1CDE", &first, now + 9000).unwrap_err(), "this proof was used before");
        // A different station with the same callsign.
        assert_eq!(check(&mailbox, "XY9ZZZ", "AB1CDE", &other.auth("XY9ZZZ", "AB1CDE", now + 9000), now + 9000).unwrap_err(), "a different key is known for this callsign");
        // A proof for a different mailbox, or for a different callsign.
        assert_eq!(check(&mailbox, "XY9ZZZ", "AB1CDE", &owner.auth("CD2EFG", "AB1CDE", now + 9000), now + 9000).unwrap_err(), "the signature is wrong");
        assert_eq!(check(&mailbox, "XY9ZZZ", "EF3GHI", &owner.auth("XY9ZZZ", "AB1CDE", now + 9000), now + 9000).unwrap_err(), "the signature is wrong");
        // A wrong clock.
        assert!(check(&mailbox, "XY9ZZZ", "AB1CDE", &owner.auth("XY9ZZZ", "AB1CDE", now + 3_600_000), now + 9000).unwrap_err().contains("clocks differ by 59 minutes"));
        // A changed signature.
        let mut bad = owner.auth("XY9ZZZ", "AB1CDE", now + 9000);
        bad.args[1] = (now + 9001).to_string();
        assert_eq!(check(&mailbox, "XY9ZZZ", "AB1CDE", &bad, now + 9000).unwrap_err(), "the signature is wrong");
        // The owner still gets in, and a new callsign gets its own first key.
        assert_eq!(check(&mailbox, "XY9ZZZ", "AB1CDE", &owner.auth("XY9ZZZ", "AB1CDE", now + 9000), now + 9000), Ok(Proof::Known));
        assert_eq!(check(&mailbox, "XY9ZZZ", "EF3GHI", &other.auth("XY9ZZZ", "EF3GHI", now), now), Ok(Proof::FirstKey));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
