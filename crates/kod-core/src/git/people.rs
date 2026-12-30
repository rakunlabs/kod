//! Names those who have helped with a commit, as GitHub and others understand it.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Entry, ask, status};

const KEY: &str = "Co-authored-by";
/// The longest address that mail servers take.
const MAX_EMAIL: usize = 254;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CoAuthor {
    pub name: String,
    /// Empty if they have not said it. Then commits can't name them.
    pub email: String,
}

/// Whether it can be in a commit. Whether somebody gets mail there is not known.
pub fn is_email(text: &str) -> bool {
    let is_fine = |char: char| !char.is_whitespace() && !char.is_control() && !"<>".contains(char);
    let parts = text.split_once('@');
    text.len() <= MAX_EMAIL
        && text.chars().all(is_fine)
        && parts.is_some_and(|(name, host)| !name.is_empty() && !host.is_empty())
}

/// What the next commit has. `all` is for everything if nothing is staged.
pub fn next_commit(top: &Path, all: bool) -> Vec<Entry> {
    let changes = status(top).unwrap_or_default().changes;
    match changes.staged.is_empty() && all {
        true => [changes.changed, changes.untracked].concat(),
        false => changes.staged,
    }
}

/// Whether a line is one such as `Signed-off-by: Ada <a@b.c>`.
fn is_trailer(line: &str) -> bool {
    let is_key = |key: &str| {
        let mut chars = key.chars();
        !key.is_empty() && chars.all(|char| char.is_ascii_alphanumeric() || char == '-')
    };
    line.split_once(": ").is_some_and(|(key, _)| is_key(key))
}

/// Adds lines to a message for those who are not named in it, but not for the user.
pub fn name_co_authors(top: &Path, message: &str, people: &[CoAuthor]) -> String {
    let own = ask(top, &["config", "user.email"]).unwrap_or_default();
    add_lines(message, people, own.trim())
}

fn add_lines(message: &str, people: &[CoAuthor], own: &str) -> String {
    let mut message = message.trim_end().to_owned();
    let mut named: Vec<String> = Vec::new();
    for line in message.lines() {
        let line = line.to_lowercase();
        if let Some(rest) = line.strip_prefix(&format!("{}:", KEY.to_lowercase()))
            && let Some((_, email)) = rest.rsplit_once('<')
        {
            named.push(email.trim_end().trim_end_matches('>').to_owned());
        }
    }
    named.push(own.to_lowercase());
    for CoAuthor { name, email } in people {
        let known = email.to_lowercase();
        if !is_email(email) || named.contains(&known) {
            continue;
        }
        named.push(known);
        let is_fine = |char: &char| !char.is_control() && !"<>".contains(*char);
        let name: String = name.chars().filter(is_fine).collect();
        // These lines have to be the last paragraph, and the title is never one of them.
        let last = message.rsplit_once("\n\n").map(|(_, last)| last);
        let follows = last.is_some_and(|last| last.lines().all(is_trailer));
        message += if follows { "\n" } else { "\n\n" };
        message += &format!("{KEY}: {} <{email}>", name.trim());
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, email: &str) -> CoAuthor {
        CoAuthor {
            name: name.into(),
            email: email.into(),
        }
    }

    #[test]
    fn names_each_of_them_once() {
        let people = [
            person("Bob", "bob@x.y"),
            person("Bob again", "BOB@x.y"),
            person("Ada", "Ada@x.y"),
            person("Cem", ""),
            person("Eve <x>\nKey: value", "eve@x.y"),
            person("Mal", "a@b\nKey: value"),
        ];
        let lines = "Co-authored-by: Bob <bob@x.y>\nCo-authored-by: Eve xKey: value <eve@x.y>";
        let of = |message: &str| add_lines(message, &people, "ada@x.y");
        assert_eq!(of("fix: Title\n"), format!("fix: Title\n\n{lines}"));
        assert_eq!(of("Title\n\nText"), format!("Title\n\nText\n\n{lines}"));
        let signed = "Title\n\nSigned-off-by: Ada <ada@x.y>";
        assert_eq!(of(signed), format!("{signed}\n{lines}"));
        // Such as when the last commit is changed.
        assert_eq!(of(&of("Title")), of("Title"));
        assert_eq!(add_lines("Title", &[], ""), "Title");
    }
}
