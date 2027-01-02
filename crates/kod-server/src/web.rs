//! What a browser gets, such as when somebody clicks an invitation.

use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use tokio::io::{self, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::sleep;

use crate::entry::Entry;

const MAX_HEAD: usize = 16 * 1024;
const PAGE: &str = include_str!("room.html");

/// Only the script of the page runs, and nothing can send the key anywhere.
fn policy() -> &'static str {
    static POLICY: LazyLock<String> = LazyLock::new(|| {
        let script = PAGE.split_once("<script>").and_then(|(_, rest)| {
            let (script, _) = rest.split_once("</script>")?;
            Some(STANDARD.encode(Sha256::digest(script)))
        });
        format!(
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'sha256-{}'; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'",
            script.unwrap_or_default()
        )
    });
    &POLICY
}

/// The start of a request, which stays in the stream.
pub async fn head(stream: &TcpStream) -> Option<String> {
    let mut buffer = vec![0; MAX_HEAD];
    let mut known = 0;
    loop {
        let count = stream.peek(&mut buffer).await.ok()?;
        let read = &buffer[..count];
        if read.windows(4).any(|end| end == b"\r\n\r\n") {
            return Some(String::from_utf8_lossy(read).into_owned());
        }
        if count == MAX_HEAD || count == 0 {
            return None;
        }
        // It returns at once as long as there is anything.
        if count == known {
            sleep(Duration::from_millis(20)).await;
        }
        known = count;
    }
}

pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = head.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(own, _)| own.eq_ignore_ascii_case(name))?;
    Some(found.1.trim())
}

pub fn wants_socket(head: &str) -> bool {
    header(head, "upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

/// The method and the path.
pub fn asked(head: &str) -> (&str, &str) {
    let mut words = head.split(' ');
    let method = words.next().unwrap_or_default();
    (method, words.next().unwrap_or_default())
}

/// `admin` is a status and JSON for an administrator, who gets that instead of a page.
pub async fn answer(
    stream: &mut TcpStream,
    head: &str,
    entry: &Entry,
    admin: Option<(&str, String)>,
) -> io::Result<()> {
    let (method, path) = asked(head);
    let about = entry.about();
    let (status, kind, body) = match path {
        _ if let Some((status, body)) = &admin => (*status, "application/json", body.as_str()),
        "/.well-known/kod.json" => ("200 OK", "application/json", about.as_str()),
        "/health" => ("200 OK", "text/plain", "ok\n"),
        "/" => ("200 OK", "text/html", PAGE),
        _ if path.starts_with("/r/") => ("200 OK", "text/html", PAGE),
        _ => ("404 Not Found", "text/plain", "Not found\n"),
    };
    let body = if method == "HEAD" { "" } else { body };
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: {}\r\n\
         Referrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\n{body}",
        body.len(),
        policy()
    );
    stream.write_all(answer.as_bytes()).await?;
    // Closing with something unread would reset the connection before the answer is there.
    let mut rest = vec![0; MAX_HEAD];
    stream.try_read(&mut rest).ok();
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn answers_browsers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        tokio::spawn(crate::serve(listener, crate::Config::default()));
        for (path, status) in [
            ("/r/abc", "200"),
            ("/health", "200"),
            ("/.well-known/kod.json", "200"),
            ("/x", "404"),
        ] {
            let mut stream = TcpStream::connect(at).await.unwrap();
            let request = format!("GET {path} HTTP/1.1\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            sleep(Duration::from_millis(50)).await;
            stream.write_all(b"Host: x\r\n\r\n").await.unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status}")),
                "{answer}"
            );
        }
    }
}
