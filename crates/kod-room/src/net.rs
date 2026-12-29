//! The connection to the server, which comes back by itself.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc::{Sender, UnboundedSender, unbounded_channel};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, Request};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error, Message};

const PATIENCE: Duration = Duration::from_secs(15);
/// The server sends a ping every 30 seconds.
const SILENCE: Duration = Duration::from_secs(90);
const FIRST_WAIT: Duration = Duration::from_millis(500);
const LAST_WAIT: Duration = Duration::from_secs(15);
const MAX_FRAME: usize = 128 * 1024;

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
        403 => "The server does not let the owner in".into(),
        426 => "The server needs another version of kod".into(),
        429 => "The room is full".into(),
        503 => "The server has no space for more rooms".into(),
        status => format!("The server answered with {status}"),
    }
}

fn request(url: &str, token: Option<&str>) -> Result<Request<()>, String> {
    let request = url.into_client_request();
    let mut request = request.map_err(|e| format!("The address is not right: {e}"))?;
    if let Some(token) = token {
        let mut token = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "The token is not right")?;
        token.set_sensitive(true);
        request.headers_mut().insert("authorization", token);
    }
    Ok(request)
}

/// Stays connected until nobody listens any more, or the sender of a connection is dropped.
pub async fn keep(url: String, token: Option<String>, to: Sender<Net>) {
    // Only does something the first time.
    #[cfg(not(any(windows, target_os = "macos")))]
    #[expect(
        deprecated,
        reason = "the others need a C compiler, and TLS only hides who talks"
    )]
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();

    let mut wait = FIRST_WAIT;
    loop {
        let request = match request(&url, token.as_deref()) {
            Ok(request) => request,
            Err(e) => {
                to.send(Net::Down(e)).await.ok();
                return;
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
            Ok(Err(e)) => reason(&e, token.is_some()),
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
        tokio::select! {
            () = sleep(wait) => {}
            () = to.closed() => return,
        }
        wait = (wait * 2).min(LAST_WAIT);
    }
}
