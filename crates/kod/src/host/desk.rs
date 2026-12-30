//! How other commands reach a running `kod host`: through files next to those of its room, which only
//! the user can read. That works on every system, and also when it has no terminal.

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kod_core::session::write_private;
use kod_room::{Identity, Invite, Person};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// How often the room looks for questions.
pub const LOOK_EVERY: Duration = Duration::from_millis(500);
const PATIENCE: Duration = Duration::from_secs(10);

/// Asks to remove somebody.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Ask {
    /// Tells the questions apart.
    number: String,
    id: u32,
    /// The numbers of people start again after a break, so this has to fit too.
    name: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Answer {
    number: String,
    /// The new link.
    result: Result<String, String>,
}

/// The files for the room of a folder.
#[derive(Clone)]
pub struct Place {
    dir: PathBuf,
    name: String,
}

impl Place {
    /// `name` is that of the files, without what comes after the dot.
    pub fn new(dir: &Path, name: String) -> Self {
        let dir = dir.to_owned();
        Self { dir, name }
    }

    fn path(&self, end: &str) -> PathBuf {
        self.dir.join(format!("{}.{end}", self.name))
    }

    fn read<T: DeserializeOwned>(&self, end: &str) -> Option<T> {
        serde_json::from_slice(&fs::read(self.path(end)).ok()?).ok()
    }

    fn write(&self, end: &str, value: &impl Serialize) -> Result<(), String> {
        let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        let name = format!("{}.{end}", self.name);
        write_private(&self.dir, &name, &bytes, end == "json").map_err(|e| e.to_string())
    }

    fn remove(&self, end: &str) {
        fs::remove_file(self.path(end)).ok();
    }

    /// Whether a `kod host` has the room open now.
    fn is_open(&self) -> bool {
        let lock = File::open(self.path("lock"));
        lock.is_ok_and(|lock| matches!(lock.try_lock(), Err(TryLockError::WouldBlock)))
    }

    pub fn people(&self) -> Result<Vec<Person>, String> {
        match self.is_open() {
            true => Ok(self.read("people").unwrap_or_default()),
            false => Err("The room of this folder is not open with kod host".into()),
        }
    }

    /// Removes somebody by name or number. Returns their name, and the new link.
    pub fn ask_remove(&self, who: &str) -> Result<(String, String), String> {
        let Person { id, name, .. } = find(&self.people()?, who)?.clone();
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default().as_nanos();
        let number = format!("{}-{now}", std::process::id());
        let ask = Ask {
            number: number.clone(),
            id,
            name: name.clone(),
        };
        self.write("ask", &ask)?;
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            thread::sleep(Duration::from_millis(50));
            let answer = self.read::<Answer>("answer");
            if let Some(answer) = answer.filter(|answer| answer.number == number) {
                self.remove("answer");
                return answer.result.map(|link| (name, link));
            }
        }
        self.remove("ask");
        Err("The room does not answer. Look with --people whether they are still there".into())
    }
}

/// Names can be there twice, and anybody can choose any name. So a number comes first.
fn find<'a>(people: &'a [Person], who: &str) -> Result<&'a Person, String> {
    if let Some(person) = people.iter().find(|own| own.id.to_string() == who) {
        return Ok(person);
    }
    let found: Vec<_> = people.iter().filter(|own| own.name == who).collect();
    match found[..] {
        [] => Err(format!("{who} is not in the room")),
        [person] => Ok(person),
        _ => {
            let numbers: Vec<_> = found.iter().map(|own| own.id.to_string()).collect();
            let numbers = numbers.join(", ");
            Err(format!(
                "There are several called {who}. Use one of these numbers: {numbers}"
            ))
        }
    }
}

/// The side of the running room.
pub struct Desk {
    place: Place,
    identity: Identity,
    people: Vec<Person>,
    asked: Option<Ask>,
}

impl Desk {
    pub fn new(place: Place, identity: Identity) -> Self {
        for end in ["people", "ask", "answer"] {
            place.remove(end);
        }
        Self {
            place,
            identity,
            people: Vec::new(),
            asked: None,
        }
    }

    pub fn people_changed(&mut self, people: &[Person]) {
        self.people = people.to_vec();
        if let Err(e) = self.place.write("people", &self.people) {
            eprintln!("kod: could not keep the list of people: {e}");
        }
        // Who is removed only goes after there is a new link.
        if self.asked.as_ref().is_some_and(|ask| !self.is_here(ask)) {
            self.answer(Err("They have just left, and the link is the same".into()));
        }
    }

    fn is_here(&self, ask: &Ask) -> bool {
        let mut people = self.people.iter();
        people.any(|own| own.id == ask.id && own.name == ask.name)
    }

    /// Returns whom to remove, if somebody has asked for that.
    pub fn look(&mut self) -> Option<u32> {
        if self.asked.is_some() {
            return None;
        }
        let ask = self.place.read::<Ask>("ask")?;
        self.place.remove("ask");
        let (id, is_here) = (ask.id, self.is_here(&ask));
        self.asked = Some(ask);
        if !is_here {
            self.answer(Err("They have just left, and the link is the same".into()));
        }
        is_here.then_some(id)
    }

    /// Keeps the new link for the next start. Otherwise whoever was removed could come back then, and
    /// the others could not.
    pub fn link_changed(&mut self, invite: &Invite) {
        self.identity.take(invite);
        let kept = self.place.write("json", &self.identity);
        if let Some(ask) = &self.asked {
            println!(
                "{} was removed. The link is another one now:\n\n{invite}\n",
                ask.name
            );
        }
        let result = kept.map(|()| invite.to_string()).map_err(|e| {
            format!("They were removed, but the new link could not be kept, so they can come back after the next start: {e}")
        });
        if let Err(e) = &result {
            eprintln!("kod: {e}");
        }
        self.answer(result);
    }

    fn answer(&mut self, result: Result<String, String>) {
        if let Some(Ask { number, .. }) = self.asked.take()
            && let Err(e) = self.place.write("answer", &Answer { number, result })
        {
            eprintln!("kod: could not answer: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: u32, name: &str) -> Person {
        let (name, color) = (name.into(), 0);
        Person { id, name, color }
    }

    #[test]
    fn finds_people_by_name_or_number() {
        let people = [
            person(1, "Bob"),
            person(2, "Eve"),
            person(3, "Bob"),
            person(4, "2"),
        ];
        let id = |who: &str| find(&people, who).map(|own| own.id);
        assert_eq!((id("Eve"), id("3"), id("2")), (Ok(2), Ok(3), Ok(2)));
        assert!(id("Bob").unwrap_err().ends_with("1, 3"));
        assert!(id("Dan").is_err());
    }

    #[test]
    fn a_running_room_removes_whom_a_command_names() {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::new(dir.path(), "x".into());
        assert!(place.people().is_err(), "it is not open");
        let lock = File::create(place.path("lock")).unwrap();
        lock.try_lock().unwrap();
        let identity = Identity::new().unwrap();
        let mut desk = Desk::new(place.clone(), identity.clone());
        desk.people_changed(&[person(1, "Bob"), person(2, "Eve")]);
        assert_eq!(place.people().unwrap().len(), 2);
        let ask = |who: &'static str| {
            let place = place.clone();
            thread::spawn(move || place.ask_remove(who))
        };
        let look = |desk: &mut Desk| {
            while !place.path("ask").exists() {
                thread::sleep(Duration::from_millis(5));
            }
            desk.look()
        };
        let asked = ask("Eve");
        assert_eq!(look(&mut desk), Some(2));
        let keys = "A".repeat(86);
        let invite = Invite::parse(&format!("https://x.y/r/z#{keys}")).unwrap();
        desk.link_changed(&invite);
        let (name, link) = asked.join().unwrap().unwrap();
        assert_eq!((name, link), ("Eve".into(), invite.to_string()));
        let mut wanted = identity;
        wanted.take(&invite);
        let kept: serde_json::Value = place.read("json").unwrap();
        assert_eq!(kept, serde_json::to_value(&wanted).unwrap());

        // Somebody else can have the number after a break.
        let asked = ask("Bob");
        while !place.path("ask").exists() {
            thread::sleep(Duration::from_millis(5));
        }
        desk.people_changed(&[person(1, "Dan")]);
        assert_eq!(desk.look(), None);
        assert!(asked.join().unwrap().unwrap_err().contains("just left"));
    }
}
