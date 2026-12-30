//! The connection to the server, which comes back by itself.

use std::time::Duration;

use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::Notify;
use tokio::sync::mpsc::{Sender, UnboundedSender, unbounded_channel};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, Request};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::invite::Invite;

const PATIENCE: Duration = Duration::from_secs(15);
/// The server sends a ping every 30 seconds.
const SILENCE: Duration = Duration::from_secs(90);
const FIRST_WAIT: Duration = Duration::from_millis(500);
const LAST_WAIT: Duration = Duration::from_secs(15);
const MAX_FRAME: usize = 128 * 1024;

/// How often a server may lead to another one.
const MAX_MOVES: usize = 3;

/// What a server wants to know before it lets somebody in, see `docs/protocol.md`.
pub trait Access: Send + Sync {
    /// The headers to connect with. This can take long. `relay` is the address of the server. An error
    /// says why it doesn't work now, and it is asked again later.
    fn headers(
        &self,
        relay: &str,
        room: &str,
        owner: bool,
    ) -> Result<Vec<(&'static str, String)>, String>;

    /// The server has not taken them.
    fn refused(&self) {}
}

/// For servers that want nothing.
pub struct NoAccess;

impl Access for NoAccess {
    fn headers(&self, _: &str, _: &str, _: bool) -> Result<Vec<(&'static str, String)>, String> {
        Ok(Vec::new())
    }
}

pub enum Net {
    /// Connected. Dropping the sender closes the connection for good.
    Up(UnboundedSender<Vec<u8>>),
    Frame(Vec<u8>),
    /// Not connected, and why. It tries again.
    Down(String),
}

fn reason(error: &Error, owner: bool) -> String {
    let Error::Http(answer) = error else {
        return match error {
            Error::Io(e) => format!("The server can't be reached: {e}"),
            Error::Tls(e) => format!("The server can't be trusted: {e}"),
            e => format!("The server can't be reached: {e}"),
        };
    };
    match answer.status().as_u16() {
        404 if !owner => "The owner of the room is not there".into(),
        401 if owner => "The server does not let you open a room".into(),
        401 => "The server does not let you into this room".into(),
        403 => "The server does not let the owner in".into(),
        426 => "The server needs another version of kod".into(),
        429 => "The room is full".into(),
        503 => "The server has no space for more rooms".into(),
        status => format!("The server answered with {status}"),
    }
}

fn request(
    url: &str,
    token: Option<&str>,
    headers: Vec<(&'static str, String)>,
) -> Result<Request<()>, String> {
    let request = url.into_client_request();
    let mut request = request.map_err(|e| format!("The address is not right: {e}"))?;
    let token = token.map(|token| ("authorization", format!("Bearer {token}")));
    for (name, value) in token.into_iter().chain(headers) {
        let mut value =
            HeaderValue::from_str(&value).map_err(|_| format!("{name} is not right"))?;
        value.set_sensitive(true);
        request.headers_mut().insert(name, value);
    }
    Ok(request)
}

/// The host in an address, without the port.
fn host_of(address: &str) -> Option<&str> {
    let (_, rest) = address.split_once("://")?;
    let host = rest.split('/').next()?;
    let end = match host.rfind(']') {
        Some(end) => end + 1,
        None => host.find(':').unwrap_or(host.len()),
    };
    Some(&host[..end]).filter(|host| !host.is_empty())
}

/// The server that another one leads to. It has to belong to the first one, as it gets the same
/// passwords.
fn moved(first: &str, room: &str, location: &str) -> Option<String> {
    let address = location.strip_suffix(&format!("/r/{room}"))?;
    let address = crate::invite::server(address).ok()?;
    let (own, new) = (host_of(first)?, host_of(&address)?);
    let belongs = new == own || new.ends_with(&format!(".{own}"));
    let is_safe = address.starts_with("https://") || first.starts_with("http://");
    (belongs && is_safe).then_some(address)
}

/// Stays connected until nobody listens any more, or the sender of a connection is dropped.
///
/// `again` connects at once, also if there is a connection.
pub async fn keep(
    invite: Invite,
    token: Option<String>,
    access: Arc<dyn Access>,
    again: Arc<Notify>,
    to: Sender<Net>,
) {
    // Only does something the first time.
    #[cfg(not(any(windows, target_os = "macos")))]
    #[expect(
        deprecated,
        reason = "the others need a C compiler, and TLS only hides who talks"
    )]
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();

    let owner = token.is_some();
    let mut wait = FIRST_WAIT;
    let (mut relay, mut moves) = (invite.server.clone(), 0);
    loop {
        let asked = (Arc::clone(&access), relay.clone(), invite.room.clone());
        let headers = tokio::task::spawn_blocking(move || {
            let (access, relay, room) = asked;
            access.headers(&relay, &room, owner)
        });
        let headers = tokio::select! {
            headers = headers => headers.unwrap_or_else(|e| Err(e.to_string())),
            () = to.closed() => return,
        };
        let url = Invite {
            server: relay.clone(),
            ..invite.clone()
        };
        let url = url.socket(owner);
        let request = headers.and_then(|headers| request(&url, token.as_deref(), headers));
        let request = match request {
            Ok(request) => request,
            Err(why) => {
                if to.send(Net::Down(why)).await.is_err() {
                    return;
                }
                tokio::select! {
                    () = sleep(LAST_WAIT) => {}
                    () = again.notified() => {}
                    () = to.closed() => return,
                }
                continue;
            }
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME))
            .max_frame_size(Some(MAX_FRAME));
        let connect = connect_async_with_config(request, Some(config), true);
        let connected = tokio::select! {
            connected = timeout(PATIENCE, connect) => connected,
            () = to.closed() => return,
        };
        let why = match connected {
            Err(_) => "The server does not answer".into(),
            Ok(Err(e)) => {
                if let Error::Http(answer) = &e {
                    let status = answer.status().as_u16();
                    let location = answer.headers().get("location");
                    let location = location.and_then(|own| own.to_str().ok());
                    let next = location.and_then(|own| moved(&invite.server, &invite.room, own));
                    if let Some(next) = next.filter(|_| status == 307 && moves < MAX_MOVES) {
                        (relay, moves) = (next, moves + 1);
                        continue;
                    }
                    if status == 401 {
                        access.refused();
                    }
                }
                reason(&e, owner)
            }
            Ok(Ok((socket, _))) => {
                wait = FIRST_WAIT;
                let (sender, mut waiting) = unbounded_channel::<Vec<u8>>();
                if to.send(Net::Up(sender)).await.is_err() {
                    return;
                }
                let (mut sink, mut stream) = socket.split();
                let write = async {
                    while let Some(frame) = waiting.recv().await {
                        let sent = timeout(PATIENCE, sink.send(Message::binary(frame))).await;
                        if !matches!(sent, Ok(Ok(()))) {
                            return false;
                        }
                    }
                    timeout(PATIENCE, sink.close()).await.ok();
                    true
                };
                let read = async {
                    while let Ok(Some(Ok(message))) = timeout(SILENCE, stream.next()).await {
                        if let Message::Binary(frame) = message
                            && to.send(Net::Frame(frame.into())).await.is_err()
                        {
                            break;
                        }
                    }
                };
                let done = tokio::select! {
                    done = write => done,
                    () = read => false,
                    () = again.notified() => false,
                };
                if done {
                    return;
                }
                "The connection was lost".into()
            }
        };
        if to.send(Net::Down(why)).await.is_err() {
            return;
        }
        // The room may be somewhere else by now.
        (relay, moves) = (invite.server.clone(), 0);
        tokio::select! {
            () = sleep(wait) => {}
            () = again.notified() => {}
            () = to.closed() => return,
        }
        wait = (wait * 2).min(LAST_WAIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moves_to_servers_that_belong_together() {
        let to = |first: &str, location: &str| moved(first, "x", location);
        let good = to("https://kod.cafe", "https://r2.kod.cafe/r/x");
        assert_eq!(good.as_deref(), Some("https://r2.kod.cafe"));
        assert!(to("http://127.0.0.1:1", "http://127.0.0.1:2/r/x").is_some());
        for bad in [
            "https://evil.com/r/x",
            "https://evilkod.cafe/r/x",
            "https://kod.cafe.evil.com/r/x",
            "https://kod.cafe@evil.com/r/x",
            "http://r2.kod.cafe/r/x",
            "https://r2.kod.cafe/r/y",
            "/r/x",
        ] {
            assert_eq!(to("https://kod.cafe", bad), None, "{bad}");
        }
        assert_eq!(host_of("http://[::1]:80/a"), Some("[::1]"));
    }
}
