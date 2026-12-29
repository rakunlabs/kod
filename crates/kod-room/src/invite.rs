//! The link that lets people into a room.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

/// What a guest has to know. The server gets none of the keys.
#[derive(Clone, PartialEq, Eq)]
pub struct Invite {
    /// Such as `https://kod.cafe`.
    pub server: String,
    pub room: String,
    /// Known to all who may come in.
    pub secret: [u8; 32],
    /// Shows that the other side is the owner, and not another guest or the server.
    pub owner: [u8; 32],
}

/// Reads the address of a server.
pub fn server(text: &str) -> Result<String, String> {
    let text = text.trim();
    let (scheme, rest) = text.split_once("://").unwrap_or(("https", text));
    let rest = rest.trim_end_matches('/');
    let is_name = |char: char| char.is_ascii_alphanumeric() || "-._:[]/".contains(char);
    if !["http", "https"].contains(&scheme) || rest.is_empty() || !rest.chars().all(is_name) {
        return Err(format!("{text} is not the address of a server"));
    }
    Ok(format!("{scheme}://{rest}"))
}

/// The room that a token opens. The server finds it in the same way.
pub fn room_of(token: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(&Sha256::digest(token)[..16])
}

impl Invite {
    pub fn parse(link: &str) -> Result<Self, String> {
        let bad = || "This is not an invitation to a room. It may be cut off".to_owned();
        let (address, keys) = link.trim().split_once('#').ok_or_else(bad)?;
        let (server, room) = address.rsplit_once("/r/").ok_or_else(bad)?;
        let is_room = |char: char| char.is_ascii_alphanumeric() || "-_".contains(char);
        if room.is_empty() || !room.chars().all(is_room) {
            return Err(bad());
        }
        let keys = URL_SAFE_NO_PAD.decode(keys).map_err(|_| bad())?;
        let (secret, owner) = keys.split_at_checked(32).ok_or_else(bad)?;
        Ok(Self {
            server: self::server(server)?,
            room: room.to_owned(),
            secret: secret.try_into().map_err(|_| bad())?,
            owner: owner.try_into().map_err(|_| bad())?,
        })
    }

    /// Where to connect to. The server speaks WebSocket at the address of the link.
    pub(crate) fn socket(&self, owner: bool) -> String {
        let end = if owner { "/host" } else { "" };
        let server = self.server.replacen("http", "ws", 1);
        format!("{server}/r/{}{end}?v=1", self.room)
    }
}

impl fmt::Display for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys = URL_SAFE_NO_PAD.encode([self.secret, self.owner].concat());
        write!(f, "{}/r/{}#{keys}", self.server, self.room)
    }
}

/// Without the keys, as this may end up in a log.
impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/r/{}", self.server, self.room)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_can_be_read_again() {
        let invite = Invite {
            server: server("kod.cafe/").unwrap(),
            room: room_of(&[1]),
            secret: [2; 32],
            owner: [3; 32],
        };
        let link = invite.to_string();
        assert!(link.starts_with("https://kod.cafe/r/"), "{link}");
        assert_eq!(Invite::parse(&format!(" {link}\n")).unwrap(), invite);
        assert!(invite.socket(true).starts_with("wss://kod.cafe/r/"));
        assert!(!format!("{invite:?}").contains('#'));
        let cut = &link[..link.len() - 4];
        for bad in ["", "https://kod.cafe", cut, &link.replace("https", "ftp")] {
            assert!(Invite::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_addresses() {
        assert_eq!(
            server("http://127.0.0.1:4455").unwrap(),
            "http://127.0.0.1:4455"
        );
        for bad in ["", "https://", "file:///x", "a b", "x@y"] {
            assert!(server(bad).is_err(), "{bad}");
        }
    }
}
