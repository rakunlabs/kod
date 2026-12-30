//! Downloads with `curl`, which macOS and Windows have too.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// In bytes.
const MAX_SIZE: &str = "33554432";

/// Downloads something small. Only `https` addresses work.
pub fn get(url: &str) -> Result<Vec<u8>, String> {
    let mut command = curl();
    command.args(["--globoff", "--max-time", "60", "--max-filesize", MAX_SIZE]);
    command.args(["--url", url]);
    output(command)
}

pub(crate) fn curl() -> Command {
    let mut command = tool("curl");
    command.args(["--proto", "=https", "--fail", "--silent", "--show-error"]);
    command.args(["--location", "--connect-timeout", "20"]);
    command
}

/// On Windows, `PATH` may lead to another `tar`, which can't read zip files.
pub(crate) fn tool(name: &str) -> Command {
    let system = std::env::var_os("SystemRoot").filter(|_| cfg!(windows));
    Command::new(match system {
        Some(root) => PathBuf::from(root)
            .join("System32")
            .join(name)
            .with_extension("exe"),
        None => name.into(),
    })
}

/// Returns what a command prints. An error is what it says about it.
pub(crate) fn run(command: Command) -> Result<String, String> {
    output(command).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn output(command: Command) -> Result<Vec<u8>, String> {
    output_with(command, None)
}

fn output_with(mut command: Command, input: Option<String>) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let name = Path::new(command.get_program()).file_stem();
    let name = name.unwrap_or_default().to_string_lossy().into_owned();
    let failed = |e| format!("could not run {name}: {e}");
    command.stdin(match input {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(failed)?;
    if let Some((input, mut stdin)) = input.zip(child.stdin.take()) {
        // It reads all of it before it does anything. An early end is reported below.
        stdin.write_all(input.as_bytes()).ok();
    }
    let output = child.wait_with_output().map_err(failed)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let errors = String::from_utf8_lossy(&output.stderr);
    Err(match errors.trim() {
        "" => format!("{name} failed: {}", output.status),
        errors => errors.to_owned(),
    })
}

/// A request to an API.
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: Option<&'a str>,
}

/// Whether an address is on this computer.
pub fn is_local(url: &str) -> bool {
    let host = url.strip_prefix("http://").and_then(|rest| {
        let host = rest.split('/').next()?;
        Some(host.rsplit_once(':').map_or(host, |(host, _)| host))
    });
    matches!(host, Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// Sends a request and returns the status and the answer. It doesn't follow to other addresses, as
/// those would get the headers too.
pub fn send(request: &Request) -> Result<(u16, String), String> {
    let mut command = tool("curl");
    command.args(["--proto", "=http,https", "--silent", "--show-error"]);
    command.args(["--globoff", "--connect-timeout", "10", "--max-time", "30"]);
    command.args(["--max-filesize", MAX_SIZE, "--write-out", "\n%{http_code}"]);
    // Others can see the arguments of a program, so what is secret comes from the input.
    command.args(["--config", "-"]);
    let mut lines = vec![
        ("request", request.method.to_owned()),
        ("url", request.url.to_owned()),
    ];
    for (name, value) in request.headers {
        lines.push(("header", format!("{name}: {value}")));
    }
    if let Some(body) = request.body {
        lines.push(("data-raw", body.to_owned()));
    }
    let mut input = String::new();
    for (name, value) in lines {
        if value.chars().any(char::is_control) {
            return Err("the request has a character that can't be sent".into());
        }
        let value = value.replace('\\', "\\\\").replace('"', "\\\"");
        input += &format!("{name} = \"{value}\"\n");
    }
    let bytes = output_with(command, Some(input))?;
    let text = String::from_utf8_lossy(&bytes);
    let (body, status) = text.rsplit_once('\n').ok_or("curl has said nothing")?;
    let status = status.parse().map_err(|_| "curl has not said the status")?;
    Ok((status, body.to_owned()))
}
