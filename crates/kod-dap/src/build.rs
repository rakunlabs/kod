//! Finds the programs that `cargo build --message-format=json` has made.

use std::path::Path;

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CargoBuild {
    /// What the compiler says, as cargo would show it.
    pub log: String,
    programs: Vec<Program>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Program {
    path: String,
    /// The file with its `main`.
    source: String,
    manifest: String,
    /// It runs the tests of the source.
    test: bool,
}

impl CargoBuild {
    pub fn parse(output: &str) -> Self {
        let mut build = Self::default();
        for line in output.lines() {
            let Ok(message) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(text) = message["message"]["rendered"].as_str() {
                build.log.push_str(text);
            }
            if let Some(path) = message["executable"].as_str() {
                let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
                build.programs.push(Program {
                    path: path.to_owned(),
                    source: text(&message["target"]["src_path"]),
                    manifest: text(&message["manifest_path"]),
                    test: message["profile"]["test"] == true,
                });
            }
        }
        build
    }

    /// The program that `file` belongs to, or else the first one.
    pub fn program_for(&self, file: &str) -> Option<&str> {
        let own = self
            .programs
            .iter()
            .filter(|program| program.source == file);
        let own = own.max_by_key(|program| program.test);
        let nearest = || {
            let near = self.programs.iter().filter(|program| {
                let folder = Path::new(&program.manifest).parent();
                folder.is_some_and(|folder| Path::new(file).starts_with(folder))
            });
            near.max_by_key(|program| {
                let folder = Path::new(&program.source).parent();
                let has_file = folder.is_some_and(|folder| Path::new(file).starts_with(folder));
                (program.manifest.len(), has_file, program.test)
            })
        };
        let program = own.or_else(nearest).or(self.programs.first())?;
        Some(&program.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_of_a_file() {
        let program = |path: &str, source: &str, manifest: &str| {
            serde_json::json!({
                "executable": path,
                "target": { "src_path": source },
                "manifest_path": manifest,
            })
        };
        let output = [
            "Compiling".to_owned(),
            r#"{"message":{"rendered":"warning: x\n"}}"#.into(),
            r#"{"executable":null}"#.into(),
            program("/t/a", "/w/a/src/main.rs", "/w/a/Cargo.toml").to_string(),
            program("/t/b", "/w/b/src/main.rs", "/w/b/Cargo.toml").to_string(),
            program("/t/c", "/w/b/src/bin/c.rs", "/w/b/Cargo.toml").to_string(),
        ];
        let build = CargoBuild::parse(&output.join("\n"));
        assert_eq!(build.log, "warning: x\n");
        assert_eq!(build.program_for("/w/b/src/bin/c.rs"), Some("/t/c"));
        assert_eq!(build.program_for("/w/a/src/lib.rs"), Some("/t/a"));
        assert_eq!(build.program_for("/other.rs"), Some("/t/a"));
        let mut test = program("/t/lib", "/w/b/src/lib.rs", "/w/b/Cargo.toml");
        test["profile"] = serde_json::json!({ "test": true });
        let other = program("/t/d", "/w/b/tests/d.rs", "/w/b/Cargo.toml");
        let output = format!("{}\n{test}\n{other}", output.join("\n"));
        let build = CargoBuild::parse(&output);
        assert_eq!(build.program_for("/w/b/src/x.rs"), Some("/t/lib"));
        assert_eq!(CargoBuild::default().program_for("/other.rs"), None);
    }
}
