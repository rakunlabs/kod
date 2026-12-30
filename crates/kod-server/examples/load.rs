//! Finds out how much a server can take. Each guest sends small messages, and the owner of the room
//! passes them on to all guests, as kod does while people type.
//!
//! `cargo run --release -p kod-server --example load -- ADDRESS ROOMS GUESTS MESSAGES SECONDS`, where
//! `MESSAGES` is how many each guest sends in a second. The server has to be one where anyone can open
//! rooms. `ADDRESS` can be several with commas between them, as one computer can only connect about
//! 28000 times to the same one.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::watch::{Receiver, channel};
use tokio::time::{MissedTickBehavior, interval, sleep};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

const SIZE: usize = 200;
const HEAD: usize = 5;
const MESSAGE: u8 = 1;

type Times = Arc<Mutex<Vec<Duration>>>;

async fn host(url: String, token: String, guests: u32) {
    let mut request = url.into_client_request().unwrap();
    let token = format!("Bearer {token}").parse().unwrap();
    request.headers_mut().insert("authorization", token);
    let (socket, _) = connect_async_with_config(request, None, true)
        .await
        .expect("open a room");
    tokio::spawn(async move {
        let (mut sink, mut stream) = socket.split();
        while let Some(Ok(message)) = stream.next().await {
            let Message::Binary(message) = message else {
                continue;
            };
            if message[0] != MESSAGE {
                continue;
            }
            for guest in 1..=guests {
                let mut out = message.to_vec();
                out[1..HEAD].copy_from_slice(&guest.to_be_bytes());
                if sink.feed(Message::binary(out)).await.is_err() {
                    return;
                }
            }
            if sink.flush().await.is_err() {
                return;
            }
        }
    });
}

async fn guest(
    url: String,
    every: Duration,
    delay: Duration,
    start: Instant,
    mut go: Receiver<bool>,
    times: Times,
) {
    let mut tries = 0;
    let socket = loop {
        match connect_async_with_config(&url, None, true).await {
            Ok((socket, _)) => break socket,
            // The owner knows a bit earlier than the others that the room is open.
            Err(Error::Http(answer)) if answer.status() == 404 && tries < 100 => {
                tries += 1;
                sleep(Duration::from_millis(10)).await;
            }
            Err(e) => panic!("join a room: {e}"),
        }
    };
    let (mut sink, mut stream) = socket.split();
    tokio::spawn(async move {
        while let Some(Ok(message)) = stream.next().await {
            if let Message::Binary(message) = message {
                let sent = u64::from_be_bytes(message[..8].try_into().unwrap());
                let passed = start.elapsed().saturating_sub(Duration::from_micros(sent));
                times.lock().unwrap().push(passed);
            }
        }
    });
    tokio::spawn(async move {
        go.wait_for(|go| *go).await.ok();
        sleep(delay).await;
        let mut tick = interval(every);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let mut message = vec![0; SIZE];
            let now = u64::try_from(start.elapsed().as_micros()).unwrap();
            message[..8].copy_from_slice(&now.to_be_bytes());
            if sink.send(Message::binary(message)).await.is_err() {
                return;
            }
        }
    });
}

#[tokio::main]
async fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [address, numbers @ ..] = args.as_slice() else {
        panic!("ADDRESS ROOMS GUESTS MESSAGES SECONDS");
    };
    let numbers: Vec<u32> = numbers.iter().map(|text| text.parse().unwrap()).collect();
    let [rooms, guests, messages, seconds] = numbers[..] else {
        panic!("ADDRESS ROOMS GUESTS MESSAGES SECONDS");
    };
    let addresses = address.replace("http", "ws");
    let addresses: Vec<_> = addresses.split(',').collect();
    let (ready, go) = channel(false);
    let start = Instant::now();
    // Each guest has its own, so that they don't wait for each other.
    let mut all = Vec::new();
    let every = Duration::from_secs(1) / messages;
    for room in 0..rooms {
        let address = addresses[room as usize % addresses.len()];
        let mut token = [0; 32];
        token[..4].copy_from_slice(&room.to_be_bytes());
        let name = URL_SAFE_NO_PAD.encode(&Sha256::digest(token)[..16]);
        let token = URL_SAFE_NO_PAD.encode(token);
        host(format!("{address}/r/{name}/host?v=1"), token, guests).await;
        for own in 0..guests {
            // So that they don't all send at the same moment.
            let delay = every * ((room * 7 + own * 13) % 100) / 100;
            let url = format!("{address}/r/{name}?v=1");
            let times = Times::default();
            guest(url, every, delay, start, go.clone(), Arc::clone(&times)).await;
            all.push(times);
        }
    }
    println!(
        "connected {} in {:.1?}",
        rooms * (guests + 1),
        start.elapsed()
    );
    ready.send_replace(true);
    sleep(Duration::from_secs(3)).await;
    for times in &all {
        times.lock().unwrap().clear();
    }
    sleep(Duration::from_secs(seconds.into())).await;
    let times = all
        .iter()
        .map(|times| std::mem::take(&mut *times.lock().unwrap()));
    let mut times: Vec<_> = times.flatten().collect();
    times.sort();
    let wanted = u64::from(rooms * messages * seconds) * u64::from(guests).pow(2);
    let at = |part: usize| {
        times
            .get(times.len() * part / 1000)
            .copied()
            .unwrap_or_default()
    };
    println!(
        "arrived {} of about {wanted}, half within {:.1?}, 99% within {:.1?}, 99.9% within {:.1?}",
        times.len(),
        at(500),
        at(990),
        at(999),
    );
}
