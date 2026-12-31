//! The connection to a phone that's pairing. The library takes one code for each; but an iPhone told its code was
//! wrong lets another be typed, and only then asks to begin again. So the next try begins at once, from what the phone
//! said at first: its code shows, and the answer to the phone waits until it asks.

use std::pin::Pin;

use pairing_host::IdeviceError;
use pairing_host::remote_pairing::{RpPairingSocket, RpPairingSocketProvider};
use serde::Serialize;
use serde_json::Value;
use tokio::net::TcpStream;

type Socket<'a> = RpPairingSocket<&'a mut TcpStream>;
type Doing<'a, T> = Pin<Box<dyn Future<Output = Result<T, IdeviceError>> + Send + 'a>>;

/// What a phone says before a code is typed: hello, and that it asks to pair.
const OPENING: usize = 2;

#[derive(Debug)]
pub(super) struct Line<'a> {
    socket: Socket<'a>,
    opening: Vec<plist::Value>,
    /// Whether this is a later try, and what's been heard and answered in it.
    again: bool,
    heard: usize,
    answered: usize,
    waiting: Option<Value>,
    sent: usize,
}

impl<'a> Line<'a> {
    pub fn new(stream: &'a mut TcpStream) -> Self {
        Self {
            socket: RpPairingSocket::new_device(stream),
            opening: Vec::new(),
            again: false,
            heard: 0,
            answered: 0,
            waiting: None,
            sent: 0,
        }
    }

    /// Ready for another try.
    pub fn again(&mut self) {
        (self.again, self.heard, self.answered) = (true, 0, 0);
    }

    async fn hear(&mut self) -> Result<plist::Value, IdeviceError> {
        let opening = self.heard < OPENING;
        self.heard += 1;
        if opening && self.again {
            return Ok(self.opening[self.heard - 1].clone());
        }
        if let Some(answer) = self.waiting.take() {
            self.socket.recv_plain().await?;
            self.say(answer).await?;
        }
        let said = self.socket.recv_plain().await?;
        if opening {
            self.opening.push(said.clone());
        }
        Ok(said)
    }

    async fn answer(&mut self, value: Value) -> Result<(), IdeviceError> {
        self.answered += 1;
        match self.answered {
            1 if self.again => Ok(()), // the phone has had its hello
            OPENING if self.again => {
                self.waiting = Some(value);
                Ok(())
            }
            _ => self.say(value).await,
        }
    }

    async fn say(&mut self, value: Value) -> Result<(), IdeviceError> {
        self.sent += 1;
        self.socket.send_plain(value, self.sent - 1).await
    }
}

impl RpPairingSocketProvider for &mut Line<'_> {
    fn send_plain(&mut self, value: impl Serialize, _: usize) -> Doing<'_, ()> {
        let value = serde_json::to_value(value);
        Box::pin(async move { self.answer(value?).await })
    }

    fn send_encrypted(&mut self, sealed: Vec<u8>, seq: usize) -> Doing<'_, ()> {
        self.socket.send_encrypted(sealed, seq)
    }

    fn recv_plain<'b>(&'b mut self) -> Doing<'b, plist::Value> {
        Box::pin(self.hear())
    }

    fn serialize_bytes(bytes: &[u8]) -> plist::Value {
        Socket::serialize_bytes(bytes)
    }

    fn deserialize_bytes(value: plist::Value) -> Option<Vec<u8>> {
        Socket::deserialize_bytes(value)
    }
}
