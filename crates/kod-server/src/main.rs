use std::process::ExitCode;

use kod_server::{Accounts, AdminKey, Config, Entry, serve};
use tokio::net::TcpListener;

const HELP: &str = "\
Connects people who edit together with kod. It passes their messages on, which it can't read.

Usage: kod-server [OPTIONS]

It speaks HTTP. For others to reach it, put a web server that has a certificate in front of it.

Options:
      --listen ADDRESS     Where to listen [default: 127.0.0.1:4455]
      --max-rooms NUMBER   How many rooms can be open [default: 1000]
      --max-guests NUMBER  How many guests a room can have [default: 32]
      --password-file FILE Only who has the password in this file can open rooms. Guests don't need it
      --accounts ADDRESS   Only take people with tickets of these accounts, such as https://kod.cafe
      --key KEY            A public key of the accounts. Can be there more than once
      --address ADDRESS    The address of this server, for which the tickets are. Without it, it is the
                           one of the accounts
      --admin-key-file FILE
                           Who has the key in this file can see which rooms are open, and close them
  -h, --help               Show this help
  -V, --version            Show the version";

enum Wanted {
    Text(String),
    Serve(String, Config),
}

/// Reads a secret.
fn read(file: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(file);
    let text = text.map_err(|e| format!("could not read {file}: {e}"))?;
    Ok(text.trim().to_owned())
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Wanted, String> {
    let (mut listen, mut config) = ("127.0.0.1:4455".to_owned(), Config::default());
    let (mut password, mut accounts, mut address) = (None, None, None);
    let mut keys = Vec::new();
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
            "--max-rooms" => config.limits.rooms = number(value()?)?,
            "--max-guests" => config.limits.guests = number(value()?)?,
            "--password-file" => password = Some(value()?),
            "--admin-key-file" => config.admin = Some(AdminKey::new(&read(&value()?)?)?),
            "--accounts" => accounts = Some(value()?),
            "--key" => keys.push(value()?),
            "--address" => address = Some(value()?),
            _ => return Err(format!("unknown option {arg}, see --help")),
        }
    }
    config.entry = match (password, accounts) {
        (Some(_), Some(_)) => {
            return Err("--password-file and --accounts don't go together".into());
        }
        (_, None) if address.is_some() || !keys.is_empty() => {
            return Err("--key and --address need --accounts".into());
        }
        (Some(file), None) => Entry::password(&read(&file)?)?,
        (None, Some(accounts)) => {
            let own = address.as_deref().unwrap_or(&accounts);
            Entry::Tickets(Accounts::new(&accounts, own, &keys)?)
        }
        (None, None) => Entry::Anyone,
    };
    Ok(Wanted::Serve(listen, config))
}

#[tokio::main]
async fn main() -> ExitCode {
    let (listen, config) = match parse(std::env::args().skip(1)) {
        Ok(Wanted::Serve(listen, config)) => (listen, config),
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
    serve(listener, config).await;
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_options() {
        let of = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
        let Ok(Wanted::Serve(listen, config)) = of(&["--listen", "[::]:1", "--max-rooms", "2"])
        else {
            panic!("not understood");
        };
        assert_eq!((listen.as_str(), config.limits.rooms), ("[::]:1", 2));
        assert!(matches!(of(&["-V"]), Ok(Wanted::Text(_))));
        for bad in [
            &["--listen"][..],
            &["--max-guests", "x"],
            &["x"],
            &["--key", "x"],
            &["--accounts", "https://a"],
            &["--password-file", "/no/such"],
            &["--admin-key-file", "/no/such"],
        ] {
            assert!(of(bad).is_err(), "{bad:?}");
        }
    }
}
