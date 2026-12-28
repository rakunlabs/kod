//! Language packs: TOML files that describe a language and the tools that support it.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::Table;

const BUILTIN: &[(&str, &str)] = &[
    ("c", include_str!("../../../languages/c.toml")),
    ("cpp", include_str!("../../../languages/cpp.toml")),
    ("css", include_str!("../../../languages/css.toml")),
    ("csv", include_str!("../../../languages/csv.toml")),
    ("go", include_str!("../../../languages/go.toml")),
    ("html", include_str!("../../../languages/html.toml")),
    (
        "javascript",
        include_str!("../../../languages/javascript.toml"),
    ),
    ("json", include_str!("../../../languages/json.toml")),
    ("make", include_str!("../../../languages/make.toml")),
    ("markdown", include_str!("../../../languages/markdown.toml")),
    ("python", include_str!("../../../languages/python.toml")),
    ("rust", include_str!("../../../languages/rust.toml")),
    ("shell", include_str!("../../../languages/shell.toml")),
    ("svelte", include_str!("../../../languages/svelte.toml")),
    ("toml", include_str!("../../../languages/toml.toml")),
    ("tsv", include_str!("../../../languages/tsv.toml")),
    (
        "typescript",
        include_str!("../../../languages/typescript.toml"),
    ),
    ("yaml", include_str!("../../../languages/yaml.toml")),
];

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Language {
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Whole file names, such as `Makefile`.
    #[serde(default)]
    pub filenames: Vec<String>,
    /// The highlighter's name for the language.
    pub highlight: Option<String>,
    /// The characters that can separate columns, if the files have them. The one that fits a file
    /// best is used.
    pub columns: Option<String>,
    /// The line comment token.
    pub comment: Option<String>,
    #[serde(default)]
    pub indent: Indent,
    /// Files that mark a project's root directory.
    #[serde(default)]
    pub root: Vec<String>,
    #[serde(default)]
    pub lsp: Vec<Tool>,
    #[serde(default)]
    pub linter: Vec<Linter>,
    pub formatter: Option<Tool>,
    pub debugger: Option<Debugger>,
    /// The tests and programs in a file that can be run on their own.
    #[serde(default)]
    pub run: Vec<Run>,
}

/// How to run a test or a program that a file has. In the command and in what the debugger gets,
/// `${name}` is what the pattern found, `${file}`, `${fileDir}` and `${fileStem}` are the file, its
/// folder and its name without the extension, and `${root}` is the project.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Run {
    /// A regular expression with the group `name`. The buttons are at the line of that group.
    pub pattern: String,
    /// A regular expression that the path of the file has to match, written with `/`.
    pub files: Option<String>,
    /// One with a `/` is a file in the project. Without that file there are no buttons.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Where to run it.
    #[serde(default = "root")]
    pub folder: String,
    /// How to start it in the debugger, in place of how that starts a program.
    pub debug: Option<RunDebug>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RunDebug {
    pub build: Option<Build>,
    #[serde(default)]
    pub launch: Table,
}

fn root() -> String {
    "${root}".into()
}

/// A program that prints the problems in a file.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Linter {
    /// One with a `/` is a file in the project.
    pub command: String,
    /// `${file}` and `${fileDir}` stand for the file and its folder.
    #[serde(default)]
    pub args: Vec<String>,
    /// A regular expression for a problem, with the groups `line` and `message`, and optionally
    /// `file`, `column` and `severity`.
    pub pattern: String,
}

/// A program that speaks the Debug Adapter Protocol, and how it starts the user's program.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Debugger {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// It prints an address to connect to, instead of using its input and output.
    #[serde(default)]
    pub listens: bool,
    /// It runs the program as soon as it is told to, so breakpoints have to come before that.
    #[serde(default)]
    pub breakpoints_first: bool,
    /// What it takes the text typed in the console for: `repl` or `watch`.
    #[serde(default = "repl")]
    pub console: String,
    /// What to run before.
    pub build: Option<Build>,
    /// The debugger's own settings. `${file}`, `${fileDir}`, `${root}` and `${program}` are
    /// replaced.
    #[serde(default)]
    pub launch: Table,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// It prints cargo's JSON messages, which name the program.
    #[serde(default)]
    pub cargo: bool,
}

fn repl() -> String {
    "repl".into()
}

impl Debugger {
    /// This one, with the settings from a project's own file in place of the same ones.
    pub fn with(&self, source: &str) -> Result<Self, String> {
        let error = |e: toml::de::Error| e.to_string();
        let mut own: Table = source.parse().map_err(error)?;
        let mut table = Table::try_from(self).map_err(|e| e.to_string())?;
        if let Some(toml::Value::Table(launch)) = own.remove("launch") {
            let mut all = self.launch.clone();
            all.extend(launch);
            own.insert("launch".into(), all.into());
        }
        table.extend(own);
        table.try_into().map_err(error)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Indent {
    pub style: IndentStyle,
    pub width: u8,
}

impl Default for Indent {
    fn default() -> Self {
        Self {
            style: IndentStyle::Space,
            width: 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum IndentStyle {
    Space,
    Tab,
}

/// An external program, such as a language server or a formatter.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// What a language server asks its settings for, by section.
    #[serde(default)]
    pub settings: Table,
}

#[derive(Debug)]
pub struct PackError {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

impl std::error::Error for PackError {}

/// Every known language, keyed by pack name.
pub struct Registry {
    packs: BTreeMap<String, (Table, Language)>,
}

impl Registry {
    pub fn builtin() -> Self {
        let mut registry = Self {
            packs: BTreeMap::new(),
        };
        for (name, source) in BUILTIN {
            if let Err(message) = registry.merge(name, source) {
                panic!("built-in language pack {name}: {message}");
            }
        }
        registry
    }

    /// Adds every `*.toml` in `dir`. A pack with the file name of an existing one replaces only
    /// the keys it sets. Broken packs are skipped and reported.
    pub fn load_dir(&mut self, dir: &Path) -> Vec<PackError> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(e) => {
                return vec![PackError {
                    path: dir.to_owned(),
                    message: e.to_string(),
                }];
            }
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
            .collect();
        paths.sort();

        let mut errors = Vec::new();
        for path in paths {
            let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let result = fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|source| self.merge(name, &source));
            if let Err(message) = result {
                errors.push(PackError { path, message });
            }
        }
        errors
    }

    fn merge(&mut self, name: &str, source: &str) -> Result<(), String> {
        let overrides: Table = source.parse().map_err(|e: toml::de::Error| e.to_string())?;
        let mut table = self
            .packs
            .get(name)
            .map(|(table, _)| table.clone())
            .unwrap_or_default();
        table.extend(overrides);
        let language: Language = table
            .clone()
            .try_into()
            .map_err(|e: toml::de::Error| e.to_string())?;
        if !(1..=16).contains(&language.indent.width) {
            return Err("indent.width must be between 1 and 16".into());
        }
        self.packs.insert(name.to_owned(), (table, language));
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&Language> {
        self.packs.get(name).map(|(_, language)| language)
    }

    /// The language for `path`: by whole file name first, then by extension.
    pub fn for_path(&self, path: &Path) -> Option<&Language> {
        let file_name = path.file_name()?.to_str()?;
        let languages = || self.packs.values().map(|(_, language)| language);
        if let Some(language) =
            languages().find(|l| l.filenames.iter().any(|name| name == file_name))
        {
            return Some(language);
        }
        let extension = path.extension()?.to_str()?;
        languages().find(|l| {
            l.extensions
                .iter()
                .any(|ext| ext.eq_ignore_ascii_case(extension))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_languages_by_extension_and_file_name() {
        let registry = Registry::builtin();
        let name = |path: &str| registry.for_path(Path::new(path)).map(|l| l.name.as_str());
        assert_eq!(name("src/main.rs"), Some("Rust"));
        assert_eq!(name("a/B.TSX"), Some("TypeScript"));
        assert_eq!(name("Makefile"), Some("Makefile"));
        assert_eq!(name("notes.unknown"), None);
        assert_eq!(name("LICENSE"), None);
    }

    #[test]
    fn builtin_packs_do_not_claim_the_same_file() {
        let registry = Registry::builtin();
        let mut seen = BTreeMap::new();
        for (id, (_, language)) in &registry.packs {
            for key in language.extensions.iter().chain(&language.filenames) {
                if let Some(other) = seen.insert(key.clone(), id.clone()) {
                    panic!("{key} is in both {other} and {id}");
                }
            }
        }
    }

    #[test]
    fn a_user_pack_overrides_only_the_keys_it_sets() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("rust.toml"),
            "indent = { style = \"tab\", width = 8 }",
        )
        .unwrap();
        let mut registry = Registry::builtin();
        assert!(registry.load_dir(dir.path()).is_empty());
        let rust = registry.get("rust").unwrap();
        assert_eq!(
            rust.indent,
            Indent {
                style: IndentStyle::Tab,
                width: 8
            }
        );
        assert_eq!(rust.lsp[0].command, "rust-analyzer");
    }

    #[test]
    fn a_broken_pack_is_reported_and_leaves_the_builtin_alone() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("rust.toml"), "indnt = 3").unwrap();
        fs::write(
            dir.path().join("zig.toml"),
            "name = \"Zig\"\nextensions = [\"zig\"]",
        )
        .unwrap();
        let mut registry = Registry::builtin();
        let errors = registry.load_dir(dir.path());
        assert_eq!(errors.len(), 1);
        assert!(errors[0].path.ends_with("rust.toml"));
        assert_eq!(registry.get("rust").unwrap().name, "Rust");
        assert_eq!(registry.for_path(Path::new("a.zig")).unwrap().name, "Zig");
    }

    #[test]
    fn a_project_changes_how_to_debug() {
        let registry = Registry::builtin();
        let rust = registry.get("rust").unwrap().debugger.as_ref().unwrap();
        assert_eq!(rust.with("").unwrap(), *rust);
        let own = rust.with("launch = { args = [\"x\"] }").unwrap();
        assert_eq!(own.launch["program"], rust.launch["program"]);
        assert_eq!(own.launch["args"][0].as_str(), Some("x"));
        assert_eq!(own.build, rust.build);
        assert!(rust.with("lunch = 1").is_err());
    }

    #[test]
    fn a_missing_directory_is_not_an_error() {
        assert!(
            Registry::builtin()
                .load_dir(Path::new("/nonexistent/kod"))
                .is_empty()
        );
    }
}
