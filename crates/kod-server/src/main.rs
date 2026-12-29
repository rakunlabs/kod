use std::process::ExitCode;

use kod_server::{Limits, serve};
use tokio::net::TcpListener;

const HELP: &str = "\
Connects people who edit together with kod. It passes their messages on, which it can't read.

Usage: kod-server [OPTIONS]

It speaks HTTP. For others to reach it, put a web server that has a certificate in front of it.

Options:
      --listen ADDRESS     Where to listen [default: 127.0.0.1:4455]
      --max-rooms NUMBER   How many rooms can be open [default: 1000]
      --max-guests NUMBER  How many guests a room can have [default: 32]
  -h, --help               Show this help
  -V, --version            Show the version";

enum Wanted {
    Text(String),
    Serve(String, Limits),
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Wanted, String> {
    let (mut listen, mut limits) = ("127.0.0.1:4455".to_owned(), Limits::default());
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        let number = |value: String| {
            let number = value.parse::<usize>();
            number.map_err(|_| format!("{value} is not a number"))
        };
        match arg.as_str() {
            "-h" | "--help" => return Ok(Wanted::Text(HELP.into())),
            "-V" | "--version" => {
                let version = env!("CARGO_PKG_VERSION");
                return Ok(Wanted::Text(format!("kod-server {version}")));
            }
            "--listen" => listen = value()?,
            "--max-rooms" => limits.rooms = number(value()?)?,
            "--max-guests" => limits.guests = number(value()?)?,
            _ => return Err(format!("unknown option {arg}, see --help")),
        }
    }
    Ok(Wanted::Serve(listen, limits))
}

#[tokio::main]
async fn main() -> ExitCode {
    let (listen, limits) = match parse(std::env::args().skip(1)) {
        Ok(Wanted::Serve(listen, limits)) => (listen, limits),
        Ok(Wanted::Text(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("kod-server: {e}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match TcpListener::bind(&listen).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("kod-server: could not listen on {listen}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("kod-server listens on {listen}");
    serve(listener, limits).await;
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_options() {
        let of = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
        let Ok(Wanted::Serve(listen, limits)) = of(&["--listen", "[::]:1", "--max-rooms", "2"])
        else {
            panic!("not understood");
        };
        assert_eq!((listen.as_str(), limits.rooms), ("[::]:1", 2));
        assert!(matches!(of(&["-V"]), Ok(Wanted::Text(_))));
        for bad in [&["--listen"][..], &["--max-guests", "x"], &["x"]] {
            assert!(of(bad).is_err(), "{bad:?}");
        }
    }
}
