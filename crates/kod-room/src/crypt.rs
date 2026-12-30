//! Encrypts what the owner and a guest send each other, with the Noise protocol. Each connection
//! has keys of its own, so what was recorded before can't be read or sent again.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use snow::{Builder, HandshakeState, TransportState};

use crate::invite::Invite;

/// The guest knows the key of the owner, and both know the secret of the link.
const PATTERN: &str = "Noise_NKpsk0_25519_ChaChaPoly_BLAKE2s";
/// The version of the messages. Both sides have to have the same.
const VERSION: u8 = 2;
const MAX_FRAME: usize = 65_535;
const TAG: usize = 16;
/// The largest message in all of its parts.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
pub struct Keys {
    pub private: Vec<u8>,
    pub public: [u8; 32],
}

fn builder<'a>() -> Result<Builder<'a>, String> {
    let pattern = PATTERN.parse().map_err(|e| format!("{e}"))?;
    Ok(Builder::new(pattern))
}

impl Keys {
    pub fn new() -> Result<Self, String> {
        let pair = builder()?.generate_keypair().map_err(|e| e.to_string())?;
        let public = pair.public.try_into();
        Ok(Self {
            private: pair.private,
            public: public.map_err(|_| "the key has another size")?,
        })
    }
}

pub struct Handshake(Box<HandshakeState>);

impl Handshake {
    /// Starts one as a guest. Returns what to send.
    pub fn start(invite: &Invite) -> Result<(Self, Vec<u8>), String> {
        let build = || {
            let builder = builder()?.prologue(invite.room.as_bytes());
            let builder = builder.and_then(|b| b.psk(0, &invite.secret));
            let builder = builder.and_then(|b| b.remote_public_key(&invite.owner));
            let state = builder.and_then(Builder::build_initiator);
            state.map_err(|e| e.to_string())
        };
        let mut state = build()?;
        let mut out = vec![0; 256];
        let len = state.write_message(&[VERSION], &mut out);
        out.truncate(len.map_err(|e| e.to_string())?);
        Ok((Self(Box::new(state)), out))
    }

    /// Ends it with the answer of the owner.
    pub fn finish(mut self, answer: &[u8]) -> Result<Channel, String> {
        let wrong = "The owner of the room could not be verified";
        let mut version = vec![0; MAX_FRAME];
        let read = self.0.read_message(answer, &mut version);
        let len = read.map_err(|_| wrong)?;
        if version[..len] != [VERSION] {
            return Err("The owner of the room has another version of kod".into());
        }
        let state = self.0.into_transport_mode();
        Ok(Channel::new(state.map_err(|_| wrong)?))
    }
}

/// Answers a guest. `None` if it doesn't have the right link.
pub fn accept(keys: &Keys, invite: &Invite, hello: &[u8]) -> Option<(Channel, Vec<u8>, bool)> {
    let builder = builder().ok()?.prologue(invite.room.as_bytes()).ok()?;
    let builder = builder.psk(0, &invite.secret).ok()?;
    let builder = builder.local_private_key(&keys.private).ok()?;
    let mut state = builder.build_responder().ok()?;
    let mut version = vec![0; MAX_FRAME];
    let len = state.read_message(hello, &mut version).ok()?;
    let same = version[..len] == [VERSION];
    let mut out = vec![0; 256];
    let len = state.write_message(&[VERSION], &mut out).ok()?;
    out.truncate(len);
    Some((Channel::new(state.into_transport_mode().ok()?), out, same))
}

pub struct Channel {
    state: TransportState,
    /// The parts of a message that is not complete.
    partial: Vec<u8>,
}

impl Channel {
    fn new(state: TransportState) -> Self {
        Self {
            state,
            partial: Vec::new(),
        }
    }

    /// The parts to send for a message.
    pub fn seal(&mut self, message: &impl Serialize) -> Result<Vec<Vec<u8>>, String> {
        let bytes = postcard::to_stdvec(message).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_MESSAGE {
            return Err("the message is too large".into());
        }
        let mut parts = bytes.chunks(MAX_FRAME - TAG - 1).peekable();
        let mut out = Vec::new();
        while let Some(part) = parts.next() {
            let mut plain = Vec::with_capacity(part.len() + 1);
            plain.push(u8::from(parts.peek().is_none()));
            plain.extend(part);
            let mut frame = vec![0; plain.len() + TAG];
            let len = self.state.write_message(&plain, &mut frame);
            frame.truncate(len.map_err(|e| e.to_string())?);
            out.push(frame);
        }
        Ok(out)
    }

    /// Takes a part. Returns the message when it was the last one.
    pub fn open<T: DeserializeOwned>(&mut self, frame: &[u8]) -> Result<Option<T>, String> {
        let mut plain = vec![0; frame.len()];
        let len = self.state.read_message(frame, &mut plain);
        let plain = &plain[..len.map_err(|e| e.to_string())?];
        let (&last, part) = plain.split_first().ok_or("an empty message")?;
        if self.partial.len() + part.len() > MAX_MESSAGE {
            return Err("the message is too large".into());
        }
        self.partial.extend(part);
        if last == 0 {
            return Ok(None);
        }
        let message = postcard::from_bytes(&std::mem::take(&mut self.partial));
        message.map(Some).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invite(keys: &Keys) -> Invite {
        Invite {
            server: "https://x".into(),
            room: "room".into(),
            secret: [1; 32],
            owner: keys.public,
        }
    }

    #[test]
    fn only_those_with_the_link_understand() {
        let keys = Keys::new().unwrap();
        let invite = invite(&keys);
        let (guest, hello) = Handshake::start(&invite).unwrap();
        let (mut owner, answer, same) = accept(&keys, &invite, &hello).unwrap();
        assert!(same);
        let mut guest = guest.finish(&answer).unwrap();

        let long = "çok uzun ".repeat(20_000);
        let parts = guest.seal(&long).unwrap();
        assert!(parts.len() > 1 && parts.iter().all(|part| part.len() <= MAX_FRAME));
        let mut found: Option<String> = None;
        for part in &parts {
            assert!(found.is_none());
            assert!(!part.windows(4).any(|bytes| bytes == b"uzun"));
            found = owner.open(part).unwrap();
        }
        assert_eq!(found.unwrap(), long);
        assert!(owner.open::<String>(&parts[0]).is_err(), "sent again");

        for change in [
            |invite: &mut Invite| invite.secret[0] ^= 1,
            |invite: &mut Invite| invite.owner[3] ^= 1,
            |invite: &mut Invite| invite.room.push('x'),
        ] {
            let mut wrong = invite.clone();
            change(&mut wrong);
            let (_, hello) = Handshake::start(&wrong).unwrap();
            assert!(accept(&keys, &invite, &hello).is_none());
        }
        // Another guest knows the secret, but not the private key.
        let other = Keys::new().unwrap();
        let (_, hello) = Handshake::start(&invite).unwrap();
        assert!(accept(&other, &invite, &hello).is_none());
    }
}
