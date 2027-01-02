//! Invitations to rooms between friends, through the accounts of a server. The link is encrypted for
//! each computer of a friend, so the server can't read it. But the server says which computers those
//! are, so the user has to agree to each new one. People can compare its code to be sure.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use kod_core::session::write_private;
use kod_room::{Invite, Keys, open_letter, seal_letter};
use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::accounts::{Accounts, Failed, User};
use crate::app::{App, Message, Prompt};

const FILE: &str = "computers.json";
const LOOK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 30_000 });
const MAX_PROJECT: usize = 80;

/// What is kept on the disk, by the addresses of the accounts.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Computers {
    /// Those of this computer.
    own: BTreeMap<String, Keys>,
    /// Those of others that the user has agreed to, by the ids of the accounts.
    known: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
}

/// What only the other computer can read.
#[derive(Deserialize, Serialize)]
struct Letter {
    link: String,
    project: String,
}

/// An invitation that somebody has sent.
#[derive(Clone, Debug)]
pub struct Invitation {
    address: String,
    pub from: User,
    pub invite: Invite,
    pub project: String,
    /// The computer that it comes from.
    key: String,
    /// Whether the user has agreed to that one before.
    is_known: bool,
}

impl Invitation {
    pub fn address(&self) -> &str {
        &self.address
    }

    /// What to show in the question whether to join.
    pub fn about(&self) -> String {
        let Self { from, project, .. } = self;
        let about = format!("{} invites you to {project}.", from.username);
        match self.is_known {
            true => about,
            false => format!(
                "{about} It comes from a computer that is new to you, with the code {}. Ask them \
                 for it if you want to be sure.",
                code(&self.key)
            ),
        }
    }
}

/// A friend to invite, whose computers the user has to agree to first.
pub struct Inviting {
    pub friend: User,
    known: Vec<String>,
    new: Vec<String>,
}

impl Inviting {
    pub fn has_known(&self) -> bool {
        !self.known.is_empty()
    }

    pub fn about(&self) -> String {
        let name = &self.friend.username;
        let codes: Vec<_> = self.new.iter().map(|key| code(key)).collect();
        let codes = codes.join("\n");
        format!(
            "The server says that {name} uses kod on computers that are new to you:\n\n{codes}\n\n\
             The invitation is encrypted for them. To be sure that they belong to {name}, ask for \
             the code, such as on the phone. kod shows it in the room panel, below the account."
        )
    }
}

/// The friends of an account, and who wants to be one.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Friends {
    pub friends: Vec<User>,
    /// Who waits for an answer of the user.
    pub asked: Vec<User>,
    /// Whom the user has asked.
    pub waiting: Vec<User>,
}

/// What the accounts at one address say.
struct Found {
    invitations: Vec<Invitation>,
    friends: Friends,
    code: String,
}

/// What belongs to a key in a form that people can compare. The web page shows the same.
fn code(key: &str) -> String {
    const LETTERS: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let key = URL_SAFE_NO_PAD.decode(key).unwrap_or_default();
    let hash = <Sha256 as Digest>::digest(key);
    let bits = hash[..10]
        .iter()
        .fold(0_u128, |all, byte| all << 8 | u128::from(*byte));
    let letters = (0..16).rev().map(|at| bits >> (at * 5) & 31);
    let mut out = String::new();
    for (at, letter) in letters.enumerate() {
        if at > 0 && at % 4 == 0 {
            out.push(' ');
        }
        out.push(char::from(LETTERS[letter as usize]));
    }
    out
}

fn is_key(text: &str) -> Option<[u8; 32]> {
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

/// Binds a letter to where it is for, so that it means nothing elsewhere.
fn purpose(address: &str, room: &str) -> Vec<u8> {
    format!("kod invitation\n{address}\n{room}").into_bytes()
}

impl Accounts {
    fn computers(&self) -> Computers {
        let bytes = fs::read(self.dir.join(FILE)).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    fn change_computers<T>(&self, change: impl FnOnce(&mut Computers) -> T) -> Result<T, String> {
        let _lock = self.lock()?;
        let mut computers = self.computers();
        let changed = change(&mut computers);
        let bytes = serde_json::to_vec_pretty(&computers).map_err(|e| e.to_string())?;
        let written = write_private(&self.dir, FILE, &bytes, true);
        written.map_err(|e| format!("Could not keep the keys: {e}"))?;
        Ok(changed)
    }

    /// The keys of this computer, which are others for each server.
    fn own_keys(&self, address: &str) -> Result<Keys, String> {
        if let Some(keys) = self.computers().own.remove(address) {
            return Ok(keys);
        }
        let new = Keys::new()?;
        // Another window may have been faster.
        self.change_computers(|all| all.own.entry(address.into()).or_insert(new).clone())
    }

    /// Nobody can invite this computer any more.
    pub fn forget_computer(&self, address: &str) {
        if let Some(keys) = self.computers().own.get(address) {
            let key = URL_SAFE_NO_PAD.encode(keys.public);
            self.ask(address, "DELETE", &format!("/devices/{key}"), None)
                .ok();
            self.change_computers(|all| drop(all.own.remove(address)))
                .ok();
        }
    }

    fn known_computers(&self, address: &str, user: &str) -> BTreeSet<String> {
        let known = self.computers().known.remove(address);
        known
            .and_then(|mut known| known.remove(user))
            .unwrap_or_default()
    }

    fn agree_to(&self, address: &str, user: &str, keys: &[String]) -> Result<(), String> {
        self.change_computers(|all| {
            let known = all.known.entry(address.into()).or_default();
            let known = known.entry(user.into()).or_default();
            known.extend(keys.iter().cloned());
        })
    }

    fn look(&self, address: &str) -> Result<Found, String> {
        let keys = self.own_keys(address)?;
        let own = URL_SAFE_NO_PAD.encode(keys.public);
        let ask = |path: &str| self.ask(address, "GET", path, None).map_err(Failed::text);
        let friends = ask("/friends")?;
        let sent = ask(&format!("/invitations?key={own}"))?;
        let sent = sent.as_array().into_iter().flatten();
        Ok(Found {
            invitations: sent
                .filter_map(|one| self.read(address, &keys, one))
                .collect(),
            friends: serde_json::from_value(friends).unwrap_or_default(),
            code: code(&own),
        })
    }

    /// `None` if it was changed, or is about something else.
    fn read(&self, address: &str, keys: &Keys, sent: &Value) -> Option<Invitation> {
        let from: User = serde_json::from_value(sent["from"].clone()).ok()?;
        let room = sent["room"].as_str()?;
        let sealed = URL_SAFE_NO_PAD.decode(sent["box"].as_str()?).ok()?;
        let (key, text) = open_letter(keys, &purpose(address, room), &sealed)?;
        let letter: Letter = serde_json::from_slice(&text).ok()?;
        let invite = Invite::parse(&letter.link).ok()?;
        let key = URL_SAFE_NO_PAD.encode(key);
        let project = letter.project.chars().filter(|char| !char.is_control());
        let is_known = self.known_computers(address, &from.id).contains(&key);
        (invite.room == room).then(|| Invitation {
            address: address.into(),
            from,
            invite,
            project: project.take(MAX_PROJECT).collect(),
            key,
            is_known,
        })
    }

    /// The computers of a friend that the user has agreed to, and the others.
    fn computers_of(
        &self,
        address: &str,
        friend: &str,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        let path = format!("/friends/{friend}/keys");
        let keys = self.ask(address, "GET", &path, None);
        let keys: Vec<String> =
            serde_json::from_value(keys.map_err(Failed::text)?).unwrap_or_default();
        let keys = keys.into_iter().filter(|key| is_key(key).is_some());
        let known = self.known_computers(address, friend);
        Ok(keys.partition(|key| known.contains(key)))
    }

    /// Sends an invitation that only these computers can read.
    fn send(
        &self,
        address: &str,
        friend: &str,
        invite: &Invite,
        project: &str,
        to: &[String],
    ) -> Result<(), String> {
        let keys = self.own_keys(address)?;
        let letter = Letter {
            link: invite.to_string(),
            project: project.chars().take(MAX_PROJECT).collect(),
        };
        let text = serde_json::to_vec(&letter).map_err(|e| e.to_string())?;
        let about = purpose(address, &invite.room);
        let mut boxes = BTreeMap::new();
        for key in to {
            let public = is_key(key).ok_or("a key is damaged")?;
            let sealed = seal_letter(&keys, &public, &about, &text)?;
            boxes.insert(key, URL_SAFE_NO_PAD.encode(sealed));
        }
        let path = format!("/rooms/{}/invitations/{friend}", invite.room);
        let body = json!({ "boxes": boxes });
        self.ask(address, "PUT", &path, Some(&body))
            .map(drop)
            .map_err(Failed::text)
    }

    fn refuse(&self, address: &str, room: &str) -> Result<(), String> {
        match self.ask(address, "DELETE", &format!("/invitations/{room}"), None) {
            // It is gone already.
            Ok(_) | Err(Failed::Status(404, _)) => Ok(()),
            Err(e) => Err(e.text()),
        }
    }
}

impl App {
    /// Looks for invitations again and again, as long as the user is online and signed in somewhere.
    pub fn watch_invitations(&mut self) {
        if !std::mem::replace(&mut self.online.watching, true) {
            self.look_for_invitations();
        }
    }

    fn look_for_invitations(&mut self) {
        let accounts = self
            .accounts()
            .filter(|_| self.config.settings.online && !self.online.signed_in.is_empty());
        let Some(accounts) = accounts else {
            self.online.watching = false;
            self.online.invitations.clear();
            return;
        };
        let addresses = self.online.signed_in.iter();
        let addresses: Vec<_> = addresses.map(|(address, _)| address.clone()).collect();
        let work = move || {
            let found = addresses.into_iter().map(|address| {
                let found = accounts.look(&address);
                (address, found)
            });
            found.collect::<Vec<_>>()
        };
        self.work(work, |app, found, _| {
            for (address, found) in found {
                // The server may be down for a moment, or have no invitations.
                if let Ok(found) = found {
                    app.found(address, found);
                }
            }
            app.spawn_after(LOOK_EVERY, || {
                Message::Then(Box::new(|app, _| app.look_for_invitations()))
            });
        });
    }

    fn found(&mut self, address: String, found: Found) {
        // They may have signed out in the meantime.
        if !self.online.signed_in.iter().any(|(own, _)| *own == address) {
            return;
        }
        let old = &self.online.invitations;
        let is_new = |one: &&Invitation| !old.iter().any(|old| old.invite.room == one.invite.room);
        if let Some(one) = found.invitations.iter().find(is_new) {
            self.notice = Some(format!(
                "{} invites you to {}",
                one.from.username, one.project
            ));
        }
        let old = self.online.friends.get(&address);
        let is_new = |one: &&User| !old.is_some_and(|old| old.asked.contains(one));
        if let Some(one) = found.friends.asked.iter().find(is_new) {
            self.notice = Some(format!("{} wants to be your friend", one.username));
        }
        self.online.invitations.retain(|one| one.address != address);
        self.online.invitations.extend(found.invitations);
        self.online.codes.insert(address.clone(), found.code);
        self.online.friends.insert(address, found.friends);
    }

    /// How many want to be a friend of the user.
    pub fn friend_requests(&self) -> usize {
        let friends = self.online.friends.values();
        friends.map(|own| own.asked.len()).sum()
    }

    /// Changes who is a friend, and shows that at once.
    fn change_friends(&mut self, address: String, method: &'static str, path: String, body: Value) {
        let Some(accounts) = self.accounts() else {
            return;
        };
        let at = address.clone();
        let work = move || {
            let body = (!body.is_null()).then_some(&body);
            let changed = accounts.ask(&at, method, &path, body);
            changed.map_err(Failed::text)?;
            accounts.look(&at)
        };
        self.work(work, move |app, found, _| match found {
            Ok(found) => app.found(address, found),
            Err(e) => app.notice = Some(e),
        });
    }

    /// Where a new friend is asked: at the first accounts that have friends.
    fn friends_address(&self) -> Option<&String> {
        let mut signed_in = self.online.signed_in.iter().map(|(address, _)| address);
        signed_in.find(|address| self.online.friends.contains_key(*address))
    }

    /// Asks the user whose name was typed.
    fn ask_typed_friend(&mut self) {
        let name = self.online.typed.text.trim().to_owned();
        let address = self.friends_address().cloned();
        if let Some(address) = address.filter(|_| !name.is_empty()) {
            self.online.typed = TextEdit::new("");
            let body = json!({ "username": name });
            self.change_friends(address, "POST", "/friends".into(), body);
        }
    }

    /// The accounts of the server of the own room.
    fn room_address(&self) -> Option<String> {
        let room = self.online.room.as_ref().filter(|room| room.owns)?;
        room.accounts_address()
    }

    pub fn invite_friend(&mut self, friend: User) {
        let Some((accounts, address)) = self.accounts().zip(self.room_address()) else {
            return;
        };
        let id = friend.id.clone();
        let work = move || accounts.computers_of(&address, &id);
        self.work(work, |app, found, _| match found {
            Ok((known, new)) if known.is_empty() && new.is_empty() => {
                app.notice = Some(format!(
                    "{} has not used a kod that takes invitations yet. Send them the link",
                    friend.username
                ));
            }
            Ok((known, new)) if new.is_empty() => app.send_invitation(friend, known, Vec::new()),
            Ok((known, new)) => {
                app.online.inviting = Some(Inviting { friend, known, new });
                app.prompt = Some(Prompt::InviteFriend);
            }
            Err(e) => app.notice = Some(e),
        });
    }

    /// The answer to [`Prompt::InviteFriend`]. Without `all`, only computers get it that the user has
    /// agreed to before.
    pub fn invite_asked(&mut self, all: bool) {
        if let Some(Inviting { friend, known, new }) = self.online.inviting.take() {
            self.send_invitation(friend, known, if all { new } else { Vec::new() });
        }
    }

    fn send_invitation(&mut self, friend: User, mut to: Vec<String>, new: Vec<String>) {
        let Some((accounts, address)) = self.accounts().zip(self.room_address()) else {
            return;
        };
        let project = self.local_root().map(|root| crate::view::folder_name(root));
        let project = project.unwrap_or_default();
        let Some(room) = &mut self.online.room else {
            return;
        };
        let invite = room.invite().clone();
        room.invited.insert(friend.id.clone(), friend.clone());
        let id = friend.id.clone();
        let work = move || {
            if !new.is_empty() {
                accounts.agree_to(&address, &id, &new)?;
                to.extend(new);
            }
            accounts.send(&address, &id, &invite, &project, &to)
        };
        self.work(work, move |app, sent: Result<(), String>, _| {
            app.notice = Some(match sent {
                Ok(()) => format!("{} has an invitation now", friend.username),
                Err(e) => {
                    if let Some(room) = &mut app.online.room {
                        room.invited.remove(&friend.id);
                    }
                    format!("Could not invite {}: {e}", friend.username)
                }
            });
        });
    }

    /// The link is another one, so the invitations with the old one lead nowhere.
    pub fn invite_again(&mut self) {
        let invited = self.online.room.as_ref().map(|room| room.invited.clone());
        for friend in invited.unwrap_or_default().into_values() {
            let Some((accounts, address)) = self.accounts().zip(self.room_address()) else {
                return;
            };
            let id = friend.id.clone();
            let work = move || accounts.computers_of(&address, &id);
            self.work(work, |app, found, _| {
                // They may have been removed from the room in the meantime.
                let room = app.online.room.as_ref();
                let stays = room.is_some_and(|room| room.invited.contains_key(&friend.id));
                if let Ok((known, _)) = found
                    && !known.is_empty()
                    && stays
                {
                    app.send_invitation(friend, known, Vec::new());
                }
            });
        }
    }

    fn take_invitation(&mut self, room: &str) {
        let mut all = self.online.invitations.iter();
        let Some(invitation) = all.find(|one| one.invite.room == room).cloned() else {
            return;
        };
        self.ask_join(&invitation.invite.to_string());
        if self.prompt == Some(Prompt::JoinRoom) {
            self.online.invited_by = Some(invitation);
        }
    }

    /// The user goes into the room of an invitation, and so agrees to where it comes from.
    pub fn took_invitation(&mut self) {
        if let Some(one) = self.online.invited_by.take().filter(|one| !one.is_known)
            && let Some(accounts) = self.accounts()
        {
            let agree = move || accounts.agree_to(&one.address, &one.from.id, &[one.key]);
            self.work(agree, |app, agreed, _| {
                if let Err(e) = agreed {
                    app.notice = Some(e);
                }
            });
        }
    }

    fn refuse_invitation(&mut self, room: &str) {
        let mut all = self.online.invitations.iter();
        let Some(at) = all.position(|one| one.invite.room == room) else {
            return;
        };
        let one = self.online.invitations.remove(at);
        if let Some(accounts) = self.accounts() {
            let refuse = move || accounts.refuse(&one.address, &one.invite.room);
            self.work(refuse, |app, refused, _| {
                if let Err(e) = refused {
                    app.notice = Some(e);
                }
            });
        }
    }
}

/// The invitations that the user has got.
pub fn received(app: &App, k: &Kit) -> Option<El> {
    let rows = app.online.invitations.iter().map(|one| {
        let (join, refuse) = (one.invite.room.clone(), one.invite.room.clone());
        let small = |label: &str| {
            text(label.to_owned())
                .font(k.ty.small)
                .truncate()
                .min_w(0.0)
        };
        let words = col()
            .grow(1.0)
            .min_w(0.0)
            .child(small(&one.project).color(k.c.text_base))
            .child(small(&one.from.username).color(k.c.text_faint));
        row()
            .key(format!("invitation-{}", one.invite.room))
            .w_full()
            .gap(4.0)
            .center_y()
            .child(words)
            .child(
                Button::new("Join")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .on_press(move |app: &mut App, _: &mut Tx| app.take_invitation(&join))
                    .build(k)
                    .key(format!("take-{}", one.invite.room)),
            )
            .child(
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Refuse the invitation")
                    .on_press(move |app: &mut App| app.refuse_invitation(&refuse))
                    .build(k)
                    .key(format!("refuse-{}", one.invite.room)),
            )
    });
    let rows: Vec<_> = rows.collect();
    (!rows.is_empty()).then(|| {
        let title = text("Invitations").font(k.ty.small).color(k.c.text_faint);
        col()
            .key("invitations")
            .w_full()
            .pb(8.0)
            .gap(8.0)
            .child(title)
            .children(rows)
    })
}

/// Who wants to be a friend, and whom the user has asked, at one address.
fn requests(address: &str, friends: &Friends, k: &Kit) -> Vec<El> {
    let small = |label: &str| {
        text(label.to_owned())
            .font(k.ty.small)
            .truncate()
            .min_w(0.0)
    };
    let button = |label: &str, variant, method, friend: &User| {
        let (address, path) = (address.to_owned(), format!("/friends/{}", friend.id));
        Button::new(label)
            .variant(variant)
            .control_size(ControlSize::Small)
            .on_press(move |app: &mut App, _: &mut Tx| {
                app.change_friends(address.clone(), method, path.clone(), Value::Null);
            })
            .build(k)
            .key(format!("{method}-{}", friend.id))
    };
    let line = |friend: &User, about: &str| {
        let words = col()
            .grow(1.0)
            .min_w(0.0)
            .child(small(&friend.username).color(k.c.text_base))
            .child(small(about).color(k.c.text_faint));
        row()
            .key(format!("request-{}", friend.id))
            .w_full()
            .gap(4.0)
            .center_y()
            .child(words)
    };
    let asked = friends.asked.iter().map(|friend| {
        line(friend, "Wants to be your friend")
            .child(button("Accept", ButtonVariant::Contrast, "PUT", friend))
            .child(button(
                "Refuse",
                ButtonVariant::GhostMuted,
                "DELETE",
                friend,
            ))
    });
    let waiting = friends.waiting.iter().map(|friend| {
        line(friend, "Has not answered yet").child(button(
            "Take Back",
            ButtonVariant::GhostMuted,
            "DELETE",
            friend,
        ))
    });
    asked.chain(waiting).collect()
}

/// The friends of an account, for a window that is in no room.
pub fn account_friends(app: &App, address: &str, k: &Kit) -> Option<El> {
    let friends = app.online.friends.get(address)?;
    let small = |label: String| text(label).font(k.ty.small).color(k.c.text_faint).wrap();
    let names: Vec<_> = friends.friends.iter().map(|own| &*own.username).collect();
    let names = match names.is_empty() {
        true => "You have no friends here yet".to_owned(),
        false => format!("Friends: {}", names.join(", ")),
    };
    let adds = app.friends_address().is_some_and(|own| own == address);
    Some(
        col()
            .key("account-friends")
            .w_full()
            .gap(6.0)
            .child(small(names))
            .children(requests(address, friends, k))
            .children(adds.then(|| {
                crate::online::typed(app, "Username of a friend", App::ask_typed_friend, k)
            })),
    )
}

/// The friends who are not in the own room yet.
pub fn friends(app: &App, k: &Kit) -> Option<El> {
    let room = app.online.room.as_ref()?;
    let friends = app.online.friends.get(&app.room_address()?)?;
    let rows = friends
        .friends
        .iter()
        .filter(|friend| !room.has_account(&friend.id));
    let rows = rows.map(|friend| {
        let own = friend.clone();
        let label = match room.invited.contains_key(&friend.id) {
            true => "Invite Again",
            false => "Invite",
        };
        row()
            .key(format!("friend-{}", friend.id))
            .w_full()
            .pl(12.0)
            .pr(6.0)
            .py(2.0)
            .gap(8.0)
            .center_y()
            .child(
                text(friend.username.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new(label)
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(move |app: &mut App, _: &mut Tx| app.invite_friend(own.clone()))
                    .build(k)
                    .key(format!("invite-{}", friend.id)),
            )
    });
    let rows: Vec<_> = rows.collect();
    (!rows.is_empty()).then(|| {
        let title = text("Friends").font(k.ty.small).color(k.c.text_faint);
        col()
            .key("friends")
            .w_full()
            .pt(8.0)
            .child(row().pl(12.0).child(title))
            .children(rows)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_as_on_the_web_page() {
        let zeros = URL_SAFE_NO_PAD.encode([0; 32]);
        assert_eq!(code(&zeros), "mzuh vlpy mk6x o3ep");
    }

    #[test]
    fn an_invitation_is_only_good_where_it_is_for() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = Accounts::new(dir.path());
        let keys = accounts.own_keys("https://x").unwrap();
        assert_eq!(
            accounts.own_keys("https://x").unwrap().public,
            keys.public,
            "they stay"
        );
        assert_ne!(accounts.own_keys("https://y").unwrap().public, keys.public);
        let ada = Keys::new().unwrap();
        let invite = Invite {
            server: "https://x".into(),
            room: "room".into(),
            secret: [1; 32],
            owner: [2; 32],
        };
        let sent = |room: &str, project: &str| {
            let (link, project) = (invite.to_string(), project.into());
            let text = serde_json::to_vec(&Letter { link, project }).unwrap();
            let about = purpose("https://x", room);
            let sealed = seal_letter(&ada, &keys.public, &about, &text).unwrap();
            let from = json!({ "id": "1", "username": "ada" });
            json!({ "from": from, "room": room, "box": URL_SAFE_NO_PAD.encode(sealed) })
        };
        let read = |address: &str, sent: &Value| accounts.read(address, &keys, sent);
        let good = sent("room", "sh\nop");
        let got = read("https://x", &good).unwrap();
        assert!(got.invite == invite && got.project == "shop" && !got.is_known);
        assert!(got.about().contains(&code(&got.key)));
        assert!(read("https://y", &good).is_none());
        // The server can't put it into another room, and the link has to be about the same one.
        let mut moved = good.clone();
        moved["room"] = "other".into();
        assert!(read("https://x", &moved).is_none());
        assert!(read("https://x", &sent("other", "shop")).is_none());

        accounts.agree_to("https://x", "1", &[got.key]).unwrap();
        assert!(read("https://x", &good).unwrap().is_known);
    }
}
