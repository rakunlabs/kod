//! `kod host`: a room that stays open without a window, such as on a computer that is always on.

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use kod_core::session::{create_private, write_private};
use kod_lang::Registry;
use kod_room::{
    Access, Account, Event, Identity, Rights, ToGuest, ToHost, host_alone, wait_for_end,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

mod desk;
mod page;

use desk::{Desk, LOOK_EVERY, Place};
use page::{Act, Page, Shown};

use crate::accounts::{Accounts, Joining, Way};
use crate::helpers::remember;
use crate::scm::full_path;
use crate::settings;

const HELP: &str = "\
Keeps a room for a folder open without a window

Usage: kod host [OPTIONS] [FOLDER]
       kod host --people [FOLDER]
       kod host --remove WHO [FOLDER]

It prints the link to the room, which stays the same the next time. Changes are saved by themselves.
End it with Ctrl+C. Guests wait for it to come back.

If the server needs a password or an account, run kod login first.

It also prints the address of a page for the browser, which shows who is in the room, removes people
and changes what guests may do. Only this computer can open it.

Options:
      --read-only       Guests can only read
      --agents ACCESS   What AI agents of guests may do: write, read or off
      --no-copies       Guests can't save a copy of the folder
      --server ADDRESS  The server to use, in place of the one in the settings
      --trust           Trust the folder, as in the window. Language servers only run then, as
                        they can run code from it
      --port PORT       The port of the page. Otherwise it is any that is free
      --no-page         Don't open a page
      --people          Show who is in the room that is open now, with their numbers
      --remove WHO      Remove somebody by name or number from the room that is open now. The link
                        changes, so that they can't come back. The others stay
      --new-link        Make a new room, so that nobody can come in with the old link
  -h, --help            Show this help";

#[derive(Debug, Default, PartialEq)]
struct Options {
    help: bool,
    folder: Option<String>,
    read_only: bool,
    no_copies: bool,
    agents: Option<Access>,
    server: Option<String>,
    new_link: bool,
    trust: bool,
    port: Option<u16>,
    no_page: bool,
    people: bool,
    remove: Option<String>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => options.help = true,
            "--read-only" => options.read_only = true,
            "--no-copies" => options.no_copies = true,
            "--trust" => options.trust = true,
            "--new-link" => options.new_link = true,
            "--port" => {
                let port = value()?;
                let port = port.parse().map_err(|_| format!("{port} is not a port"))?;
                options.port = Some(port);
            }
            "--no-page" => options.no_page = true,
            "--people" => options.people = true,
            "--remove" => options.remove = Some(value()?),
            "--server" => options.server = Some(value()?),
            "--agents" => {
                options.agents = Some(match value()?.as_str() {
                    "write" => Access::Write,
                    "read" => Access::Read,
                    "off" => Access::Off,
                    other => return Err(format!("--agents can't be {other}")),
                });
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown option {arg}, see kod host --help"));
            }
            _ if options.folder.is_some() => return Err("a room has only one folder".into()),
            _ => options.folder = Some(arg),
        }
    }
    Ok(options)
}

/// The name of the files for the room of a folder.
fn name_of(root: &Path) -> String {
    let hash = Sha256::digest(root.as_os_str().as_encoded_bytes());
    let bytes = hash[..16].iter();
    bytes.map(|byte| format!("{byte:02x}")).collect()
}

/// Reads who owns the room of a folder, or makes a new one. The room is only open once at a time, as
/// long as the file is kept.
fn identity(dir: &Path, name: &str, new: bool) -> Result<(Identity, File), String> {
    let failed = |e: io::Error| format!("Could not keep the room in {}: {e}", dir.display());
    create_private(dir).map_err(failed)?;
    let lock = File::create(dir.join(format!("{name}.lock"))).map_err(failed)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err("The room of this folder is open already".into());
        }
        Err(TryLockError::Error(e)) => return Err(failed(e)),
    }
    let name = format!("{name}.json");
    match fs::read(dir.join(&name)) {
        Ok(bytes) if !new => {
            let known = serde_json::from_slice(&bytes);
            let known =
                known.map_err(|e| format!("Could not read the room: {e}. Try --new-link"))?;
            return Ok((known, lock));
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(failed(e)),
        _ => {}
    }
    let made = Identity::new()?;
    let bytes = serde_json::to_vec(&made).map_err(|e| e.to_string())?;
    write_private(dir, &name, &bytes, true).map_err(failed)?;
    Ok((made, lock))
}

/// Whether the user has trusted the folder in a window.
fn is_trusted(config: &Path, root: &Path) -> bool {
    let state = fs::read(config.join("state.json")).unwrap_or_default();
    let state: Value = serde_json::from_slice(&state).unwrap_or_default();
    let folders = state["trusted"].as_array().into_iter().flatten();
    let mut folders = folders.filter_map(Value::as_str);
    folders.any(|folder| root.starts_with(folder))
}

pub fn run(args: impl Iterator<Item = String>, config: Option<PathBuf>) -> Result<(), String> {
    let options = parse(args)?;
    if options.help {
        println!("{HELP}");
        return Ok(());
    }
    let folder = options.folder.as_deref().unwrap_or(".");
    let root = crate::absolute(Path::new(folder));
    if !root.is_dir() {
        return Err(format!("{folder} is not a folder"));
    }
    let config = config.ok_or("there is no folder for settings")?;
    let (rooms, name) = (config.join("rooms"), name_of(&root));
    let place = Place::new(&rooms, name.clone());
    if let Some(who) = &options.remove {
        let (name, link) = place.ask_remove(who)?;
        println!("{name} was removed. The link is another one now:\n\n{link}\n");
        println!("Whoever is in the room stays. Others need the new link.");
        return Ok(());
    }
    if options.people {
        let people = place.people()?;
        if people.is_empty() {
            println!("Nobody is here");
        }
        for person in people {
            println!("{}  {}", person.id, person.name);
        }
        return Ok(());
    }
    let settings = settings::read(&config)?;
    let listener = (!options.no_page).then(|| page::listen(options.port.unwrap_or(0)));
    let listener = listener.transpose();
    let listener =
        listener.map_err(|e| format!("Could not open the page: {e}. --no-page goes without it"))?;
    let rights = Rights {
        write: !options.read_only,
        agents: options.agents.unwrap_or(settings.room_agents),
    };
    let server = options.server.unwrap_or(settings.online_server);
    let (identity, _lock) = identity(&rooms, &name, options.new_link)?;

    let mut languages = Registry::builtin();
    for e in languages.load_dir(&config.join("languages")) {
        eprintln!("kod: could not load a language pack: {e}");
    }
    let (sender, events) = channel();
    let tell = move |event| drop(sender.send(event));
    let mut desk = Desk::new(place, identity.clone());
    let way = Way::new(Some(Accounts::new(&config)), &server);
    let access = way.clone();
    let (room, invite) = host_alone(
        root.clone(),
        rights,
        &server,
        languages,
        identity,
        access,
        tell,
    )?;
    let known = Arc::new(Mutex::new(Vec::<(u32, Account)>::new()));
    let trusted = options.trust || is_trusted(&config, &root);
    let copies = settings.room_copies && !options.no_copies;
    room.send(ToHost::Copies(copies));
    let writers = way.writers(&root);
    room.send(ToHost::Writers(writers.clone()));
    room.send(ToHost::Git(trusted));
    room.send(ToHost::Programs(trusted && settings.room_servers));
    println!("The room of {} is at:\n\n{invite}\n", root.display());
    println!("Others need it to come in. Ctrl+C ends the room.");
    if !trusted {
        println!(
            "Language servers, linters and git are off, as the folder is not trusted. --trust turns them on."
        );
    }
    let state = config.join("state.json");
    let room = Arc::new(room);
    {
        // The owner can change who may enter on the web page. The server only learns some of it with
        // a new ticket.
        let (room, way) = (Arc::clone(&room), way.clone());
        thread::spawn(move || {
            let mut last = None;
            loop {
                thread::sleep(crate::online::LOOK_EVERY);
                if way.address().is_some()
                    && let Ok(info) = way.info()
                {
                    let is_open = info.access == Joining::Anyone;
                    if last.replace(is_open).is_some_and(|old| old != is_open) {
                        room.connect_again();
                    }
                }
            }
        });
    }
    let writing = {
        let (room, known) = (Arc::clone(&room), Arc::clone(&known));
        let (way, root) = (way.clone(), root.clone());
        move |who: u32, on: Option<bool>| {
            let known = known.lock().unwrap_or_else(PoisonError::into_inner);
            let account = known.iter().find(|(own, _)| *own == who);
            let (_, account) = account?;
            match way.set_writer(&root, &account.id, on) {
                Ok(writers) => {
                    room.send(ToHost::Writers(writers.clone()));
                    Some(writers)
                }
                Err(e) => {
                    eprintln!("kod: {e}");
                    None
                }
            }
        }
    };
    let remove = {
        let (room, known) = (Arc::clone(&room), Arc::clone(&known));
        Arc::new(move |who: u32| {
            room.remove(who);
            let known = known.lock().unwrap_or_else(PoisonError::into_inner);
            let account = known.iter().find(|(own, _)| *own == who);
            if let Some((_, account)) = account {
                let (id, way) = (account.id.clone(), way.clone());
                thread::spawn(move || {
                    if let Err(e) = way.block(&id, true) {
                        eprintln!("kod: could not keep the account out: {e}");
                    }
                });
            }
        })
    };
    let mut page = None;
    if let Some(listener) = listener {
        let name = root.file_name().unwrap_or(root.as_os_str());
        let shown = Shown {
            project: name.to_string_lossy().into_owned(),
            link: invite.to_string(),
            online: false,
            why: String::new(),
            people: Vec::new(),
            rights,
            copies,
            accounts: Vec::new(),
            writers,
        };
        let (own, remove) = (Arc::clone(&room), Arc::clone(&remove));
        let act = move |act| {
            match act {
                Act::Remove(who) => remove(who),
                Act::Writes(who, on) => return writing(who, on),
                Act::Rights(rights) => own.send(ToHost::Rights(rights)),
                Act::Copies(on) => own.send(ToHost::Copies(on)),
            }
            None
        };
        let (own, address) = Page::start(listener, shown, act)?;
        println!("Manage it in a browser on this computer:\n\n{address}\n");
        page = Some(own);
    }
    let show = move |change: &dyn Fn(&mut Shown)| {
        if let Some(page) = &page {
            page.change(change);
        }
    };
    let watch = thread::spawn(move || {
        let mut here = BTreeSet::new();
        let mut last = String::new();
        loop {
            if let Some(who) = desk.look() {
                remove(who);
            }
            let event = match events.recv_timeout(LOOK_EVERY) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    unreachable!("the room says when it is closed")
                }
            };
            let line = match event {
                Event::Online => {
                    show(&|shown| (shown.online, shown.why) = (true, String::new()));
                    "Connected to the server".into()
                }
                Event::Offline(why) => {
                    show(&|shown| (shown.online, shown.why) = (false, why.clone()));
                    why
                }
                Event::People(people) => {
                    desk.people_changed(&people);
                    show(&|shown| shown.people.clone_from(&people));
                    let now: BTreeSet<_> = people.into_iter().map(|p| (p.id, p.name)).collect();
                    for (_, name) in now.difference(&here) {
                        println!("{name} is here");
                    }
                    for (_, name) in here.difference(&now) {
                        println!("{name} has left");
                    }
                    here = now;
                    continue;
                }
                Event::Closed(closed) => return closed,
                Event::Message(ToGuest::Wrote { path, by }) if trusted => {
                    let path = full_path(&root, &path);
                    if let Err(e) = remember(&state, &path, by) {
                        eprintln!("kod: could not remember who has changed a file: {e}");
                    }
                    continue;
                }
                Event::Invite(invite) => {
                    desk.link_changed(&invite);
                    show(&|shown| shown.link = invite.to_string());
                    continue;
                }
                Event::Message(ToGuest::Accounts(accounts)) => {
                    show(&|shown| shown.accounts.clone_from(&accounts));
                    *known.lock().unwrap_or_else(PoisonError::into_inner) = accounts;
                    continue;
                }
                Event::Message(_) => continue,
            };
            // The same reason again and again says nothing.
            if line != last {
                println!("{line}");
                last = line;
            }
        }
    });
    // The room can also end by itself.
    let (ended, end) = channel();
    let by_itself = ended.clone();
    thread::spawn(move || by_itself.send(watch.join().ok()));
    thread::spawn(move || {
        let waited = wait_for_end();
        ended.send(None).ok();
        waited
    });
    let mut closed = end.recv().ok().flatten();
    if closed.is_none() {
        room.close();
        closed = end.recv().ok().flatten();
    }
    let closed = closed.ok_or("the room has ended in a way that it should not")?;
    let unsaved = closed.left.iter().filter(|left| left.text != left.saved);
    for left in unsaved {
        eprintln!("kod: could not save the last changes in {}", left.path);
    }
    match closed.reason.is_empty() {
        true => Ok(()),
        false => Err(closed.reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_options() {
        let of = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
        let options = of(&["--read-only", "x", "--agents", "off", "--server", "s"]).unwrap();
        assert!(options.read_only && !options.new_link);
        assert_eq!(options.folder.as_deref(), Some("x"));
        assert_eq!(options.agents, Some(Access::Off));
        assert_eq!(options.server.as_deref(), Some("s"));
        for bad in [
            &["--agents", "x"][..],
            &["--server"],
            &["--remove"],
            &["--port", "x"],
            &["a", "b"],
            &["--x"],
        ] {
            assert!(of(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_room_stays_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let of = |root: &str, new| {
            let found = identity(dir.path(), &name_of(Path::new(root)), new);
            found.map(|(own, lock)| (serde_json::to_string(&own).unwrap(), lock))
        };
        let (first, lock) = of("/a", false).unwrap();
        assert!(of("/a", false).is_err(), "it is open");
        assert_ne!(of("/b", false).unwrap().0, first);
        drop(lock);
        // Programs that other tests start have the lock for a moment too.
        let again = |new| {
            for _ in 0..200 {
                if let Ok(found) = of("/a", new) {
                    return found.0;
                }
                thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("it is still open");
        };
        assert_eq!(again(false), first);
        let new = again(true);
        assert_ne!(new, first);
        assert_eq!(again(false), new);
    }
}
