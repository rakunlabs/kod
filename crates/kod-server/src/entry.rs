//! Who may open and join rooms, see `docs/protocol.md`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The clocks of two computers can differ by this much.
const LEEWAY: Duration = Duration::from_secs(30);
const MAX_AGE: Duration = Duration::from_secs(10 * 60);
const MIN_PASSWORD: usize = 12;

#[derive(Clone, Default)]
pub enum Entry {
    /// Everybody can open rooms.
    #[default]
    Anyone,
    /// The hash of the password. Comparing hashes tells nobody how much of a guess was right.
    Password([u8; 32]),
    Tickets(Accounts),
}

/// The accounts whose tickets are taken.
#[derive(Clone)]
pub struct Accounts {
    address: String,
    /// That of this server, for which the tickets are.
    own: String,
    keys: Vec<VerifyingKey>,
}

/// Somebody with an account.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Person {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Host,
    Guest,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    sub: String,
    name: String,
    exp: u64,
    room: String,
    role: Role,
    #[serde(default)]
    anyone: bool,
}

/// Reads an address, without a `/` at its end.
fn address(text: &str) -> Result<String, String> {
    let text = text.trim_end_matches('/');
    let rest = text.strip_prefix("https://");
    let rest = rest.or_else(|| text.strip_prefix("http://"));
    match rest.is_some_and(|rest| !rest.is_empty() && !rest.contains(['?', '#', ' '])) {
        true => Ok(text.to_owned()),
        false => Err(format!("{text} is not an address such as https://kod.cafe")),
    }
}

impl Accounts {
    /// `keys` are the public ones in Base64.
    pub fn new(accounts: &str, own: &str, keys: &[String]) -> Result<Self, String> {
        let keys = keys.iter().map(|text| {
            let bad = || format!("{text} is not a public Ed25519 key");
            let bytes = URL_SAFE_NO_PAD.decode(text).map_err(|_| bad())?;
            let bytes = bytes.try_into().map_err(|_| bad())?;
            let key = VerifyingKey::from_bytes(&bytes).map_err(|_| bad())?;
            match key.is_weak() {
                true => Err(bad()),
                false => Ok(key),
            }
        });
        let keys = keys.collect::<Result<Vec<_>, _>>()?;
        if keys.is_empty() {
            return Err("accounts need at least one key".into());
        }
        Ok(Self {
            address: address(accounts)?,
            own: address(own)?,
            keys,
        })
    }

    fn read(&self, ticket: &str, now: Duration) -> Option<Claims> {
        let (signed, signature) = ticket.rsplit_once('.')?;
        let (head, claims) = signed.split_once('.')?;
        let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).ok();
        let head: Value = serde_json::from_slice(&decode(head)?).ok()?;
        // Nothing that is marked as critical is understood here.
        if head["alg"] != "EdDSA" || head.get("crit").is_some() {
            return None;
        }
        let signature = Signature::from_slice(&decode(signature)?).ok()?;
        let is_by = |key: &VerifyingKey| key.verify_strict(signed.as_bytes(), &signature).is_ok();
        if !self.keys.iter().any(is_by) {
            return None;
        }
        let claims: Claims = serde_json::from_slice(&decode(claims)?).ok()?;
        let ends = Duration::from_secs(claims.exp);
        let holds = ends.saturating_add(LEEWAY) > now && ends <= now + MAX_AGE + LEEWAY;
        let fits = claims.iss == self.address && claims.aud == self.own && holds;
        fits.then_some(claims)
    }

    /// Who has a ticket for a room, and whether it lets guests without one in.
    fn check(&self, ticket: &str, room: &str, role: Role) -> Option<(Person, bool)> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let claims = self.read(ticket, now)?;
        let person = Person {
            id: claims.sub,
            name: claims.name,
        };
        let fits = claims.room == room && claims.role == role;
        fits.then_some((person, claims.anyone))
    }
}

impl Entry {
    pub fn password(password: &str) -> Result<Self, String> {
        match password.chars().count() >= MIN_PASSWORD {
            true => Ok(Self::Password(Sha256::digest(password).into())),
            false => Err(format!(
                "the password needs at least {MIN_PASSWORD} characters"
            )),
        }
    }

    /// Whether somebody may open a room. Returns who it is if that is known, and whether guests need no
    /// ticket.
    pub fn may_open(
        &self,
        room: &str,
        password: Option<&str>,
        ticket: Option<&str>,
    ) -> Option<(Option<Person>, bool)> {
        match self {
            Self::Anyone => Some((None, true)),
            Self::Password(hash) => {
                let given: [u8; 32] = Sha256::digest(password?).into();
                (given == *hash).then_some((None, true))
            }
            Self::Tickets(accounts) => {
                let (person, anyone) = accounts.check(ticket?, room, Role::Host)?;
                Some((Some(person), anyone))
            }
        }
    }

    /// Whether somebody may join a room, and who it is if that is known. `anyone` is what
    /// [`Self::may_open`] has said.
    pub fn may_join(
        &self,
        room: &str,
        anyone: bool,
        ticket: Option<&str>,
    ) -> Option<Option<Person>> {
        match (self, ticket) {
            (Self::Tickets(accounts), Some(ticket)) => {
                let (person, _) = accounts.check(ticket, room, Role::Guest)?;
                Some(Some(person))
            }
            _ => anyone.then_some(None),
        }
    }

    /// What kod has to know before it connects.
    pub fn about(&self) -> String {
        let about = match self {
            Self::Anyone => json!({ "version": 1, "opening": "anyone" }),
            Self::Password(_) => json!({ "version": 1, "opening": "password" }),
            Self::Tickets(accounts) => json!({
                "version": 1,
                "opening": "ticket",
                "accounts": accounts.address,
            }),
        };
        about.to_string()
    }
}

#[cfg(test)]
pub mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    pub fn accounts() -> (SigningKey, Entry) {
        let key = SigningKey::from_bytes(&[3; 32]);
        let public = URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes());
        let accounts = Accounts::new("https://a.b/", "https://r.s", &[public]);
        (key, Entry::Tickets(accounts.unwrap()))
    }

    pub fn sign(key: &SigningKey, head: &Value, claims: &Value) -> String {
        let encode = |part: &Value| URL_SAFE_NO_PAD.encode(part.to_string());
        let signed = format!("{}.{}", encode(head), encode(claims));
        let signature = key.sign(signed.as_bytes()).to_bytes();
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    pub fn claims(room: &str, role: &str) -> Value {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        json!({
            "iss": "https://a.b", "aud": "https://r.s", "sub": "7", "name": "Bob",
            "exp": now.as_secs() + 60, "room": room, "role": role,
        })
    }

    #[test]
    fn only_takes_tickets_that_fit() {
        let (key, entry) = accounts();
        let head = json!({ "alg": "EdDSA", "typ": "JWT" });
        let join = |ticket: &str| entry.may_join("x", false, Some(ticket));
        let good = claims("x", "guest");
        let ticket = sign(&key, &head, &good);
        let bob = Person {
            id: "7".into(),
            name: "Bob".into(),
        };
        assert_eq!(join(&ticket), Some(Some(bob.clone())));
        assert_eq!(entry.may_open("x", None, Some(&ticket)), None);

        let now = good["exp"].as_u64().unwrap();
        for (name, value) in [
            ("iss", json!("https://a.c")),
            ("aud", json!("https://r.t")),
            ("exp", json!(now - 120)),
            ("exp", json!(now + 3600)),
            ("exp", json!(u64::MAX)),
            ("room", json!("y")),
            ("role", json!("host")),
            ("sub", Value::Null),
        ] {
            let mut bad = good.clone();
            bad[name] = value;
            assert_eq!(join(&sign(&key, &head, &bad)), None, "{name}");
        }
        let other = SigningKey::from_bytes(&[4; 32]);
        assert_eq!(join(&sign(&other, &head, &good)), None);
        for head in [
            json!({ "alg": "none" }),
            json!({ "alg": "EdDSA", "crit": [] }),
        ] {
            assert_eq!(join(&sign(&key, &head, &good)), None);
        }
        let unsigned = ticket.rsplit_once('.').unwrap().0;
        for bad in ["", "a", "a.b.c", unsigned, &format!("{unsigned}.")] {
            assert_eq!(join(bad), None);
        }

        // Without a ticket, only if the owner has said so.
        assert_eq!(entry.may_join("x", false, None), None);
        assert_eq!(entry.may_join("x", true, None), Some(None));
        let mut own = claims("x", "host");
        assert_eq!(
            entry.may_open("x", None, Some(&sign(&key, &head, &own))),
            Some((Some(bob.clone()), false))
        );
        own["anyone"] = json!(true);
        assert_eq!(
            entry.may_open("x", None, Some(&sign(&key, &head, &own))),
            Some((Some(bob), true))
        );
    }

    #[test]
    fn a_password_is_only_for_opening() {
        assert!(Entry::password("short").is_err());
        let entry = Entry::password("a long password").unwrap();
        assert_eq!(
            entry.may_open("x", Some("a long password"), None),
            Some((None, true))
        );
        for bad in [None, Some(""), Some("a long passwore")] {
            assert_eq!(entry.may_open("x", bad, None), None);
        }
        assert_eq!(entry.may_join("x", true, None), Some(None));
    }

    #[test]
    fn refuses_wrong_options() {
        let key = URL_SAFE_NO_PAD.encode(SigningKey::from_bytes(&[3; 32]).verifying_key());
        let of = |accounts: &str, own: &str, keys: &[&str]| {
            let keys: Vec<_> = keys.iter().map(|&key| key.to_owned()).collect();
            Accounts::new(accounts, own, &keys).is_ok()
        };
        let weak = URL_SAFE_NO_PAD.encode([0; 32]);
        assert!(of("https://a", "https://b", &[&key]));
        assert!(!of("a", "https://b", &[&key]) && !of("https://a", "https://", &[&key]));
        for keys in [&[][..], &["x"], &[&weak]] {
            assert!(!of("https://a", "https://b", keys));
        }
    }
}
