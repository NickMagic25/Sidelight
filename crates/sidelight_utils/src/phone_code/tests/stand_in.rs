//! A stand-in iPhone: it connects, asks to pair and types a code as iOS 27 does, with cryptography of its own.

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use idevice_srp::{client::SrpClient, groups::G_3072};
use serde_json::{Value, json};
use sha2_for_srp::Sha512;

/// What it's found by on the network later.
pub const KEY: [u8; 16] = [7; 16];

const METHOD: u8 = 0;
const SALT: u8 = 2;
const PUBLIC: u8 = 3;
const PROOF: u8 = 4;
const SEALED: u8 = 5;
const STATE: u8 = 6;
const REFUSED: u8 = 7;
const ABOUT: u8 = 0x11;

pub struct Phone {
    socket: RpPairingSocket<TcpStream>,
    model: &'static str,
    offer: Vec<(u8, Vec<u8>)>,
    /// What the computer said of itself once paired, as Apple packs it.
    pub told: Vec<u8>,
}

impl Phone {
    pub async fn connect(port: u16, model: &'static str) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        Self {
            socket: RpPairingSocket::new(stream),
            model,
            offer: Vec::new(),
            told: Vec::new(),
        }
    }

    /// Says hello and asks to pair: the computer answers once it shows its code.
    pub async fn ask(&mut self) {
        let options = json!({"attemptPairVerify": false});
        let hello = json!({"hostOptions": options, "wireProtocolVersion": 26});
        let hello = json!({"request": {"_0": {"handshake": {"_0": hello}}}});
        self.socket.send_plain(hello, 0).await.unwrap();
        self.socket.recv_plain().await.unwrap();
        self.ask_again().await;
    }

    /// Told its code was wrong, it lets another be typed on the same connection, and only then asks again.
    pub async fn ask_again(&mut self) {
        self.say(&[(METHOD, vec![0]), (STATE, vec![1])]).await;
        self.offer = self.hear().await.unwrap();
    }

    /// Whether the computer says anything, or hangs up, within `wait`.
    pub async fn hears(&mut self, wait: Duration) -> bool {
        timeout(wait, self.socket.inner.read_u8()).await.is_ok()
    }

    /// Whether the computer took the code and paired.
    pub async fn type_code(&mut self, digits: &str) -> bool {
        let secret = [9; 32];
        let srp = SrpClient::<Sha512>::new(&G_3072);
        let (salt, theirs) = (all(&self.offer, SALT), all(&self.offer, PUBLIC));
        let known = srp
            .process_reply(
                &secret,
                b"Pair-Setup",
                digits.as_bytes(),
                &salt,
                &theirs,
                false,
            )
            .unwrap();
        let mut proof = vec![(STATE, vec![3]), (PROOF, known.proof().to_vec())];
        let ours = srp.compute_public_ephemeral(&secret);
        proof.extend(ours.chunks(255).map(|part| (PUBLIC, part.to_vec())));
        self.say(&proof).await;
        let Some(answer) = self.hear().await else {
            return false;
        };
        if answer.iter().any(|(kind, _)| *kind == REFUSED) {
            return false;
        }
        known.verify_server(&all(&answer, PROOF)).unwrap();

        let mut key = [0; 32];
        hkdf::Hkdf::<Sha512>::new(Some(b"Pair-Setup-Encrypt-Salt"), known.key())
            .expand(b"Pair-Setup-Encrypt-Info", &mut key)
            .unwrap();
        let about = pack(&[(ABOUT, self.about())]);
        let cipher = ChaCha20Poly1305::new(&key.into());
        let sealed = cipher
            .encrypt(b"\0\0\0\0PS-Msg05".into(), about.as_slice())
            .unwrap();
        self.say(&[(STATE, vec![5]), (SEALED, sealed)]).await;
        let Some(last) = self.hear().await else {
            return false;
        };
        let sealed = all(&last, SEALED);
        self.told = cipher
            .decrypt(b"\0\0\0\0PS-Msg06".into(), sealed.as_slice())
            .unwrap();
        all(&last, STATE) == [6]
    }

    /// Itself, as Apple packs it (OPACK).
    fn about(&self) -> Vec<u8> {
        let text = |s: &str| [&[0x40 + s.len() as u8], s.as_bytes()].concat();
        let words = [
            ("accountID", "an account"),
            ("model", self.model),
            ("name", "Pocket"),
            ("remotepairing_udid", UDID),
        ];
        let mut packed = vec![0xE0 + words.len() as u8 + 1];
        packed.extend([text("altIRK"), vec![0x70 + 16], KEY.to_vec()].concat());
        for (key, value) in words {
            packed.extend([text(key), text(value)].concat());
        }
        packed
    }

    async fn say(&mut self, parts: &[(u8, Vec<u8>)]) {
        let data = json!({"data": STANDARD.encode(pack(parts)), "kind": "setupManualPairing"});
        let event = json!({"event": {"_0": {"pairingData": {"_0": data}}}});
        let _ = self.socket.send_plain(event, 1).await; // the computer may have hung up
    }

    async fn hear(&mut self) -> Option<Vec<(u8, Vec<u8>)>> {
        let said = self.socket.recv_plain().await.ok()?;
        let said: Value = serde_json::to_value(said).unwrap();
        let data = &said["event"]["_0"]["pairingData"]["_0"]["data"];
        let bytes = STANDARD.decode(data.as_str().unwrap()).unwrap();
        let (mut rest, mut parts) = (bytes.as_slice(), Vec::new());
        while let [kind, length, after @ ..] = rest {
            let (part, next) = after.split_at(*length as usize);
            parts.push((*kind, part.to_vec()));
            rest = next;
        }
        Some(parts)
    }
}

fn pack(parts: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let each = parts
        .iter()
        .map(|(kind, part)| [&[*kind, part.len() as u8], part.as_slice()].concat());
    each.collect::<Vec<_>>().concat()
}

fn all(parts: &[(u8, Vec<u8>)], wanted: u8) -> Vec<u8> {
    let of_it = parts.iter().filter(|(kind, _)| *kind == wanted);
    of_it.flat_map(|(_, part)| part.clone()).collect()
}
