//! The commits of all branches, and the lines that connect them.

use std::path::Path;

use super::{FileState, ask, run, state_of, text};

/// A commit in the graph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    /// Such as `2026-12-28 14:05`.
    pub date: String,
    pub title: String,
    pub refs: Vec<Ref>,
    /// Which column the commit is in.
    pub column: usize,
    /// The number of the line it is on, for the color.
    pub color: usize,
    pub lines: Vec<Line>,
    /// How many columns the lines take.
    pub width: usize,
}

/// A part of a line in the row of a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub part: Part,
    pub from: usize,
    pub to: usize,
    pub color: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// From the row above to the commit.
    In,
    /// From the commit to the row below.
    Out,
    /// Past the commit.
    By,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ref {
    /// The current branch, or `HEAD` without one.
    Head(String),
    Branch(String),
    Remote(String),
    Tag(String),
}

/// The newest commits of all branches. `None` when there are none.
pub fn graph(folder: &Path, count: usize) -> Option<Vec<Node>> {
    let count = format!("--max-count={count}");
    let args = [
        "log",
        "--topo-order",
        "--decorate=full",
        "--date=format-local:%Y-%m-%d %H:%M",
        "--format=%H%x1f%P%x1f%an%x1f%ad%x1f%D%x1f%s%x1e",
        &count,
        "--exclude=refs/stash",
        "--all",
        "HEAD",
    ];
    let mut nodes = parse(&text(run(folder, &args)?));
    connect(&mut nodes);
    Some(nodes)
}

fn parse(output: &str) -> Vec<Node> {
    let nodes = output.split('\x1e').filter_map(|commit| {
        let mut fields = commit.trim_start().splitn(6, '\x1f');
        let mut next = || fields.next().map(str::to_owned);
        Some(Node {
            id: next().filter(|id| !id.is_empty())?,
            parents: next()?
                .split(' ')
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect(),
            author: next()?,
            date: next()?,
            refs: in_order(parse_refs(&next()?)),
            title: next()?,
            ..Node::default()
        })
    });
    nodes.collect()
}

fn parse_refs(refs: &str) -> Vec<Ref> {
    let refs = refs.split(", ").filter_map(|name| {
        let (head, name) = match name.strip_prefix("HEAD -> ") {
            Some(name) => (true, name),
            None => (false, name),
        };
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            let branch = branch.to_owned();
            return Some(if head {
                Ref::Head(branch)
            } else {
                Ref::Branch(branch)
            });
        }
        if let Some(tag) = name.strip_prefix("tag: refs/tags/") {
            return Some(Ref::Tag(tag.to_owned()));
        }
        if let Some(remote) = name.strip_prefix("refs/remotes/") {
            let shown = !remote.ends_with("/HEAD");
            return shown.then(|| Ref::Remote(remote.to_owned()));
        }
        (name == "HEAD").then(|| Ref::Head(name.to_owned()))
    });
    refs.collect()
}

/// The most useful names first: branches, and then tags from the newest version to the oldest.
fn in_order(mut refs: Vec<Ref>) -> Vec<Ref> {
    // `v0.10` is newer than `v0.9`.
    fn version(name: &str) -> Vec<(u64, &str)> {
        let parts = name.split_inclusive(|c: char| !c.is_ascii_digit());
        let parts = parts.map(|part| {
            let digits = part.trim_end_matches(|c: char| !c.is_ascii_digit());
            (digits.parse().unwrap_or(0), &part[digits.len()..])
        });
        parts.collect()
    }
    let kind = |name: &Ref| match name {
        Ref::Head(_) => 0,
        Ref::Branch(_) => 1,
        Ref::Remote(_) => 2,
        Ref::Tag(_) => 3,
    };
    refs.sort_by(|a, b| match (a, b) {
        (Ref::Tag(a), Ref::Tag(b)) => version(b).cmp(&version(a)),
        _ => kind(a).cmp(&kind(b)),
    });
    refs
}

/// Gives each commit its column and the lines of its row. Children have to come first.
fn connect(nodes: &mut [Node]) {
    /// A line that goes on to a commit further down.
    struct Lane {
        to: String,
        color: usize,
    }
    let mut lanes: Vec<Option<Lane>> = Vec::new();
    let mut colors = 0;
    let free = |lanes: &mut Vec<Option<Lane>>| {
        let at = lanes.iter().position(Option::is_none);
        at.unwrap_or_else(|| {
            lanes.push(None);
            lanes.len() - 1
        })
    };
    let find = |lanes: &[Option<Lane>], id: &str| {
        let leads = |lane: &Option<Lane>| lane.as_ref().is_some_and(|lane| lane.to == id);
        lanes.iter().position(leads)
    };
    for node in nodes {
        let known = find(&lanes, &node.id);
        let column = known.unwrap_or_else(|| free(&mut lanes));
        let mut width = lanes.len();
        node.column = column;
        node.color = match &lanes[column] {
            Some(lane) => lane.color,
            None => {
                colors += 1;
                colors - 1
            }
        };
        let mut lines = Vec::new();
        for (at, lane) in lanes.iter_mut().enumerate() {
            let Some(own) = lane else { continue };
            let ends = own.to == node.id;
            lines.push(Line {
                part: if ends { Part::In } else { Part::By },
                from: at,
                to: if ends { column } else { at },
                color: own.color,
            });
            if ends {
                *lane = None;
            }
        }
        for (index, parent) in node.parents.iter().enumerate() {
            let (to, color) = match find(&lanes, parent) {
                Some(at) => {
                    let known = lanes[at].as_ref().map_or(0, |lane| lane.color);
                    (at, if index == 0 { node.color } else { known })
                }
                None => {
                    // The first parent goes on in the same column.
                    let at = if index == 0 { column } else { free(&mut lanes) };
                    let color = if index == 0 {
                        node.color
                    } else {
                        colors += 1;
                        colors - 1
                    };
                    lanes[at] = Some(Lane {
                        to: parent.clone(),
                        color,
                    });
                    (at, color)
                }
            };
            lines.push(Line {
                part: Part::Out,
                from: column,
                to,
                color,
            });
        }
        width = width.max(lanes.len());
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        node.lines = lines;
        node.width = width;
    }
}

/// More about one commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    /// The name and the address.
    pub author: String,
    pub message: String,
    pub files: Vec<Touched>,
}

/// A file that a commit has changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Touched {
    pub state: FileState,
    /// From the top of the repository.
    pub path: String,
    /// The name before the commit, if that was another one.
    pub from: Option<String>,
}

/// For a merge, the files are those that differ from its first parent.
pub fn details(folder: &Path, id: &str) -> Option<Details> {
    let args = [
        "show",
        "-m",
        "--first-parent",
        "--name-status",
        "-M",
        "-z",
        "--format=%an <%ae>%x1f%B%x1e",
        id,
        "--",
    ];
    let output = ask(folder, &args)?;
    let (about, files) = output.split_once('\x1e')?;
    let (author, message) = about.split_once('\x1f')?;
    Some(Details {
        author: author.to_owned(),
        message: message.trim().to_owned(),
        files: parse_files(files),
    })
}

/// Larger commits are shown in part.
const MAX_PATCH: usize = 2 * 1024 * 1024;
/// Longer lines are cut, as drawing them is slow.
const MAX_LINE: usize = 1000;

/// What a commit has changed, as text, and whether that is all of it. For a merge, it is the
/// difference from its first parent.
pub fn patch(folder: &Path, id: &str) -> (String, bool) {
    let args = [
        "-c",
        "core.quotePath=false",
        "show",
        "-m",
        "--first-parent",
        "--patch",
        "-M",
        "--no-color",
        "--no-ext-diff",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--format=",
        id,
        "--",
    ];
    shorten(&text(run(folder, &args).unwrap_or_default()))
}

fn shorten(patch: &str) -> (String, bool) {
    let mut short = String::new();
    for line in patch.split_inclusive('\n') {
        // Only whole files, as half of one can't be read.
        if line.starts_with("diff --git ") && short.len() > MAX_PATCH {
            return (short, false);
        }
        let content = line.trim_end_matches(['\n', '\r']);
        let end = content.floor_char_boundary(MAX_LINE);
        short += &content[..end];
        if end < content.len() {
            short.push('…');
        }
        short.push('\n');
    }
    (short, true)
}

fn parse_files(output: &str) -> Vec<Touched> {
    let mut fields = output
        .split('\0')
        .map(|field| field.trim_matches('\n'))
        .filter(|field| !field.is_empty());
    let mut files = Vec::new();
    while let (Some(code), Some(path)) = (fields.next(), fields.next()) {
        let code = code.chars().next().unwrap_or('M');
        // Renames and copies have two paths.
        let new = matches!(code, 'R' | 'C').then(|| fields.next()).flatten();
        files.push(Touched {
            state: state_of(code),
            path: new.unwrap_or(path).to_owned(),
            from: new.map(|_| path.to_owned()),
        });
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(commits: &[(&str, &str)]) -> Vec<Node> {
        let nodes = commits.iter().map(|(id, parents)| Node {
            id: (*id).into(),
            parents: parents.split_whitespace().map(str::to_owned).collect(),
            ..Node::default()
        });
        let mut nodes: Vec<_> = nodes.collect();
        connect(&mut nodes);
        nodes
    }

    #[test]
    fn a_merged_branch_has_its_own_column() {
        let nodes = connected(&[("m", "b x"), ("b", "a"), ("x", "a"), ("a", "")]);
        let columns: Vec<_> = nodes.iter().map(|node| node.column).collect();
        assert_eq!(columns, [0, 0, 1, 0]);
        let widths: Vec<_> = nodes.iter().map(|node| node.width).collect();
        assert_eq!(widths, [2, 2, 2, 1]);
        let parts = |at: usize| {
            let lines = nodes[at].lines.iter();
            lines
                .map(|line| (line.part, line.from, line.to))
                .collect::<Vec<_>>()
        };
        assert_eq!(parts(0), [(Part::Out, 0, 0), (Part::Out, 0, 1)]);
        assert_eq!(
            parts(1),
            [(Part::In, 0, 0), (Part::By, 1, 1), (Part::Out, 0, 0)]
        );
        assert_eq!(
            parts(2),
            [(Part::By, 0, 0), (Part::In, 1, 1), (Part::Out, 1, 0)]
        );
        assert_eq!(parts(3), [(Part::In, 0, 0)]);
        assert_ne!(nodes[1].color, nodes[2].color);
    }

    #[test]
    fn every_line_goes_on_in_the_next_row() {
        let nodes = connected(&[
            ("p", "o"),
            ("q", "n"),
            ("o", "n k"),
            ("r", "k"),
            ("n", "l"),
            ("k", "l j"),
            ("l", "j"),
            ("j", ""),
        ]);
        for pair in nodes.windows(2) {
            let ends = |node: &Node, below: bool| {
                let lines = node
                    .lines
                    .iter()
                    .filter(|line| line.part != if below { Part::In } else { Part::Out });
                let mut at: Vec<_> = lines
                    .map(|line| if below { line.to } else { line.from })
                    .collect();
                at.sort_unstable();
                at.dedup();
                at
            };
            assert_eq!(
                ends(&pair[0], true),
                ends(&pair[1], false),
                "{}",
                pair[1].id
            );
        }
    }

    #[test]
    fn shortens_large_patches() {
        let file = |name: &str| format!("diff --git a/{name} b/{name}\n+{}\r\n", "ğ".repeat(9000));
        let (short, whole) = shorten(&file("x"));
        assert!(whole && short.len() < 1100 && short.ends_with("ğ…\n"));
        let many = file("x").repeat(3000);
        let (short, whole) = shorten(&many);
        assert!(!whole && short.len() < MAX_PATCH + 2000);
    }

    #[test]
    fn reads_refs_and_files() {
        let refs = "HEAD -> refs/heads/main, tag: refs/tags/v1, refs/remotes/origin/HEAD, refs/remotes/origin/main, refs/heads/a/b";
        let expected = [
            Ref::Head("main".into()),
            Ref::Tag("v1".into()),
            Ref::Remote("origin/main".into()),
            Ref::Branch("a/b".into()),
        ];
        assert_eq!(parse_refs(refs), expected);
        assert_eq!(parse_refs("HEAD"), [Ref::Head("HEAD".into())]);
        let tags = ["v0.9.0", "v0.10.0", "v0.10.1"].map(|tag| Ref::Tag(tag.into()));
        let mut all = tags.to_vec();
        all.push(Ref::Branch("x".into()));
        let ordered = in_order(all);
        assert_eq!(ordered[0], Ref::Branch("x".into()));
        let [old, new, newest] = tags;
        assert_eq!(ordered[1..], [newest, new, old]);
        let files = parse_files("\0\nM\0a b\0R090\0old\0new\0D\0c\0");
        let shown: Vec<_> = files
            .iter()
            .map(|f| (f.state, &*f.path, f.from.as_deref()))
            .collect();
        let expected = [
            (FileState::Modified, "a b", None),
            (FileState::Renamed, "new", Some("old")),
            (FileState::Deleted, "c", None),
        ];
        assert_eq!(shown, expected);
    }
}
