//! Runs a room, or takes part in one, on a thread of its own.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use kod_lang::Registry;
use serde::{Deserialize, Serialize};
use tokio::runtime::Builder;
use tokio::sync::Notify;
use tokio::sync::mpsc::{Receiver, UnboundedReceiver, UnboundedSender, channel, unbounded_channel};
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::asks::{Asks, Done};
use crate::crypt::{self, Channel, Handshake, Keys};
use crate::files::{self, Files, Left, Verdict};
use crate::invite::{self, Invite};
use crate::message::{self, Account, OWNER, Person, Rights, ToGuest, ToHost};
use crate::net::{self, Access, Net};
use crate::servers::{Question, Servers};
use crate::tools::{self, Tools};

/// What the server says about a message for the owner, see `kod-server`.
const JOINED: u8 = 0;
const MESSAGE: u8 = 1;
const LEFT: u8 = 2;
const HEAD: usize = 5;
/// How many messages can wait until they are looked at.
const WAITING: usize = 256;
const TICK: Duration = Duration::from_millis(250);
/// How long the last messages may take.
const GOODBYE: Duration = Duration::from_secs(2);
/// So often the owner may refuse before a guest gives up. A connection can also just break.
const MAX_REFUSED: usize = 3;

pub enum Event {
    Online,
    /// Not connected, and why. It tries again by itself.
    Offline(String),
    Message(ToGuest),
    /// Somebody has come or gone. Only for [`host_alone`].
    People(Vec<Person>),
    /// The link is another one now.
    Invite(Invite),
    /// It is over.
    Closed(Closed),
}

pub struct Closed {
    /// Empty if the user wanted it.
    pub reason: String,
    /// The files that were open. Only the owner gets them.
    pub left: Vec<Left>,
}

enum Order {
    Send(ToHost),
    Remove(u32),
    Close,
}

/// A place in a room. Dropping it leaves the room.
pub struct Connection {
    orders: UnboundedSender<Order>,
    again: Arc<Notify>,
    thread: Option<JoinHandle<()>>,
}

impl Connection {
    pub fn send(&self, message: ToHost) {
        self.orders.send(Order::Send(message)).ok();
    }

    /// Only does something for the owner. [`Event::Invite`] comes if the person was still there.
    pub fn remove(&self, who: u32) {
        self.orders.send(Order::Remove(who)).ok();
    }

    /// Connects to the server at once. If there is a connection, it is a new one after that, for which
    /// the server looks again at who may come in.
    pub fn connect_again(&self) {
        self.again.notify_one();
    }

    /// Ends the room or leaves it. [`Event::Closed`] comes when that is done.
    pub fn close(&self) {
        self.orders.send(Order::Close).ok();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
        if let Some(thread) = self.thread.take() {
            // So that the last changes still get out.
            thread.join().ok();
        }
    }
}

fn start<F: Future<Output = Closed>>(
    on_event: impl Fn(Event) + Clone + Send + 'static,
    run: impl FnOnce(UnboundedReceiver<Order>, Arc<Notify>) -> F + Send + 'static,
) -> Result<Connection, String> {
    let again = Arc::new(Notify::new());
    let own = Arc::clone(&again);
    let (orders, taken) = unbounded_channel();
    let runtime = Builder::new_current_thread().enable_all().build();
    let runtime = runtime.map_err(|e| e.to_string())?;
    let work = move || {
        let closed = runtime.block_on(run(taken, own));
        // A search may still run.
        runtime.shutdown_background();
        on_event(Event::Closed(closed));
    };
    let thread = thread::Builder::new().name("kod-room".into()).spawn(work);
    Ok(Connection {
        orders,
        again,
        thread: Some(thread.map_err(|e| e.to_string())?),
    })
}

enum Guest {
    /// Its first message has not come.
    New,
    In(Box<Channel>),
}

/// What makes a room the same one when it is opened again. Whoever has it owns the room.
#[derive(Clone, Deserialize, Serialize)]
pub struct Identity {
    token: [u8; 32],
    secret: [u8; 32],
    keys: Keys,
}

impl Identity {
    pub fn new() -> Result<Self, String> {
        let (mut token, mut secret) = ([0; 32], [0; 32]);
        getrandom::fill(&mut token).map_err(|e| e.to_string())?;
        getrandom::fill(&mut secret).map_err(|e| e.to_string())?;
        let keys = Keys::new()?;
        Ok(Self {
            token,
            secret,
            keys,
        })
    }

    /// Takes the link that [`Event::Invite`] has told.
    pub fn take(&mut self, invite: &Invite) {
        self.secret = invite.secret;
    }
}

struct Host<F> {
    files: Files,
    servers: Servers,
    asks: Asks,
    tools: Tools,
    keys: Keys,
    invite: Invite,
    guests: HashMap<u32, Guest>,
    accounts: BTreeMap<u32, Account>,
    net: Option<UnboundedSender<Vec<u8>>>,
    on_event: F,
}

/// Makes a room for a folder. Returns the first link to it, too.
pub fn host(
    root: PathBuf,
    rights: Rights,
    server: &str,
    languages: Registry,
    access: Arc<dyn Access>,
    on_event: impl Fn(Event) + Clone + Send + 'static,
) -> Result<(Connection, Invite), String> {
    let identity = (Identity::new()?, false);
    open(root, rights, server, languages, identity, access, on_event)
}

/// Runs a room without a window of the owner. It saves by itself, and guests wait for it to come back
/// when it ends.
pub fn host_alone(
    root: PathBuf,
    rights: Rights,
    server: &str,
    languages: Registry,
    identity: Identity,
    access: Arc<dyn Access>,
    on_event: impl Fn(Event) + Clone + Send + 'static,
) -> Result<(Connection, Invite), String> {
    let identity = (identity, true);
    open(root, rights, server, languages, identity, access, on_event)
}

fn open(
    root: PathBuf,
    rights: Rights,
    server: &str,
    languages: Registry,
    (identity, alone): (Identity, bool),
    access: Arc<dyn Access>,
    on_event: impl Fn(Event) + Clone + Send + 'static,
) -> Result<(Connection, Invite), String> {
    let Identity {
        token,
        secret,
        keys,
    } = identity;
    let invite = Invite {
        server: invite::server(server)?,
        room: invite::room_of(&token),
        secret,
        owner: keys.public,
    };
    let first = invite.clone();
    let tell = on_event.clone();
    let run = move |orders, again| async move {
        let (sender, net) = channel(WAITING);
        let token = URL_SAFE_NO_PAD.encode(token);
        let link = tokio::spawn(net::keep(
            invite.clone(),
            Some(token),
            access,
            again,
            sender,
        ));
        let (events, happened) = unbounded_channel();
        let (done, finished) = unbounded_channel();
        let (ran, programs) = unbounded_channel();
        let mut host = Host {
            servers: Servers::new(root.clone(), languages, events),
            asks: Asks::new(root.clone(), done),
            tools: Tools::new(root.clone(), ran),
            files: Files::new(root, rights, alone),
            keys,
            invite,
            guests: HashMap::new(),
            accounts: BTreeMap::new(),
            net: None,
            on_event: tell,
        };
        let reason = host.run(orders, net, happened, finished, programs).await;
        host.files.finish();
        host.flush();
        if !alone {
            host.end(&reason);
        }
        host.net = None;
        timeout(GOODBYE, link).await.ok();
        let left = host.files.left();
        Closed { reason, left }
    };
    Ok((start(on_event, run)?, first))
}

/// Waits until the user or the system wants this program to end.
pub fn wait_for_end() -> Result<(), String> {
    let runtime = Builder::new_current_thread().enable_all().build();
    let waited = runtime.map_err(|e| e.to_string())?.block_on(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut term = signal(SignalKind::terminate())?;
            let mut hang_up = signal(SignalKind::hangup())?;
            tokio::select! {
                pressed = tokio::signal::ctrl_c() => pressed,
                _ = term.recv() => Ok(()),
                _ = hang_up.recv() => Ok(()),
            }
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await
    });
    waited.map_err(|e| e.to_string())
}

impl<F: Fn(Event)> Host<F> {
    /// Returns why it ended.
    async fn run(
        &mut self,
        mut orders: UnboundedReceiver<Order>,
        mut net: Receiver<Net>,
        mut happened: UnboundedReceiver<(u32, kod_lsp::Event)>,
        mut finished: UnboundedReceiver<Done>,
        mut programs: UnboundedReceiver<tools::Done>,
    ) -> String {
        let (found, mut results) = unbounded_channel();
        let (listed, mut listings) = unbounded_channel();
        let mut listing = false;
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let from = tokio::select! {
                order = orders.recv() => match order {
                    Some(Order::Send(message)) => Some((OWNER, message)),
                    Some(Order::Remove(who)) => {
                        self.remove(who);
                        None
                    }
                    Some(Order::Close) | None => return String::new(),
                },
                Some(net) = net.recv() => self.on_net(net),
                _ = tick.tick() => {
                    self.files.look_after();
                    None
                }
                Some(new) = listings.recv() => {
                    listing = false;
                    self.files.listed(new);
                    None
                }
                Some((server, event)) = happened.recv() => {
                    self.servers.happened(&self.files, server, event);
                    None
                }
                Some(done) = finished.recv() => {
                    self.asks.finished(&self.files, done);
                    None
                }
                Some(done) = programs.recv() => {
                    self.tools.finished(&self.files, done);
                    None
                }
                Some((who, message)) = results.recv() => {
                    self.files.out.push((who, message));
                    None
                }
            };
            let from = from.and_then(|(who, message)| self.for_others(who, message));
            if let Some((OWNER, ToHost::Refresh)) = &from {
                self.asks.look_again(true);
            }
            let greets = matches!(&from, Some((_, ToHost::Hello { .. })));
            if let Some((who, message)) = from {
                match self.files.handle(who, message) {
                    Verdict::Fine => {}
                    Verdict::Remove(_) => self.drop_guest(who),
                    Verdict::Broken => {
                        return "A change could not be read, so the room was closed".into();
                    }
                }
            }
            if greets && !self.accounts.is_empty() {
                self.tell_accounts();
            }
            if let Some(search) = self.files.search.take() {
                let found = found.clone();
                tokio::task::spawn_blocking(move || search.run().map(|answer| found.send(answer)));
            }
            if self.files.stale && !listing {
                (listing, self.files.stale) = (true, false);
                self.asks.look_again(false);
                let (root, listed) = (self.files.root(), listed.clone());
                tokio::task::spawn_blocking(move || listed.send(files::list(&root)));
            }
            let saved = std::mem::take(&mut self.files.saved);
            self.servers.tell_saved(&self.files, &saved);
            self.servers.sync(&self.files);
            self.tools.sync(&self.files, &self.servers);
            if !saved.is_empty() {
                self.asks.look_again(false);
            }
            self.asks.sync(&self.files);
            self.flush();
        }
    }

    /// Handles what is not about the open files. Returns the message if it is not.
    fn for_others(&mut self, who: u32, message: ToHost) -> Option<(u32, ToHost)> {
        let is_here = self.files.is_here(who);
        match message {
            ToHost::Programs(on) if who == OWNER => self.servers.on = on,
            ToHost::Git(on) if who == OWNER => self.asks.allow_git(on),
            ToHost::Tell {
                id,
                question: message::Question::Format { path, text },
            } if is_here => {
                let asked = (who, id);
                self.tools
                    .format(&self.files, &self.servers, asked, &path, text);
            }
            ToHost::Tell { id, question } if is_here => {
                self.asks.ask(&self.files, who, id, question);
            }
            ToHost::Ask {
                server,
                id,
                file,
                method,
                params,
                text,
            } if is_here => {
                let question = Question {
                    server,
                    id,
                    file,
                    method,
                    params,
                    text,
                };
                self.servers.ask(&self.files, who, question);
            }
            ToHost::Cancel { server, id } => self.servers.cancel(who, server, id),
            ToHost::Change { encoding, files } if is_here => {
                let names: Vec<_> = files.iter().map(|(name, _)| name.clone()).collect();
                let changed = match self.files.can_write(who) {
                    true => self.servers.change(&mut self.files, who, encoding, files),
                    false => Err("You can only read here".into()),
                };
                match changed {
                    Ok(()) => {
                        for name in names {
                            self.files.tell_wrote(who, name);
                        }
                    }
                    Err(e) => self.files.out.push((who, ToGuest::NotChanged(e))),
                }
            }
            other => return Some((who, other)),
        }
        None
    }

    /// Returns a message of a guest.
    fn on_net(&mut self, net: Net) -> Option<(u32, ToHost)> {
        let frame = match net {
            Net::Up(sender) => {
                self.net = Some(sender);
                (self.on_event)(Event::Online);
                return None;
            }
            Net::Down(why) => {
                self.net = None;
                for who in std::mem::take(&mut self.guests).into_keys() {
                    self.leave(who);
                }
                (self.on_event)(Event::Offline(why));
                return None;
            }
            Net::Frame(frame) => frame,
        };
        let (head, frame) = frame.split_first_chunk::<HEAD>()?;
        let [kind, who @ ..] = *head;
        let who = u32::from_be_bytes(who);
        match kind {
            // The server must not be able to speak for the owner.
            JOINED if who != OWNER => {
                self.guests.insert(who, Guest::New);
                if let Ok(Account { id, name }) = serde_json::from_slice(frame) {
                    let (id, name) = (files::clean(&id), files::clean(&name));
                    self.files.set_account(who, id.clone());
                    self.accounts.insert(who, Account { id, name });
                }
            }
            LEFT => {
                self.guests.remove(&who);
                self.leave(who);
            }
            MESSAGE => match self.guests.get_mut(&who) {
                Some(Guest::New) => match crypt::accept(&self.keys, &self.invite, frame) {
                    Some((channel, answer, same)) => {
                        self.send(who, &answer);
                        self.guests.insert(who, Guest::In(Box::new(channel)));
                        if !same {
                            self.drop_guest(who);
                        }
                    }
                    None => self.drop_guest(who),
                },
                Some(Guest::In(channel)) => match channel.open(frame) {
                    Ok(message) => return Some((who, message?)),
                    Err(_) => self.drop_guest(who),
                },
                None => {}
            },
            _ => {}
        }
        None
    }

    /// Tells everybody in the room who has an account.
    fn tell_accounts(&mut self) {
        let is_here = |who: &u32| self.files.is_here(*who);
        let known = self.accounts.iter().filter(|(who, _)| is_here(who));
        let known: Vec<_> = known
            .map(|(who, account)| (*who, account.clone()))
            .collect();
        // Also without a window, as the owner may have to keep an account out.
        for who in self.files.guests().chain([OWNER]).collect::<Vec<_>>() {
            self.files.out.push((who, ToGuest::Accounts(known.clone())));
        }
    }

    fn leave(&mut self, who: u32) {
        self.accounts.remove(&who);
        self.files.leave(who);
        self.servers.forget(who);
        self.asks.forget(who);
    }

    fn send_as(&self, kind: u8, who: u32, frame: &[u8]) {
        if let Some(net) = &self.net {
            let mut out = Vec::with_capacity(HEAD + frame.len());
            out.push(kind);
            out.extend(who.to_be_bytes());
            out.extend(frame);
            net.send(out).ok();
        }
    }

    fn send(&self, who: u32, frame: &[u8]) {
        self.send_as(MESSAGE, who, frame);
    }

    fn drop_guest(&mut self, who: u32) {
        self.guests.remove(&who);
        self.leave(who);
        self.send_as(LEFT, who, &[]);
    }

    fn flush(&mut self) {
        if let Some(people) = self.files.people_changed() {
            (self.on_event)(Event::People(people));
        }
        let mut out = std::mem::take(&mut self.servers.first);
        out.append(&mut self.files.out);
        out.append(&mut self.servers.out);
        out.append(&mut self.asks.out);
        out.append(&mut self.tools.out);
        for (who, message) in out {
            if who == OWNER {
                (self.on_event)(Event::Message(message));
                continue;
            }
            let Some(Guest::In(channel)) = self.guests.get_mut(&who) else {
                continue;
            };
            match channel.seal(&message) {
                Ok(frames) => {
                    for frame in frames {
                        self.send(who, &frame);
                    }
                }
                Err(_) => self.drop_guest(who),
            }
        }
    }

    /// Removes a guest, who can't come back with the link that they have.
    fn remove(&mut self, who: u32) {
        if who == OWNER || !self.guests.contains_key(&who) {
            return;
        }
        let mut secret = [0; 32];
        if getrandom::fill(&mut secret).is_err() {
            return;
        }
        let reason = "The owner has removed you from the room".into();
        self.files.out.push((who, ToGuest::Ended(reason)));
        self.flush();
        self.drop_guest(who);
        self.invite.secret = secret;
        for &other in self.guests.keys() {
            self.files.out.push((other, ToGuest::Secret(secret)));
        }
        (self.on_event)(Event::Invite(self.invite.clone()));
    }

    fn end(&mut self, reason: &str) {
        let reason = match reason.is_empty() {
            true => "The owner has closed the room",
            false => reason,
        };
        self.files.out.clear();
        for &who in self.guests.keys() {
            self.files.out.push((who, ToGuest::Ended(reason.into())));
        }
        self.flush();
        self.net = None;
    }
}

/// Goes into a room. `hello` is sent each time that it connects.
pub fn join(
    invite: Invite,
    hello: ToHost,
    access: Arc<dyn Access>,
    on_event: impl Fn(Event) + Clone + Send + 'static,
) -> Result<Connection, String> {
    let tell = on_event.clone();
    let run = move |orders, again| async move {
        let (sender, net) = channel(WAITING);
        let link = tokio::spawn(net::keep(invite.clone(), None, access, again, sender));
        let reason = visit(invite, &hello, orders, net, tell).await;
        timeout(GOODBYE, link).await.ok();
        Closed {
            reason,
            left: Vec::new(),
        }
    };
    start(on_event, run)
}

/// Returns why it ended.
async fn visit(
    mut invite: Invite,
    hello: &ToHost,
    mut orders: UnboundedReceiver<Order>,
    mut net: Receiver<Net>,
    on_event: impl Fn(Event),
) -> String {
    let mut sender: Option<UnboundedSender<Vec<u8>>> = None;
    let mut handshake: Option<Handshake> = None;
    let mut channel: Option<Channel> = None;
    let mut refused = 0;
    let send = |channel: &mut Channel, sender: &UnboundedSender<Vec<u8>>, message: &ToHost| {
        for frame in channel.seal(message)? {
            sender.send(frame).ok();
        }
        Ok::<_, String>(())
    };
    loop {
        let came = tokio::select! {
            // What the user did last goes out before leaving, as orders come in order.
            order = orders.recv() => {
                let Some(Order::Send(message)) = order else {
                    if matches!(order, Some(Order::Remove(_))) {
                        continue;
                    }
                    return String::new();
                };
                // The window sends it again after a break, see [`Event::Online`].
                if let (Some(channel), Some(sender)) = (&mut channel, &sender)
                    && let Err(e) = send(channel, sender, &message)
                {
                    return format!("Could not send to the room: {e}");
                }
                continue;
            }
            Some(came) = net.recv() => came,
        };
        match came {
            Net::Up(up) => {
                match Handshake::start(&invite) {
                    Ok((started, first)) => {
                        up.send(first).ok();
                        handshake = Some(started);
                    }
                    Err(e) => return e,
                }
                sender = Some(up);
            }
            Net::Down(why) => {
                if handshake.take().is_some() {
                    refused += 1;
                    if refused == MAX_REFUSED {
                        return "The room does not accept this link. It may be an old one".into();
                    }
                }
                (sender, channel) = (None, None);
                on_event(Event::Offline(why));
            }
            Net::Frame(frame) => {
                if let Some(handshake) = handshake.take() {
                    let mut new = match handshake.finish(&frame) {
                        Ok(new) => new,
                        Err(e) => return e,
                    };
                    refused = 0;
                    if let Some(sender) = &sender
                        && let Err(e) = send(&mut new, sender, hello)
                    {
                        return e;
                    }
                    channel = Some(new);
                    on_event(Event::Online);
                    continue;
                }
                let Some(channel) = &mut channel else {
                    continue;
                };
                match channel.open(&frame) {
                    Ok(None) => {}
                    Ok(Some(ToGuest::Ended(why))) => return why,
                    Ok(Some(ToGuest::Secret(secret))) => {
                        invite.secret = secret;
                        on_event(Event::Invite(invite.clone()));
                    }
                    Ok(Some(message)) => on_event(Event::Message(message)),
                    Err(_) => return "A message of the room could not be read".into(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc::{self, Receiver};

    use super::*;
    use crate::message::{Access, Known};
    use crate::net::NoAccess;

    fn start_server() -> String {
        let (sender, at) = mpsc::channel();
        thread::spawn(move || {
            let runtime = Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                sender.send(listener.local_addr().unwrap()).unwrap();
                kod_server::serve(listener, kod_server::Config::default()).await;
            });
        });
        format!("http://{}", at.recv().unwrap())
    }

    fn until<T>(events: &Receiver<Event>, mut wanted: impl FnMut(Event) -> Option<T>) -> T {
        loop {
            let event = events.recv_timeout(Duration::from_secs(20));
            if let Some(found) = wanted(event.expect("the event did not come")) {
                return found;
            }
        }
    }

    fn hello(name: &str) -> ToHost {
        let name = name.into();
        ToHost::Hello { name, color: 1 }
    }

    fn people(events: &Receiver<Event>, count: usize) -> Vec<String> {
        until(events, |event| match event {
            Event::Message(ToGuest::People(people)) if people.len() == count => {
                Some(people.into_iter().map(|person| person.name).collect())
            }
            _ => None,
        })
    }

    #[test]
    fn people_meet_in_a_room() {
        let server = start_server();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        let rights = Rights {
            write: true,
            agents: crate::Access::Write,
        };
        let (sender, owner_events) = mpsc::channel();
        let tell = move |event| drop(sender.send(event));
        let (owner, invite) = host(
            dir.path().into(),
            rights,
            &server,
            Registry::builtin(),
            Arc::new(NoAccess),
            tell,
        )
        .unwrap();
        owner.send(hello("Ada"));
        until(&owner_events, |e| matches!(e, Event::Online).then_some(()));

        let enter = |invite: &Invite, name: &str| {
            let (sender, events) = mpsc::channel();
            let tell = move |event| drop(sender.send(event));
            (
                join(invite.clone(), hello(name), Arc::new(NoAccess), tell).unwrap(),
                events,
            )
        };
        let (bob, bob_events) = enter(&invite, "Bob");
        assert_eq!(people(&bob_events, 2), ["Ada", "Bob"]);
        let (_eve, eve_events) = enter(&invite, "Eve");
        people(&eve_events, 3);
        people(&owner_events, 3);

        let (path, known) = ("a.txt".to_owned(), Known::Nothing);
        bob.send(ToHost::Open { path, known });
        until(&bob_events, |event| match event {
            Event::Message(ToGuest::Opened { result, .. }) => Some(result.unwrap()),
            _ => None,
        });

        // Whoever is removed can't come back with the same link, but the others can.
        owner.remove(2);
        let over = |event| match event {
            Event::Closed(closed) => Some(closed.reason),
            _ => None,
        };
        assert!(until(&eve_events, over).contains("removed"));
        let new = until(&bob_events, |event| match event {
            Event::Invite(invite) => Some(invite),
            _ => None,
        });
        let (_again, again_events) = enter(&invite, "Eve");
        assert!(until(&again_events, over).contains("old"));
        let (_dan, dan_events) = enter(&new, "Dan");
        assert_eq!(people(&dan_events, 3), ["Ada", "Bob", "Dan"]);

        owner.close();
        assert!(until(&bob_events, over).contains("closed"));
        let left = until(&owner_events, |event| match event {
            Event::Closed(closed) => Some(closed.left),
            _ => None,
        });
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn who_was_removed_stays_out_when_the_room_comes_back() {
        let server = start_server();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut identity = Identity::new().unwrap();
        let rights = Rights {
            write: true,
            agents: Access::Write,
        };
        let start = |identity: &Identity| {
            let (sender, events) = mpsc::channel();
            let tell = move |event| drop(sender.send(event));
            let languages = Registry::builtin();
            let identity = identity.clone();
            let made = host_alone(
                root.clone(),
                rights,
                &server,
                languages,
                identity,
                Arc::new(NoAccess),
                tell,
            );
            let (room, invite) = made.unwrap();
            until(&events, |event| {
                matches!(event, Event::Online).then_some(())
            });
            (room, invite, events)
        };
        let enter = |invite: &Invite, name: &str| {
            let (sender, events) = mpsc::channel();
            let tell = move |event| drop(sender.send(event));
            let hello = ToHost::Hello {
                name: name.into(),
                color: 0,
            };
            (
                join(invite.clone(), hello, Arc::new(NoAccess), tell).unwrap(),
                events,
            )
        };
        let id_of = |events: &Receiver<Event>, wanted: &str| {
            until(events, |event| match event {
                Event::People(people) => Some(people.iter().find(|p| p.name == wanted)?.id),
                _ => None,
            })
        };
        let over = |event| match event {
            Event::Closed(closed) => Some(closed.reason),
            _ => None,
        };
        let (room, old, events) = start(&identity);
        let (_eve, eve_events) = enter(&old, "Eve");
        room.remove(id_of(&events, "Eve"));
        assert!(until(&eve_events, over).contains("removed"));
        let new = until(&events, |event| match event {
            Event::Invite(invite) => Some(invite),
            _ => None,
        });
        identity.take(&new);
        drop(room);

        let (_room, again, events) = start(&identity);
        assert_eq!(again, new);
        let (_eve, eve_events) = enter(&old, "Eve");
        assert!(until(&eve_events, over).contains("old"));
        let (_bob, _bob_events) = enter(&new, "Bob");
        id_of(&events, "Bob");
    }
}
