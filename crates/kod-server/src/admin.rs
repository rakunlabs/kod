//! What administrators can see and do, see `docs/protocol.md`. They can't read what is in a room
//! either.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::Rooms;
use crate::entry::Person;

const PATH: &str = "/admin/v1/";
const MIN_KEY: usize = 24;
const MAX_TIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The hash of the key of the administrators.
#[derive(Clone)]
pub struct AdminKey([u8; 32]);

impl AdminKey {
    pub fn new(key: &str) -> Result<Self, String> {
        match key.chars().count() >= MIN_KEY {
            true => Ok(Self(Sha256::digest(key).into())),
            false => Err(format!("the admin key needs at least {MIN_KEY} characters")),
        }
    }

    fn fits(&self, given: Option<&str>) -> bool {
        let given = given.and_then(|given| given.strip_prefix("Bearer "));
        given.is_some_and(|given| <[u8; 32]>::from(Sha256::digest(given)) == self.0)
    }
}

/// Who has to stay outside, and until when.
#[derive(Default)]
pub struct KeptOut {
    rooms: HashMap<String, Instant>,
    /// By the account, in one room or in all.
    people: HashMap<(String, Option<String>), Instant>,
}

impl KeptOut {
    pub fn is_closed(&self, room: &str) -> bool {
        self.rooms
            .get(room)
            .is_some_and(|end| *end > Instant::now())
    }

    pub fn is_out(&self, who: &Person, room: &str) -> bool {
        let is_out = |room: Option<&str>| {
            let end = self.people.get(&(who.id.clone(), room.map(str::to_owned)));
            end.is_some_and(|end| *end > Instant::now())
        };
        is_out(None) || is_out(Some(room))
    }

    fn forget_old(&mut self) {
        let now = Instant::now();
        self.rooms.retain(|_, end| *end > now);
        self.people.retain(|_, end| *end > now);
    }
}

/// Reads `%41` and the like.
fn decoded(text: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'%' => {
                let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
                let (high, low) = (digit(bytes.next())?, digit(bytes.next())?);
                u8::try_from(high * 16 + low).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(out).ok()
}

fn seconds(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

fn list(rooms: &Rooms) -> Value {
    let open = rooms.open.iter().map(|(name, room)| {
        let mut guests: Vec<_> = room.guests.iter().collect();
        guests.sort_by_key(|(number, _)| **number);
        let guests = guests
            .into_iter()
            .map(|(_, guest)| json!({ "account": guest.who, "since": seconds(guest.since) }));
        json!({
            "room": name,
            "owner": room.owner,
            "since": seconds(room.since),
            "bytes": room.bytes(),
            "guests": guests.collect::<Vec<_>>(),
        })
    });
    json!({ "version": env!("CARGO_PKG_VERSION"), "rooms": open.collect::<Vec<_>>() })
}

/// Answers with a status and JSON. `None` if the path is none for administrators.
pub fn answer(
    key: Option<&AdminKey>,
    method: &str,
    path: &str,
    given: Option<&str>,
    rooms: impl FnOnce(&mut dyn FnMut(&mut Rooms)),
) -> Option<(&'static str, Value)> {
    let path = path.strip_prefix(PATH)?;
    // Without a key, nobody finds out that there could be one.
    let key = key?;
    let failed = |status, why: &str| Some((status, json!({ "error": why })));
    if !key.fits(given) {
        return failed("401 Unauthorized", "the admin key is missing or wrong");
    }
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let parts: Option<Vec<_>> = path.split('/').map(decoded).collect();
    let mut time = Some(Duration::ZERO);
    let mut only = None;
    for (name, value) in query.split('&').filter_map(|part| part.split_once('=')) {
        match name {
            "seconds" => time = value.parse().ok().map(Duration::from_secs),
            "room" => only = decoded(value),
            _ => {}
        }
    }
    let (Some(parts), Some(time)) = (parts, time) else {
        return failed("400 Bad Request", "the request is not right");
    };
    let end = Instant::now() + time.min(MAX_TIME);
    let parts: Vec<_> = parts.iter().map(String::as_str).collect();
    let mut out = Value::Null;
    match (method, parts.as_slice()) {
        ("GET", ["rooms"]) => rooms(&mut |rooms| out = list(rooms)),
        ("DELETE", ["rooms", room]) => rooms(&mut |rooms| {
            rooms.kept_out.forget_old();
            rooms.kept_out.rooms.insert((*room).to_owned(), end);
            let ended = rooms.open.remove(*room).is_some();
            out = json!({ "ended": usize::from(ended) });
        }),
        ("DELETE", ["people", id]) => rooms(&mut |rooms| {
            rooms.kept_out.forget_old();
            let who = ((*id).to_owned(), only.clone());
            rooms.kept_out.people.insert(who, end);
            out = json!({ "ended": rooms.remove(id, only.as_deref()) });
        }),
        (_, ["rooms"] | ["rooms" | "people", _]) => {
            return failed("405 Method Not Allowed", "this is not possible here");
        }
        _ => return failed("404 Not Found", "there is nothing here"),
    }
    Some(("200 OK", out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_the_key() {
        assert!(AdminKey::new("short").is_err());
        let key = AdminKey::new("a key with enough letters").unwrap();
        let status = |key: Option<&AdminKey>, method: &str, path: &str, given: Option<&str>| {
            let mut rooms = Rooms::default();
            let answer = answer(key, method, path, given, |go| go(&mut rooms));
            answer.map(|(status, _)| status[..3].to_owned())
        };
        let good = Some("Bearer a key with enough letters");
        let of = |method: &str, path: &str| status(Some(&key), method, path, good).unwrap();
        assert_eq!(of("GET", "/admin/v1/rooms"), "200");
        assert_eq!(status(None, "GET", "/admin/v1/rooms", good), None);
        assert_eq!(status(Some(&key), "GET", "/r/x", good), None);
        for bad in [
            None,
            Some("a key with enough letters"),
            Some("Bearer "),
            Some("Bearer x"),
        ] {
            let status = status(Some(&key), "GET", "/admin/v1/rooms", bad);
            assert_eq!(status.unwrap(), "401");
        }
        assert_eq!(of("POST", "/admin/v1/rooms"), "405");
        assert_eq!(of("GET", "/admin/v1/people/x"), "405");
        assert_eq!(of("GET", "/admin/v1/x"), "404");
        assert_eq!(of("DELETE", "/admin/v1/rooms/x?seconds=-1"), "400");
        assert_eq!(of("DELETE", "/admin/v1/people/%zz"), "400");
        let forever = format!("/admin/v1/rooms/x?seconds={}", u64::MAX);
        assert_eq!(of("DELETE", &forever), "200");
        assert_eq!(decoded("a%2Fb%C3%BC").as_deref(), Some("a/bü"));
    }
}
