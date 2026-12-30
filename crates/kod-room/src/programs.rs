//! Runs linters and formatters, for the window and for guests of a room.

use std::io;
use std::path::Path;

use kod_core::lint::{self, Problem};
use kod_lang::{Linter, Tool};
use kod_rpc::{Launch, Paths};

/// What a shell says when there is no such command.
const NOT_FOUND: i32 = 127;

/// Tells linters apart. Some have the same command, such as `npx`.
pub fn linter_key(linter: &Linter) -> String {
    let args = linter.args.iter().map(String::as_str);
    let words: Vec<_> = std::iter::once(linter.command.as_str())
        .chain(args)
        .collect();
    words.join(" ")
}

/// Whether it checks a whole folder, with the other files in it.
pub fn checks_folder(linter: &Linter) -> bool {
    linter.args.iter().any(|arg| arg.contains("${fileDir}"))
}

/// Runs a linter. `file` is what it is asked about. `None` when it is not installed.
pub fn run_linter(
    linter: &Linter,
    file: &Path,
    root: &Path,
) -> Result<Option<Vec<Problem>>, String> {
    let paths = Paths::for_root(root);
    let folder = paths.to_program(file.parent().unwrap_or(root));
    let own = paths.to_program(file);
    let args = linter.args.iter();
    let args = args.map(|arg| arg.replace("${fileDir}", &folder).replace("${file}", &own));
    let launch = Launch {
        command: linter.command.clone(),
        args: args.collect(),
        root: root.to_owned(),
    };
    let output = match launch.run() {
        Ok(output) if output.status.code() == Some(NOT_FOUND) => return Ok(None),
        Ok(output) => output,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let found = lint::problems(&output.output, &linter.pattern)?;
    // Linters also fail when they have found something.
    if found.is_empty() && !output.status.success() {
        let said = format!("{}\n{}", output.output, output.errors);
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        return Err(last.unwrap_or("it failed").trim().to_owned());
    }
    Ok(Some(found))
}

/// The problems that are in a file.
pub fn problems_of<'a>(found: &'a [Problem], root: &Path, file: &Path) -> Vec<&'a Problem> {
    let paths = Paths::for_root(root);
    let is_own = |problem: &&Problem| match &problem.file {
        None => true,
        // A relative one starts at the project.
        Some(name) if Path::new(name).is_relative() && !name.starts_with('/') => {
            paths.same(&root.join(name), file)
        }
        Some(name) => paths.same(&paths.from_program(name), file),
    };
    found.iter().filter(is_own).collect()
}

/// Returns the new text, or `None` when the formatter is not installed.
pub fn run_formatter(
    tool: &Tool,
    file: &Path,
    root: &Path,
    text: String,
) -> Result<Option<String>, String> {
    let own = Paths::for_root(root).to_program(file);
    let args = tool.args.iter().map(|arg| arg.replace("${file}", &own));
    let launch = Launch {
        command: tool.command.clone(),
        args: args.collect(),
        root: root.to_owned(),
    };
    let was_empty = text.trim().is_empty();
    let output = match launch.run_with(text) {
        Ok(output) if output.status.code() == Some(NOT_FOUND) => return Ok(None),
        Ok(output) => output,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !output.status.success() {
        let line = output.errors.lines().find(|line| !line.trim().is_empty());
        return Err(line.unwrap_or("the formatter failed").trim().to_owned());
    }
    if output.output.is_empty() && !was_empty {
        return Err("the formatter wrote nothing".into());
    }
    Ok(Some(output.output.replace("\r\n", "\n")))
}
