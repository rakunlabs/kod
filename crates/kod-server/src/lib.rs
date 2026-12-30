//! Passes messages between the owner of a room and the guests. They are encrypted, and the key is
//! not known here.
//!
//! The owner connects to `/r/ROOM/host` with a token whose hash is the name of the room, so nobody
//! else can open it. Guests connect to `/r/ROOM`. Guests send and get messages as they are. For the
//! owner, each has a byte for its kind and four for the guest in front of it. `docs/protocol.md` says
//! more.

#![deny(unsafe_code)]

mod entry;
mod web;

pub use entry::{Accounts, Entry, Person};

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::accept_hdr_async_with_config;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// The version of how the server is used.
const VERSION: &str = "v=1";
/// The kinds of messages between the server and the owner.
const JOINED: u8 = 0;
const MESSAGE: u8 = 1;
const LEFT: u8 = 2;
const HEAD: usize = 5;

/// An encrypted message has at most 65535 bytes. Longer ones are sent in parts.
const MAX_MESSAGE: usize = 65_535 + HEAD;
/// How many messages can wait for a slow connection.
const WAITING: usize = 256;
/// How long a connection may block the one that sends to it.
const PATIENCE: Duration = Duration::from_secs(10);
const PING: Duration = Duration::from_secs(30);
/// Answers to pings come within this time, or the other side is gone.
const SILENCE: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub rooms: usize,
    pub guests: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            rooms: 1000,
            guests: 32,
        }
    }
}

/// How a server is run.
#[derive(Clone, Default)]
pub struct Config {
    pub limits: Limits,
    pub entry: Entry,
}

struct Room {
    /// Tells it from one with the same name whose owner has connected again.
    number: u64,
    host: Sender<Message>,
    guests: HashMap<u32, Sender<Message>>,
    next_guest: u32,
    /// Guests need no ticket.
    anyone: bool,
}

#[derive(Default)]
struct Rooms {
    open: HashMap<String, Room>,
    next: u64,
}

struct Server {
    rooms: Mutex<Rooms>,
    limits: Limits,
    entry: Entry,
}

enum Way {
    /// Whether guests need no ticket.
    Host(bool),
    Guest(Option<Person>),
}

/// Takes connections for as long as the program runs.
pub async fn serve(listener: TcpListener, Config { limits, entry }: Config) {
    let server = Arc::new(Server {
        rooms: Mutex::default(),
        limits,
        entry,
    });
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(Arc::clone(&server).take(stream));
            }
            // Such as when too many files are open.
            Err(_) => sleep(Duration::from_millis(100)).await,
        }
    }
}

/// The name of the room that a token opens.
fn room_of(token: &str) -> Option<String> {
    let token = URL_SAFE_NO_PAD.decode(token).ok()?;
    let hash = Sha256::digest(token);
    Some(URL_SAFE_NO_PAD.encode(&hash[..16]))
}

fn framed(kind: u8, guest: u32, message: &[u8]) -> Message {
    let mut out = Vec::with_capacity(HEAD + message.len());
    out.push(kind);
    out.extend(guest.to_be_bytes());
    out.extend(message);
    Message::binary(out)
}

impl Server {
    fn rooms(&self) -> MutexGuard<'_, Rooms> {
        self.rooms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn take(self: Arc<Self>, mut stream: TcpStream) {
        stream.set_nodelay(true).ok();
        let Ok(Some(head)) = timeout(PATIENCE, web::head(&stream)).await else {
            return;
        };
        if !web::wants_socket(&head) {
            timeout(PATIENCE, web::answer(&mut stream, &head, &self.entry))
                .await
                .ok();
            return;
        }
        let mut way = None;
        let check = |request: &Request, response: Response| match self.check(request) {
            Ok(found) => {
                way = Some(found);
                Ok(response)
            }
            Err(status) => {
                let mut refusal = ErrorResponse::new(None);
                *refusal.status_mut() = status;
                Err(refusal)
            }
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let socket = accept_hdr_async_with_config(stream, check, Some(config));
        let Ok(Ok(socket)) = timeout(PATIENCE, socket).await else {
            return;
        };
        match way {
            Some((Way::Host(anyone), room)) => self.host(socket, room, anyone).await,
            Some((Way::Guest(who), room)) => self.guest(socket, room, who).await,
            None => {}
        }
    }

    fn check(&self, request: &Request) -> Result<(Way, String), StatusCode> {
        let path = request.uri().path();
        let rest = path.strip_prefix("/r/").ok_or(StatusCode::NOT_FOUND)?;
        if request.uri().query() != Some(VERSION) {
            return Err(StatusCode::UPGRADE_REQUIRED);
        }
        let header = |name| request.headers().get(name)?.to_str().ok();
        let ticket = header("kod-ticket");
        let rooms = self.rooms();
        if let Some(room) = rest.strip_suffix("/host") {
            let token = header("authorization").and_then(|token| token.strip_prefix("Bearer "));
            if token.and_then(room_of).as_deref() != Some(room) {
                return Err(StatusCode::FORBIDDEN);
            }
            let anyone = self.entry.may_open(room, header("kod-password"), ticket);
            let anyone = anyone.ok_or(StatusCode::UNAUTHORIZED)?;
            if rooms.open.len() >= self.limits.rooms && !rooms.open.contains_key(room) {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            return Ok((Way::Host(anyone), room.to_owned()));
        }
        let room = rooms.open.get(rest).ok_or(StatusCode::NOT_FOUND)?;
        let who = self.entry.may_join(rest, room.anyone, ticket);
        let who = who.ok_or(StatusCode::UNAUTHORIZED)?;
        match room.guests.len() >= self.limits.guests {
            true => Err(StatusCode::TOO_MANY_REQUESTS),
            false => Ok((Way::Guest(who), rest.to_owned())),
        }
    }

    async fn host(&self, socket: WebSocketStream<TcpStream>, name: String, anyone: bool) {
        let (sender, waiting) = channel(WAITING);
        let number = {
            let mut rooms = self.rooms();
            rooms.next += 1;
            let room = Room {
                number: rooms.next,
                host: sender,
                guests: HashMap::new(),
                next_guest: 1,
                anyone,
            };
            // This ends the connections of a room that was there. Its owner has come back.
            rooms.open.insert(name.clone(), room);
            rooms.next
        };
        let own = |guest: u32, remove: bool| {
            let mut rooms = self.rooms();
            let room = rooms.open.get_mut(&name);
            let room = room.filter(|room| room.number == number)?;
            match remove {
                true => room.guests.remove(&guest),
                false => room.guests.get(&guest).cloned(),
            }
        };
        let next = |message: Vec<u8>| {
            let Some((head, message)) = message.split_first_chunk::<HEAD>() else {
                return Next::Stop;
            };
            let [kind, guest @ ..] = *head;
            let guest = u32::from_be_bytes(guest);
            match own(guest, kind == LEFT) {
                Some(to) if kind == MESSAGE => {
                    Next::Send(guest, to, Message::binary(message.to_vec()))
                }
                _ => Next::Go,
            }
        };
        let blocked = |guest| {
            own(guest, true);
            true
        };
        run(socket, waiting, next, blocked).await;
        let mut rooms = self.rooms();
        if rooms
            .open
            .get(&name)
            .is_some_and(|room| room.number == number)
        {
            rooms.open.remove(&name);
        }
    }

    async fn guest(&self, socket: WebSocketStream<TcpStream>, name: String, who: Option<Person>) {
        let (sender, waiting) = channel(WAITING);
        let (host, number, guest) = {
            let mut rooms = self.rooms();
            // It can have closed since the check.
            let Some(room) = rooms.open.get_mut(&name) else {
                return;
            };
            let is_known = who.is_some() || room.anyone;
            if room.guests.len() >= self.limits.guests || !is_known {
                return;
            }
            let guest = room.next_guest;
            room.next_guest += 1;
            room.guests.insert(guest, sender);
            (room.host.clone(), room.number, guest)
        };
        let who = who.and_then(|who| serde_json::to_vec(&who).ok());
        let joined = framed(JOINED, guest, &who.unwrap_or_default());
        if host.send_timeout(joined, PATIENCE).await.is_ok() {
            let next = |message: Vec<u8>| {
                Next::Send(guest, host.clone(), framed(MESSAGE, guest, &message))
            };
            run(socket, waiting, next, |_| false).await;
        }
        if let Some(room) = self.rooms().open.get_mut(&name)
            && room.number == number
        {
            room.guests.remove(&guest);
        }
        let left = framed(LEFT, guest, &[]);
        host.send_timeout(left, PATIENCE).await.ok();
    }
}

/// What to do after a message.
enum Next {
    Go,
    Stop,
    /// Pass this on, for the guest with a number.
    Send(u32, Sender<Message>, Message),
}

/// Sends what waits, and does what `next` says for what comes, until one of both ends. `blocked` says
/// whether to go on when a message could not be passed on.
async fn run(
    socket: WebSocketStream<TcpStream>,
    mut waiting: Receiver<Message>,
    next: impl Fn(Vec<u8>) -> Next,
    blocked: impl Fn(u32) -> bool,
) {
    let (mut sink, mut stream) = socket.split();
    let write = async {
        let mut ping = interval(PING);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let (message, last) = tokio::select! {
                message = waiting.recv() => match message {
                    Some(message) => (message, false),
                    None => (Message::Close(None), true),
                },
                _ = ping.tick() => (Message::Ping(Vec::new().into()), false),
            };
            let sent = timeout(PATIENCE, sink.send(message)).await;
            if last || !matches!(sent, Ok(Ok(()))) {
                break;
            }
        }
    };
    let read = async {
        while let Ok(Some(Ok(message))) = timeout(SILENCE, stream.next()).await {
            match message {
                Message::Binary(message) => match next(message.into()) {
                    Next::Go => {}
                    Next::Stop => break,
                    Next::Send(guest, to, message) => {
                        let sent = to.send_timeout(message, PATIENCE).await;
                        if sent.is_err() && !blocked(guest) {
                            break;
                        }
                    }
                },
                Message::Ping(_) | Message::Pong(_) => {}
                _ => break,
            }
        }
    };
    tokio::select! {
        () = write => {}
        () = read => {}
    }
}

#[cfg(test)]
mod tests {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::{MaybeTlsStream, connect_async};

    use super::*;

    type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

    async fn start(limits: Limits) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let entry = Entry::default();
        tokio::spawn(serve(listener, Config { limits, entry }));
        format!("ws://{at}/r/")
    }

    async fn open(url: &str, token: Option<&str>) -> Result<Socket, u16> {
        let mut request = url.into_client_request().unwrap();
        if let Some(token) = token {
            let token = format!("Bearer {token}").parse().unwrap();
            request.headers_mut().insert("authorization", token);
        }
        match connect_async(request).await {
            Ok((socket, _)) => Ok(socket),
            Err(tokio_tungstenite::tungstenite::Error::Http(answer)) => {
                Err(answer.status().as_u16())
            }
            Err(e) => panic!("{e}"),
        }
    }

    async fn next(socket: &mut Socket) -> Option<Vec<u8>> {
        loop {
            let message = timeout(PATIENCE, socket.next()).await.unwrap();
            match message {
                Some(Ok(Message::Binary(message))) => return Some(message.into()),
                Some(Ok(Message::Ping(_))) => {}
                _ => return None,
            }
        }
    }

    #[tokio::test]
    async fn passes_messages_on() {
        let at = start(Limits {
            rooms: 1,
            guests: 1,
        })
        .await;
        let token = URL_SAFE_NO_PAD.encode([7; 32]);
        let room = room_of(&token).unwrap();
        let (own, guests) = (format!("{at}{room}/host?v=1"), format!("{at}{room}?v=1"));
        assert_eq!(open(&guests, None).await.err(), Some(404));
        assert_eq!(open(&own, None).await.err(), Some(403));
        assert_eq!(open(&own, Some("abcd")).await.err(), Some(403));
        assert_eq!(open(&format!("{at}{room}"), None).await.err(), Some(426));

        let mut host = open(&own, Some(&token)).await.unwrap();
        let other = URL_SAFE_NO_PAD.encode([8; 32]);
        let full = format!("{at}{}/host?v=1", room_of(&other).unwrap());
        assert_eq!(open(&full, Some(&other)).await.err(), Some(503));

        let mut guest = open(&guests, None).await.unwrap();
        assert_eq!(next(&mut host).await.unwrap(), [JOINED, 0, 0, 0, 1]);
        assert_eq!(open(&guests, None).await.err(), Some(429));
        guest.send(Message::binary(vec![5, 6])).await.unwrap();
        assert_eq!(next(&mut host).await.unwrap(), [MESSAGE, 0, 0, 0, 1, 5, 6]);
        for to in [9, 1] {
            let message = framed(MESSAGE, to, &[to as u8]);
            host.send(message).await.unwrap();
        }
        assert_eq!(next(&mut guest).await.unwrap(), [1]);
        host.send(framed(LEFT, 1, &[])).await.unwrap();
        assert_eq!(next(&mut guest).await, None);
        assert_eq!(next(&mut host).await.unwrap(), [LEFT, 0, 0, 0, 1]);

        let mut guest = open(&guests, None).await.unwrap();
        assert_eq!(next(&mut host).await.unwrap(), [JOINED, 0, 0, 0, 2]);
        // The owner comes back before the server knows that the old connection is dead.
        let again = open(&own, Some(&token)).await.unwrap();
        assert_eq!(next(&mut guest).await, None);
        drop(again);
        while open(&guests, None).await.is_ok() {
            sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn ends_connections_that_send_too_much() {
        let at = start(Limits::default()).await;
        let token = URL_SAFE_NO_PAD.encode([7; 32]);
        let own = format!("{at}{}/host?v=1", room_of(&token).unwrap());
        let mut host = open(&own, Some(&token)).await.unwrap();
        host.send(Message::binary(vec![0; MAX_MESSAGE + 1]))
            .await
            .ok();
        assert_eq!(next(&mut host).await, None);
    }

    #[tokio::test]
    async fn tells_the_owner_who_has_come() {
        use entry::tests::{accounts, claims, sign};
        use serde_json::json;

        let (key, entry) = accounts();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("ws://{}/r/", listener.local_addr().unwrap());
        let limits = Limits::default();
        tokio::spawn(serve(listener, Config { limits, entry }));
        let token = URL_SAFE_NO_PAD.encode([7; 32]);
        let room = room_of(&token).unwrap();
        let ticket = |role: &str| {
            let head = json!({ "alg": "EdDSA" });
            sign(&key, &head, &claims(&room, role))
        };
        let connect = |end: &str, token: Option<&str>, ticket: Option<String>| {
            let mut request = format!("{at}{room}{end}?v=1")
                .into_client_request()
                .unwrap();
            let token = token.map(|token| ("authorization", format!("Bearer {token}")));
            for (name, value) in token
                .into_iter()
                .chain(ticket.map(|own| ("kod-ticket", own)))
            {
                request.headers_mut().insert(name, value.parse().unwrap());
            }
            async move {
                match connect_async(request).await {
                    Ok((socket, _)) => Ok(socket),
                    Err(tokio_tungstenite::tungstenite::Error::Http(answer)) => {
                        Err(answer.status().as_u16())
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        };
        let own = Some(token.as_str());
        assert_eq!(connect("/host", own, None).await.err(), Some(401));
        let wrong = connect("/host", own, Some(ticket("guest")));
        assert_eq!(wrong.await.err(), Some(401));
        // A ticket doesn't replace what makes somebody the owner.
        let wrong = connect("/host", None, Some(ticket("host")));
        assert_eq!(wrong.await.err(), Some(403));
        let mut host = connect("/host", own, Some(ticket("host"))).await.unwrap();
        assert_eq!(connect("", None, None).await.err(), Some(401));
        let _guest = connect("", None, Some(ticket("guest"))).await.unwrap();
        let came = next(&mut host).await.unwrap();
        assert_eq!(came[..HEAD], [JOINED, 0, 0, 0, 1]);
        let who: Person = serde_json::from_slice(&came[HEAD..]).unwrap();
        assert_eq!((who.id.as_str(), who.name.as_str()), ("7", "Bob"));
    }
}
