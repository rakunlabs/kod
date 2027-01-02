//! Passwords of servers for rooms, and accounts such as those of `kod.cafe`. `docs/protocol.md` has
//! what the programs tell each other. Requests can take long, so they don't run in the window's own
//! thread.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use kod_core::session::{create_private, write_private};
use kod_core::web::{self, Request, is_local};
use kod_room::ServerAccess;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// kod is known to all accounts by this name.
const CLIENT: &str = "kod";
const API: &str = "/api/kod/v1";
const FILE: &str = "servers.json";
const WRITERS: &str = "writers.json";
/// So long the user has to sign in.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// A token is renewed this long before it ends.
const EARLY: u64 = 60;

/// What a server wants before it lets somebody in.
#[derive(Clone, Debug, PartialEq)]
enum Opening {
    Anyone,
    Password,
    /// A ticket of the accounts at an address.
    Ticket(String),
}

/// What the user has to do before a connection is possible.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    /// The password of the server. `wrong` is set if there was one already.
    Password { wrong: bool },
    /// An account at an address.
    SignIn(String),
    /// Another account at an address, as this one may not come in.
    OtherAccount(String),
}

/// Who may join a room, if the server has accounts.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Joining {
    /// Whoever has the link.
    Anyone,
    /// Whoever has the link and an account.
    Accounts,
    /// Friends of the owner with the link.
    Friends,
    /// Whoever has the link and was chosen.
    Chosen,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct User {
    pub id: String,
    pub username: String,
}

/// What the accounts know about a room.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RoomInfo {
    pub access: Joining,
    pub people: Vec<User>,
    pub blocked: Vec<User>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Tokens {
    username: String,
    access: String,
    refresh: String,
    /// In seconds since 1970.
    ends: u64,
}

/// Which accounts may write or not in the rooms of a folder, whatever the others may.
pub type Writers = BTreeMap<String, bool>;

/// What is kept on the disk, by the addresses of the servers.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Known {
    passwords: BTreeMap<String, String>,
    accounts: BTreeMap<String, Tokens>,
}

#[derive(Debug)]
pub enum Failed {
    /// The user has to sign in again.
    SignedOut,
    Status(u16, String),
    Other(String),
}

impl Failed {
    pub fn text(self) -> String {
        match self {
            Self::SignedOut => "You have to sign in first".into(),
            Self::Status(_, text) | Self::Other(text) => text,
        }
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

fn random() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// For the part of an address after `?`, and for forms.
fn encoded(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (name, value) in pairs {
        if !out.is_empty() {
            out.push('&');
        }
        out += name;
        out.push('=');
        out += &escaped(value);
    }
    out
}

fn escaped(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            true => out.push(char::from(byte)),
            false => drop(write!(out, "%{byte:02X}")),
        }
    }
    out
}

fn unescaped(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        let hex = after.get(..2).and_then(|two| std::str::from_utf8(two).ok());
        match (first, hex.and_then(|two| u8::from_str_radix(two, 16).ok())) {
            (b'%', Some(byte)) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            (b'+', _) => bytes.push(b' '),
            _ => bytes.push(first),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Only these addresses get tokens.
fn is_safe(address: &str) -> bool {
    address.starts_with("https://") || is_local(address)
}

/// Where accounts are signed in, and which servers have which password.
#[derive(Clone)]
pub struct Accounts {
    pub dir: PathBuf,
}

impl Accounts {
    pub fn new(dir: &Path) -> Self {
        let dir = dir.join("online");
        Self { dir }
    }

    fn known(&self) -> Known {
        let bytes = fs::read(self.dir.join(FILE)).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// Several windows use the same file. One that renews a token must not have an old one, as the
    /// accounts would take that for a stolen one.
    pub fn lock(&self) -> Result<File, String> {
        let failed = |e: io::Error| format!("Could not keep the account: {e}");
        create_private(&self.dir).map_err(failed)?;
        let lock = File::create(self.dir.join("servers.lock")).map_err(failed)?;
        lock.lock().map_err(failed)?;
        Ok(lock)
    }

    fn change(&self, change: impl FnOnce(&mut Known)) -> Result<(), String> {
        let _lock = self.lock()?;
        self.change_locked(change)
    }

    fn change_locked(&self, change: impl FnOnce(&mut Known)) -> Result<(), String> {
        let mut known = self.known();
        change(&mut known);
        let bytes = serde_json::to_vec_pretty(&known).map_err(|e| e.to_string())?;
        let written = write_private(&self.dir, FILE, &bytes, true);
        written.map_err(|e| format!("Could not keep the account: {e}"))
    }

    fn all_writers(&self) -> BTreeMap<String, BTreeMap<String, Writers>> {
        let bytes = fs::read(self.dir.join(WRITERS)).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    pub fn set_password(&self, server: &str, password: &str) -> Result<(), String> {
        self.change(|known| {
            known.passwords.insert(server.into(), password.into());
        })
    }

    /// The addresses at which the user is signed in, with the names there.
    pub fn signed_in(&self) -> Vec<(String, String)> {
        let accounts = self.known().accounts.into_iter();
        accounts
            .map(|(address, tokens)| (address, tokens.username))
            .collect()
    }

    /// Forgets an account, also there.
    pub fn sign_out(&self, address: &str) -> Result<(), String> {
        self.forget_computer(address);
        let tokens = self.known().accounts.remove(address);
        self.change(|known| drop(known.accounts.remove(address)))?;
        if let Some(tokens) = tokens
            && let Ok(places) = Places::of(address)
            && let Some(revoke) = places.revoke
        {
            let form = [("token", &*tokens.refresh), ("client_id", CLIENT)];
            // It ends by itself later.
            post_form(&revoke, &form).ok();
        }
        Ok(())
    }

    fn token(&self, address: &str, renew: bool) -> Result<String, Failed> {
        let _lock = self.lock().map_err(Failed::Other)?;
        let tokens = self.known().accounts.remove(address);
        let tokens = tokens.ok_or(Failed::SignedOut)?;
        if !renew && tokens.ends > now() + EARLY {
            return Ok(tokens.access);
        }
        let places = Places::of(address).map_err(Failed::Other)?;
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", &tokens.refresh),
            ("client_id", CLIENT),
        ];
        let (status, answer) = post_form(&places.token, &form).map_err(Failed::Other)?;
        // The server may only be down for a moment.
        if status >= 500 {
            let e = format!("{address} does not work now, it answered with {status}");
            return Err(Failed::Other(e));
        }
        let new = read_tokens(&answer, &tokens.username).filter(|_| status == 200);
        let Some(new) = new else {
            let forget = |known: &mut Known| drop(known.accounts.remove(address));
            self.change_locked(forget).map_err(Failed::Other)?;
            return Err(Failed::SignedOut);
        };
        let access = new.access.clone();
        let keep = |known: &mut Known| drop(known.accounts.insert(address.into(), new));
        self.change_locked(keep).map_err(Failed::Other)?;
        Ok(access)
    }

    pub fn ask(
        &self,
        address: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Failed> {
        let body = body.map(Value::to_string);
        for renew in [false, true] {
            let token = self.token(address, renew)?;
            let (status, answer) =
                call(address, &token, method, path, body.as_deref()).map_err(Failed::Other)?;
            if status == 401 {
                continue;
            }
            let answer: Value = serde_json::from_str(&answer).unwrap_or_default();
            if (200..300).contains(&status) {
                return Ok(answer);
            }
            let said = answer["message"].as_str().map(clean);
            let said = said.unwrap_or(format!("{address} answered with {status}"));
            return Err(Failed::Status(status, said));
        }
        Err(Failed::SignedOut)
    }
}

/// What a server says, fit to be shown.
fn clean(text: &str) -> String {
    let text = text.chars().filter(|char| !char.is_control());
    text.take(200).collect()
}

fn call(
    address: &str,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    if !is_safe(address) {
        return Err(format!("{address} is not a safe address"));
    }
    web::send(&Request {
        method,
        url: &format!("{address}{API}{path}"),
        headers: &[
            ("Authorization", &format!("Bearer {token}")),
            ("Content-Type", "application/json"),
        ],
        body,
    })
}

fn post_form(url: &str, form: &[(&str, &str)]) -> Result<(u16, String), String> {
    web::send(&Request {
        method: "POST",
        url,
        headers: &[("Content-Type", "application/x-www-form-urlencoded")],
        body: Some(&encoded(form)),
    })
}

fn read_tokens(answer: &str, username: &str) -> Option<Tokens> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    let text = |name: &str| Some(answer[name].as_str()?.to_owned());
    Some(Tokens {
        username: username.to_owned(),
        access: text("access_token")?,
        refresh: text("refresh_token")?,
        ends: now() + answer["expires_in"].as_u64().unwrap_or(0),
    })
}

/// Where accounts have what OAuth needs.
struct Places {
    authorize: String,
    token: String,
    revoke: Option<String>,
}

impl Places {
    fn of(address: &str) -> Result<Self, String> {
        if !is_safe(address) {
            return Err(format!("{address} is not a safe address"));
        }
        let (status, answer) = web::send(&Request {
            method: "GET",
            url: &format!("{address}/.well-known/oauth-authorization-server"),
            headers: &[],
            body: None,
        })?;
        let answer: Value = serde_json::from_str(&answer).unwrap_or_default();
        // They get the tokens, so they have to be in the same place.
        let place = |name: &str| {
            let place = answer[name].as_str()?;
            let own = place.starts_with(&format!("{address}/"));
            own.then(|| place.to_owned())
        };
        let bad = || format!("{address} can't be used to sign in, it answered with {status}");
        Ok(Self {
            authorize: place("authorization_endpoint").ok_or_else(bad)?,
            token: place("token_endpoint").ok_or_else(bad)?,
            revoke: place("revocation_endpoint"),
        })
    }
}

/// Signing in, which goes on in the browser.
pub struct SignIn {
    address: String,
    /// The page to open.
    pub url: String,
    pub port: u16,
    token: String,
    state: String,
    verifier: String,
    listener: TcpListener,
}

impl SignIn {
    pub fn start(address: &str) -> Result<Self, String> {
        let places = Places::of(address)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let (state, verifier) = (random()?, random()?);
        let query = encoded(&[
            ("response_type", "code"),
            ("client_id", CLIENT),
            ("redirect_uri", &callback(port)),
            ("scope", CLIENT),
            ("resource", &format!("{address}{API}")),
            ("state", &state),
            (
                "code_challenge",
                &URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier)),
            ),
            ("code_challenge_method", "S256"),
        ]);
        Ok(Self {
            address: address.to_owned(),
            url: format!("{}?{query}", places.authorize),
            port,
            token: places.token,
            state,
            verifier,
            listener,
        })
    }

    /// Waits for the browser to come back. Returns the username.
    pub fn finish(self, accounts: &Accounts) -> Result<String, String> {
        let code = self.wait()?;
        let form = [
            ("grant_type", "authorization_code"),
            ("code", &*code),
            ("redirect_uri", &callback(self.port)),
            ("client_id", CLIENT),
            ("code_verifier", &self.verifier),
        ];
        let (status, answer) = post_form(&self.token, &form)?;
        let bad = || {
            format!(
                "{} did not let you in, it answered with {status}",
                self.address
            )
        };
        let mut tokens = read_tokens(&answer, "").ok_or_else(bad)?;
        let (_, me) = call(&self.address, &tokens.access, "GET", "/me", None)?;
        let me: User = serde_json::from_str(&me).map_err(|_| bad())?;
        tokens.username = clean(&me.username);
        let name = tokens.username.clone();
        accounts.change(|known| drop(known.accounts.insert(self.address, tokens)))?;
        Ok(name)
    }

    fn wait(&self) -> Result<String, String> {
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    // Browsers also ask for other things, such as an icon.
                    if let Some(result) = self.answer(stream) {
                        return result;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("You did not sign in".into())
    }

    fn answer(&self, mut stream: TcpStream) -> Option<Result<String, String>> {
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut line = String::new();
        let mut reader = BufReader::new(&stream).take(16 * 1024);
        reader.read_line(&mut line).ok()?;
        // Closing with something unread would reset the connection before the answer is there.
        let mut rest = String::new();
        while reader.read_line(&mut rest).is_ok_and(|count| count > 2) {
            rest.clear();
        }
        let query = line.strip_prefix("GET /callback?");
        let query = query.and_then(|rest| rest.split(' ').next());
        let get = |wanted: &str| {
            let mut pairs = query?.split('&').filter_map(|pair| pair.split_once('='));
            let found = pairs.find(|(name, _)| *name == wanted)?;
            Some(unescaped(found.1))
        };
        // Any page can send the browser here, but doesn't know this.
        let is_own = get("state").is_some_and(|state| state == self.state);
        let result = is_own.then(|| {
            let refused = || clean(&get("error").unwrap_or("something is missing".into()));
            get("code").ok_or_else(|| format!("You did not sign in: {}", refused()))
        });
        let (status, text) = match &result {
            None => ("404 Not Found", "There is nothing here."),
            Some(Ok(_)) => ("200 OK", "You can close this page and go back to kod."),
            Some(Err(_)) => (
                "200 OK",
                "You did not sign in. Go back to kod to try again.",
            ),
        };
        let page = format!(
            "<!doctype html><meta charset=utf-8><title>kod</title><style>:root{{color-scheme:light \
             dark}}body{{font:18px system-ui;margin:20vh auto;max-width:30rem}}</style><p>{text}"
        );
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
            page.len()
        );
        stream.write_all((head + &page).as_bytes()).ok();
        result
    }
}

fn callback(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

#[derive(Default)]
struct Asked {
    opening: Option<Opening>,
    need: Option<Need>,
    /// The server has not let a guest in who has no account.
    refused: bool,
    /// The password that was sent last.
    sent: Option<String>,
}

/// Gets one room of one server what it needs to connect.
pub struct Way {
    accounts: Option<Accounts>,
    /// The first one, also if that leads to another.
    server: String,
    room: OnceLock<String>,
    asked: Mutex<Asked>,
}

impl Way {
    pub fn new(accounts: Option<Accounts>, server: &str) -> Arc<Self> {
        Arc::new(Self {
            accounts,
            server: kod_room::server_address(server).unwrap_or_default(),
            room: OnceLock::new(),
            asked: Mutex::default(),
        })
    }

    /// What was chosen for the accounts of this server in the rooms of a folder.
    pub fn writers(&self, root: &Path) -> Writers {
        let all = self.accounts.as_ref().map(Accounts::all_writers);
        let own =
            all.and_then(|mut all| all.remove(&self.server)?.remove(&*root.to_string_lossy()));
        own.unwrap_or_default()
    }

    /// `None` is the same as for everybody. Returns all of them.
    pub fn set_writer(&self, root: &Path, id: &str, on: Option<bool>) -> Result<Writers, String> {
        let accounts = self.accounts.as_ref();
        let accounts = accounts.ok_or("There is no folder to keep this in")?;
        let _lock = accounts.lock()?;
        let mut all = accounts.all_writers();
        let server = all.entry(self.server.clone()).or_default();
        let writers = server.entry(root.to_string_lossy().into()).or_default();
        match on {
            Some(on) => drop(writers.insert(id.into(), on)),
            None => drop(writers.remove(id)),
        }
        let now = writers.clone();
        server.retain(|_, writers| !writers.is_empty());
        let bytes = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        let written = write_private(&accounts.dir, WRITERS, &bytes, true);
        written.map_err(|e| format!("Could not keep who may write: {e}"))?;
        Ok(now)
    }

    /// The path of the room in the API.
    fn path(&self, end: &str) -> String {
        let room = self.room.get().map_or("", String::as_str);
        format!("/rooms/{room}{end}")
    }

    /// Keeps the password for the server.
    pub fn set_password(&self, password: &str) -> Result<(), String> {
        let accounts = self.accounts.as_ref();
        let accounts = accounts.ok_or("There is no folder to keep the password in")?;
        accounts.set_password(&self.server, password)
    }

    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn need(&self) -> Option<Need> {
        self.asked().need.clone()
    }

    /// The accounts of the server, if it has any.
    pub fn address(&self) -> Option<String> {
        match &self.asked().opening {
            Some(Opening::Ticket(address)) => Some(address.clone()),
            _ => None,
        }
    }

    fn opening(&self, relay: &str) -> Opening {
        if let Some(known) = self.asked().opening.clone() {
            return known;
        }
        let answer = web::send(&Request {
            method: "GET",
            url: &format!("{relay}/.well-known/kod.json"),
            headers: &[],
            body: None,
        });
        // If it can't be reached, connecting says why.
        let Ok((status, answer)) = answer else {
            return Opening::Anyone;
        };
        let answer: Value = serde_json::from_str(&answer).unwrap_or_default();
        let accounts = answer["accounts"].as_str().unwrap_or_default();
        let accounts = accounts.trim_end_matches('/');
        let opening = match answer["opening"].as_str() {
            Some("password") => Opening::Password,
            Some("ticket") if is_safe(accounts) => Opening::Ticket(accounts.into()),
            _ => Opening::Anyone,
        };
        if status == 200 || status == 404 {
            self.asked().opening = Some(opening.clone());
        }
        opening
    }

    fn ticket(
        &self,
        accounts: &Accounts,
        address: &str,
        relay: &str,
        owner: bool,
    ) -> Result<String, Failed> {
        let path = self.path("");
        if owner {
            match accounts.ask(address, "GET", &path, None) {
                Err(Failed::Status(404, _)) => {
                    let access = json!({ "access": Joining::Accounts });
                    accounts.ask(address, "PUT", &path, Some(&access))?;
                }
                known => drop(known?),
            }
        }
        let role = if owner { "host" } else { "guest" };
        let body = json!({ "room": self.room.get(), "role": role, "relay": relay });
        let answer = accounts.ask(address, "POST", "/tickets", Some(&body))?;
        let ticket = answer["ticket"].as_str();
        let missing = || Failed::Other(format!("{address} did not send a ticket"));
        Ok(ticket.ok_or_else(missing)?.to_owned())
    }

    /// What the accounts know about the room. Only for the owner.
    pub fn info(&self) -> Result<RoomInfo, String> {
        let info = self.ask("GET", "", None)?;
        serde_json::from_value(info).map_err(|e| e.to_string())
    }

    pub fn set_joining(&self, access: Joining) -> Result<(), String> {
        let access = json!({ "access": access });
        self.ask("PUT", "", Some(&access)).map(drop)
    }

    pub fn choose(&self, username: &str, on: bool) -> Result<(), String> {
        let path = format!("/people/{}", escaped(username));
        self.ask(if on { "PUT" } else { "DELETE" }, &path, None)
            .map(drop)
    }

    /// Keeps an account out of the room.
    pub fn block(&self, id: &str, on: bool) -> Result<(), String> {
        let path = format!("/blocked/{}", escaped(id));
        self.ask(if on { "PUT" } else { "DELETE" }, &path, None)
            .map(drop)
    }

    /// Makes the accounts forget the room.
    pub fn forget(&self) -> Result<(), String> {
        self.ask("DELETE", "", None).map(drop)
    }

    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let accounts = self.accounts.as_ref().zip(self.address());
        let (accounts, address) = accounts.ok_or("The server has no accounts")?;
        accounts
            .ask(&address, method, &self.path(path), body)
            .map_err(Failed::text)
    }
}

impl ServerAccess for Way {
    fn headers(
        &self,
        relay: &str,
        room: &str,
        owner: bool,
    ) -> Result<Vec<(&'static str, String)>, String> {
        self.room.get_or_init(|| room.to_owned());
        let opening = self.opening(relay);
        let set_need = |need: Option<Need>| self.asked().need = need;
        let accounts = self.accounts.as_ref();
        match opening {
            Opening::Password if owner => {
                let password = accounts.and_then(|own| own.known().passwords.remove(&self.server));
                let Some(password) = password else {
                    set_need(Some(Need::Password { wrong: false }));
                    return Err("The server wants a password to open rooms".into());
                };
                let mut asked = self.asked();
                asked.sent = Some(password.clone());
                asked.need = None;
                Ok(vec![("kod-password", password)])
            }
            Opening::Ticket(address) => {
                let accounts = accounts.ok_or("There is no folder to keep an account in")?;
                match self.ticket(accounts, &address, relay, owner) {
                    Ok(ticket) => {
                        set_need(None);
                        Ok(vec![("kod-ticket", ticket)])
                    }
                    Err(Failed::SignedOut) => {
                        // The owner may let people in who have no account.
                        if !owner && !std::mem::take(&mut self.asked().refused) {
                            set_need(Some(Need::SignIn(address)));
                            return Ok(Vec::new());
                        }
                        let e = format!("You need an account at {address}");
                        set_need(Some(Need::SignIn(address)));
                        Err(e)
                    }
                    Err(Failed::Status(403, _)) => {
                        let e = "Your account may not come into this room. Ask the owner";
                        set_need(Some(Need::OtherAccount(address)));
                        Err(e.into())
                    }
                    Err(e) => Err(e.text()),
                }
            }
            Opening::Anyone | Opening::Password => {
                set_need(None);
                Ok(Vec::new())
            }
        }
    }

    fn refused(&self) {
        let mut asked = self.asked();
        // It may want something else by now.
        let opening = asked.opening.take();
        asked.refused = true;
        if let Some(sent) = asked.sent.take()
            && opening == Some(Opening::Password)
        {
            asked.need = Some(Need::Password { wrong: true });
            drop(asked);
            // Without it, nothing is sent again and again that is wrong.
            if let Some(accounts) = &self.accounts {
                let forget = |known: &mut Known| {
                    if known.passwords.get(&self.server) == Some(&sent) {
                        known.passwords.remove(&self.server);
                    }
                };
                accounts.change(forget).ok();
            }
        }
    }
}

/// `kod login`: signs in without a window, or keeps the password of a server.
pub fn login(dir: &Path, server: &str) -> Result<(), String> {
    let (accounts, server) = (Accounts::new(dir), kod_room::server_address(server)?);
    let way = Way::new(Some(accounts.clone()), &server);
    match way.opening(&server) {
        Opening::Anyone => println!("{server} needs neither an account nor a password"),
        Opening::Password => {
            println!("The password for {server}, which you can see while you type it:");
            let mut password = String::new();
            let read = io::stdin().read_line(&mut password);
            read.map_err(|e| e.to_string())?;
            accounts.set_password(&server, password.trim())?;
            println!("It is kept, and used when you open a room");
        }
        Opening::Ticket(address) => {
            let sign_in = SignIn::start(&address)?;
            println!(
                "Open this page in a browser on this computer:\n\n{}\n",
                sign_in.url
            );
            let port = sign_in.port;
            println!("From another one, first run: ssh -L {port}:127.0.0.1:{port} THIS_COMPUTER");
            let name = sign_in.finish(&accounts)?;
            println!("You are signed in at {address} as {name}");
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Path as Part, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post, put};
    use axum::{Json, Router};
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    /// Accounts of which each request for a token gives another one. Everybody who signs in is the
    /// person whose name is the code.
    pub struct Fake {
        pub address: String,
        key: SigningKey,
        rooms: Mutex<BTreeMap<String, FakeRoom>>,
        /// The names, by the tokens that hold.
        tokens: Mutex<BTreeMap<String, String>>,
        /// The keys by names. Everybody is a friend of all who have one.
        computers: Mutex<BTreeMap<String, Vec<String>>>,
        /// Who has asked whom, and has no answer yet. Those are no friends.
        pub asked: Mutex<Vec<(String, String)>>,
        /// Who has invited whom to which room, and what only they can read.
        invitations: Mutex<Vec<(String, String, String, Value)>>,
        pub renewed: AtomicUsize,
        _runtime: tokio::runtime::Runtime,
    }

    /// The owner, who may join, and who was chosen.
    type FakeRoom = (String, String, Vec<String>);
    type Held = Arc<Mutex<Option<Arc<Fake>>>>;
    type Answer = (StatusCode, Json<Value>);

    fn fake(held: &Held) -> Arc<Fake> {
        Arc::clone(held.lock().unwrap().as_ref().unwrap())
    }

    impl Fake {
        fn user(&self, headers: &HeaderMap) -> Result<String, Answer> {
            let token = headers
                .get("authorization")
                .and_then(|own| own.to_str().ok());
            let token = token.and_then(|own| own.strip_prefix("Bearer "));
            let name = token.and_then(|own| self.tokens.lock().unwrap().get(own).cloned());
            name.ok_or((StatusCode::UNAUTHORIZED, Json(json!({}))))
        }

        fn new_tokens(&self, name: &str) -> Value {
            let token = random().unwrap();
            let mut tokens = self.tokens.lock().unwrap();
            tokens.retain(|_, own| own != name);
            tokens.insert(token.clone(), name.into());
            tokens.insert(format!("r{token}"), name.into());
            json!({ "access_token": token, "refresh_token": format!("r{token}"), "expires_in": 3600 })
        }

        /// As if time had passed.
        pub fn end_tokens(&self) {
            let mut tokens = self.tokens.lock().unwrap();
            tokens.retain(|token, _| token.starts_with('r'));
        }

        pub fn sign_in(&self, accounts: &Accounts, name: &str) {
            let tokens = read_tokens(&self.new_tokens(name).to_string(), name).unwrap();
            let address = self.address.clone();
            accounts
                .change(|known| drop(known.accounts.insert(address, tokens)))
                .unwrap();
        }

        pub fn entry(&self, relay: &str) -> kod_server::Entry {
            let key = URL_SAFE_NO_PAD.encode(self.key.verifying_key().as_bytes());
            let own = kod_server::Accounts::new(&self.address, relay, &[key]);
            kod_server::Entry::Tickets(own.unwrap())
        }

        /// As if somebody had changed it on the web page.
        pub fn set_access(&self, access: &str) {
            for room in self.rooms.lock().unwrap().values_mut() {
                room.1 = access.into();
            }
        }

        pub fn count_rooms(&self) -> usize {
            self.rooms.lock().unwrap().len()
        }

        fn ticket(&self, name: &str, wanted: &Value) -> Option<String> {
            let room = wanted["room"].as_str()?;
            let (owner, access, people) = self.rooms.lock().unwrap().get(room)?.clone();
            let is_host = wanted["role"] == "host";
            let may = match is_host {
                true => owner == name,
                false => {
                    owner == name || access != "chosen" || people.iter().any(|own| own == name)
                }
            };
            let claims = json!({
                "iss": self.address, "aud": wanted["relay"], "sub": format!("id-{name}"),
                "name": name, "exp": now() + 60, "room": room, "role": wanted["role"],
                "anyone": is_host && access == "anyone",
            });
            let encode = |part: Value| URL_SAFE_NO_PAD.encode(part.to_string());
            let signed = format!("{}.{}", encode(json!({ "alg": "EdDSA" })), encode(claims));
            let signature = self.key.sign(signed.as_bytes()).to_bytes();
            may.then(|| format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
        }

        pub fn start() -> Arc<Self> {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"));
            let listener = listener.unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let held = Held::default();
            let routes = Router::new()
                .route("/.well-known/oauth-authorization-server", get(places))
                .route("/oauth/token", post(token))
                .route("/api/kod/v1/me", get(me))
                .route("/api/kod/v1/tickets", post(tickets))
                .route(
                    "/api/kod/v1/rooms/{room}",
                    get(room).put(put_room).delete(delete_room),
                )
                .route(
                    "/api/kod/v1/rooms/{room}/people/{who}",
                    put(choose).delete(choose),
                )
                .route("/api/kod/v1/friends", get(friends).post(ask_friend))
                .route(
                    "/api/kod/v1/friends/{id}",
                    put(answer_friend).delete(answer_friend),
                )
                .route("/api/kod/v1/friends/{id}/keys", get(keys))
                .route("/api/kod/v1/invitations", get(invitations))
                .route("/api/kod/v1/rooms/{room}/invitations/{id}", put(invite))
                .with_state(Arc::clone(&held));
            runtime.spawn(async move { axum::serve(listener, routes).await });
            let fake = Arc::new(Self {
                address,
                key: SigningKey::from_bytes(&[5; 32]),
                rooms: Mutex::default(),
                tokens: Mutex::default(),
                computers: Mutex::default(),
                asked: Mutex::default(),
                invitations: Mutex::default(),
                renewed: AtomicUsize::new(0),
                _runtime: runtime,
            });
            *held.lock().unwrap() = Some(Arc::clone(&fake));
            fake
        }
    }

    async fn places(State(held): State<Held>) -> Json<Value> {
        let at = fake(&held).address.clone();
        Json(json!({
            "authorization_endpoint": format!("{at}/oauth/authorize"),
            "token_endpoint": format!("{at}/oauth/token"),
            "revocation_endpoint": "https://evil.example/revoke",
        }))
    }

    async fn token(State(held): State<Held>, body: String) -> Answer {
        let fake = fake(&held);
        let pairs = body.split('&').filter_map(|pair| pair.split_once('='));
        let form: BTreeMap<_, _> = pairs.map(|(name, own)| (name, unescaped(own))).collect();
        let name = match form["grant_type"].as_str() {
            "refresh_token" => {
                fake.renewed.fetch_add(1, Ordering::Relaxed);
                fake.tokens
                    .lock()
                    .unwrap()
                    .get(&form["refresh_token"])
                    .cloned()
            }
            _ => Some(form["code"].clone()),
        };
        match name {
            Some(name) => (StatusCode::OK, Json(fake.new_tokens(&name))),
            None => (StatusCode::BAD_REQUEST, Json(json!({}))),
        }
    }

    async fn me(State(held): State<Held>, headers: HeaderMap) -> Result<Json<Value>, Answer> {
        let name = fake(&held).user(&headers)?;
        Ok(Json(
            json!({ "id": format!("id-{name}"), "username": name }),
        ))
    }

    async fn friends(State(held): State<Held>, headers: HeaderMap) -> Result<Json<Value>, Answer> {
        let fake = fake(&held);
        let name = fake.user(&headers)?;
        let computers = fake.computers.lock().unwrap();
        let open = fake.asked.lock().unwrap();
        let asked = |from: &str, to: &str| open.iter().any(|(a, b)| (&**a, &**b) == (from, to));
        let those = |fits: &dyn Fn(&str) -> bool| {
            let found = computers.keys().filter(|own| **own != name && fits(own));
            let found = found.map(|own| json!({ "id": format!("id-{own}"), "username": own }));
            found.collect::<Vec<_>>()
        };
        Ok(Json(json!({
            "friends": those(&|own| !asked(own, &name) && !asked(&name, own)),
            "asked": those(&|own| asked(own, &name)),
            "waiting": those(&|own| asked(&name, own)),
        })))
    }

    async fn ask_friend(
        State(held): State<Held>,
        headers: HeaderMap,
        Json(wanted): Json<Value>,
    ) -> Result<StatusCode, Answer> {
        let fake = fake(&held);
        let (from, to) = (fake.user(&headers)?, wanted["username"].as_str().unwrap());
        if !fake.computers.lock().unwrap().contains_key(to) {
            let no = json!({ "message": "there is no such user" });
            return Err((StatusCode::NOT_FOUND, Json(no)));
        }
        fake.asked.lock().unwrap().push((from, to.into()));
        Ok(StatusCode::NO_CONTENT)
    }

    async fn answer_friend(
        State(held): State<Held>,
        headers: HeaderMap,
        Part(id): Part<String>,
    ) -> Result<StatusCode, Answer> {
        let fake = fake(&held);
        let (to, from) = (fake.user(&headers)?, id.strip_prefix("id-").unwrap());
        let mut asked = fake.asked.lock().unwrap();
        asked.retain(|(a, b)| (&**a, b) != (from, &to));
        Ok(StatusCode::NO_CONTENT)
    }

    async fn keys(State(held): State<Held>, Part(id): Part<String>) -> Json<Value> {
        let name = id.strip_prefix("id-").unwrap();
        Json(json!(fake(&held).computers.lock().unwrap()[name]))
    }

    async fn invitations(
        State(held): State<Held>,
        headers: HeaderMap,
        uri: axum::http::Uri,
    ) -> Result<Json<Value>, Answer> {
        let fake = fake(&held);
        let name = fake.user(&headers)?;
        let key = uri.query().and_then(|own| own.strip_prefix("key="));
        let key = &key.unwrap().to_owned();
        let mut computers = fake.computers.lock().unwrap();
        let own = computers.entry(name.clone()).or_default();
        if !own.contains(key) {
            own.push(key.clone());
        }
        let all = fake.invitations.lock().unwrap();
        let sent = all.iter().filter(|(_, to, _, _)| *to == name);
        let sent = sent.map(|(from, _, room, boxes)| {
            let from = json!({ "id": format!("id-{from}"), "username": from });
            json!({ "from": from, "room": room, "box": boxes[key] })
        });
        Ok(Json(json!(sent.collect::<Vec<_>>())))
    }

    async fn invite(
        State(held): State<Held>,
        headers: HeaderMap,
        Part((room, id)): Part<(String, String)>,
        Json(sent): Json<Value>,
    ) -> Result<StatusCode, Answer> {
        let fake = fake(&held);
        let (from, to) = (fake.user(&headers)?, id.strip_prefix("id-").unwrap());
        let mut all = fake.invitations.lock().unwrap();
        all.retain(|(_, own, at, _)| (&**own, at) != (to, &room));
        all.push((from, to.into(), room, sent["boxes"].clone()));
        Ok(StatusCode::NO_CONTENT)
    }

    async fn tickets(
        State(held): State<Held>,
        headers: HeaderMap,
        Json(wanted): Json<Value>,
    ) -> Result<Json<Value>, Answer> {
        let fake = fake(&held);
        let name = fake.user(&headers)?;
        let ticket = fake.ticket(&name, &wanted);
        let ticket = ticket.ok_or((StatusCode::FORBIDDEN, Json(json!({ "message": "no" }))))?;
        Ok(Json(json!({ "ticket": ticket })))
    }

    async fn room(
        State(held): State<Held>,
        headers: HeaderMap,
        Part(id): Part<String>,
    ) -> Result<Json<Value>, Answer> {
        let fake = fake(&held);
        fake.user(&headers)?;
        let room = fake.rooms.lock().unwrap().get(&id).cloned();
        let (_, access, people) = room.ok_or((StatusCode::NOT_FOUND, Json(json!({}))))?;
        let people = people
            .iter()
            .map(|own| json!({ "id": own, "username": own }));
        let people: Vec<_> = people.collect();
        Ok(Json(
            json!({ "access": access, "people": people, "blocked": [] }),
        ))
    }

    async fn put_room(
        State(held): State<Held>,
        headers: HeaderMap,
        Part(id): Part<String>,
        Json(wanted): Json<Value>,
    ) -> Result<StatusCode, Answer> {
        let fake = fake(&held);
        let name = fake.user(&headers)?;
        let mut rooms = fake.rooms.lock().unwrap();
        let room = rooms.entry(id).or_insert((name, String::new(), Vec::new()));
        room.1 = wanted["access"].as_str().unwrap().into();
        Ok(StatusCode::NO_CONTENT)
    }

    async fn delete_room(State(held): State<Held>, Part(id): Part<String>) -> StatusCode {
        fake(&held).rooms.lock().unwrap().remove(&id);
        StatusCode::NO_CONTENT
    }

    async fn choose(
        State(held): State<Held>,
        method: axum::http::Method,
        Part((id, who)): Part<(String, String)>,
    ) -> StatusCode {
        let fake = fake(&held);
        let mut rooms = fake.rooms.lock().unwrap();
        let people = &mut rooms.get_mut(&id).unwrap().2;
        people.retain(|own| *own != who);
        if method == axum::http::Method::PUT {
            people.push(who);
        }
        StatusCode::NO_CONTENT
    }

    #[test]
    fn signs_in_with_the_browser_and_stays_signed_in() {
        let fake = Fake::start();
        let dir = tempfile::tempdir().unwrap();
        let accounts = Accounts::new(dir.path());
        let sign_in = SignIn::start(&fake.address).unwrap();
        assert!(sign_in.url.contains("resource=http%3A%2F%2F127.0.0.1"));
        let at = callback(sign_in.port);
        let state = sign_in.state.clone();
        let own = accounts.clone();
        let done = thread::spawn(move || sign_in.finish(&own));
        // Another page doesn't know the state, so it can't sign the user in as somebody else.
        for (query, status) in [
            ("code=eve".to_owned(), 404),
            ("code=eve&state=x".into(), 404),
            (format!("code=b%C3%B6b&state={state}"), 200),
        ] {
            let url = format!("{at}?{query}");
            let (method, headers, body) = ("GET", &[][..], None);
            let answer = web::send(&Request {
                method,
                url: &url,
                headers,
                body,
            });
            assert_eq!(answer.unwrap().0, status, "{query}");
        }
        assert_eq!(done.join().unwrap().unwrap(), "böb");
        assert_eq!(accounts.signed_in(), [(fake.address.clone(), "böb".into())]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = fs::metadata(dir.path().join("online").join(FILE)).unwrap();
            assert_eq!(file.permissions().mode() & 0o077, 0);
        }

        // Windows that ask at the same time renew only once.
        fake.end_tokens();
        let old = accounts.known().accounts[&fake.address].access.clone();
        accounts
            .change(|known| known.accounts.get_mut(&fake.address).unwrap().ends = 0)
            .unwrap();
        let asks: Vec<_> = (0..4)
            .map(|_| {
                let (accounts, address) = (accounts.clone(), fake.address.clone());
                thread::spawn(move || accounts.token(&address, false).unwrap())
            })
            .collect();
        let new: Vec<_> = asks.into_iter().map(|own| own.join().unwrap()).collect();
        assert!(new.iter().all(|own| *own == new[0] && *own != old));
        assert_eq!(fake.renewed.load(Ordering::Relaxed), 1);

        fake.tokens.lock().unwrap().clear();
        let gone = accounts.ask(&fake.address, "GET", "/me", None);
        assert!(matches!(gone, Err(Failed::SignedOut)));
        assert!(accounts.signed_in().is_empty());
    }

    #[test]
    fn only_safe_addresses_get_tokens() {
        for good in ["https://a.b", "http://127.0.0.1:1", "http://localhost"] {
            assert!(is_safe(good), "{good}");
        }
        for bad in [
            "http://a.b",
            "http://127.0.0.1.a.b",
            "http://localhost.a",
            "ftp://a",
        ] {
            assert!(!is_safe(bad), "{bad}");
        }
        assert!(call("http://a.b", "t", "GET", "/me", None).is_err());
        let fake = Fake::start();
        // What is somewhere else is not used.
        assert!(Places::of(&fake.address).unwrap().revoke.is_none());
        assert_eq!(unescaped(&escaped("a b/ğ&%=+")), "a b/ğ&%=+");
    }
}
