//! A page in the browser for whoever runs `kod host`: who is in the room, the link, and what guests may
//! do. It is only there on the same computer. As other users and web pages can reach it too, every
//! request needs a token, which is in the address after `#`.

use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use axum::extract::{Request, State};
use axum::http::{HeaderName, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use kod_room::{Person, Rights};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Serialize)]
pub struct Shown {
    pub project: String,
    pub link: String,
    pub online: bool,
    /// Why it is not.
    pub why: String,
    pub people: Vec<Person>,
    pub rights: Rights,
    pub copies: bool,
}

/// What somebody has done on the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Remove(u32),
    Rights(Rights),
    Copies(bool),
}

struct Inner {
    shown: Mutex<Shown>,
    /// The hash of the token. Comparing hashes tells nobody how much of a guess was right.
    token: [u8; 32],
    act: Box<dyn Fn(Act) + Send + Sync>,
}

#[derive(Clone)]
pub struct Page(Arc<Inner>);

impl Inner {
    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `port` is 0 for any that is free.
pub fn listen(port: u16) -> io::Result<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

impl Page {
    /// Returns the address, too.
    pub fn start(
        listener: TcpListener,
        shown: Shown,
        act: impl Fn(Act) + Send + Sync + 'static,
    ) -> Result<(Self, String), String> {
        let mut token = [0_u8; 32];
        getrandom::fill(&mut token).map_err(|e| e.to_string())?;
        let token: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
        let at = listener.local_addr().map_err(|e| e.to_string())?;
        let page = Self(Arc::new(Inner {
            shown: Mutex::new(shown),
            token: Sha256::digest(&token).into(),
            act: Box::new(act),
        }));
        let routes = routes(&page);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        thread::spawn(move || {
            let served = runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener)?;
                axum::serve(listener, routes).await
            });
            if let Err(e) = served {
                eprintln!("kod: the page has ended: {e}");
            }
        });
        Ok((page, format!("http://{at}/#{token}")))
    }

    pub fn change(&self, change: impl FnOnce(&mut Shown)) {
        change(&mut self.0.shown());
    }
}

fn routes(page: &Page) -> Router {
    let file = |kind: &'static str, text: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], text) })
    };
    let api = Router::new()
        .route("/state", get(state))
        .route("/remove", post(remove))
        .route("/rights", post(rights))
        .route("/copies", post(copies))
        .route_layer(middleware::from_fn_with_state(page.clone(), check));
    Router::new()
        .route(
            "/",
            file("text/html; charset=utf-8", include_str!("page.html")),
        )
        .route(
            "/page.css",
            file("text/css; charset=utf-8", include_str!("page.css")),
        )
        .route(
            "/page.js",
            file("text/javascript; charset=utf-8", include_str!("page.js")),
        )
        .nest("/api", api)
        .layer(middleware::map_response(careful))
        .with_state(page.clone())
}

/// Tells the browser to load nothing from elsewhere, and to keep nothing.
async fn careful(response: Response) -> Response {
    const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
        connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
    let headers: [(HeaderName, &str); 4] = [
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (headers, response).into_response()
}

/// Web pages can't send this header to another address, so it also keeps those out.
async fn check(State(page): State<Page>, request: Request, next: Next) -> Response {
    let token = request.headers().get(header::AUTHORIZATION);
    let token = token.and_then(|token| token.to_str().ok()?.strip_prefix("Bearer "));
    let hash: Option<[u8; 32]> = token.map(|token| Sha256::digest(token).into());
    match hash == Some(page.0.token) {
        true => next.run(request).await,
        false => StatusCode::UNAUTHORIZED.into_response(),
    }
}

async fn state(State(page): State<Page>) -> Json<Shown> {
    let shown = page.0.shown().clone();
    Json(shown)
}

#[derive(Deserialize)]
struct Who {
    id: u32,
    /// The numbers of people start again after a break, so this has to fit too.
    name: String,
}

async fn remove(State(page): State<Page>, Json(who): Json<Who>) -> StatusCode {
    let is_here = {
        let shown = page.0.shown();
        let mut people = shown.people.iter();
        people.any(|own| own.id == who.id && own.name == who.name)
    };
    if !is_here {
        return StatusCode::NOT_FOUND;
    }
    (page.0.act)(Act::Remove(who.id));
    StatusCode::NO_CONTENT
}

async fn rights(State(page): State<Page>, Json(rights): Json<Rights>) -> StatusCode {
    page.change(|shown| shown.rights = rights);
    (page.0.act)(Act::Rights(rights));
    StatusCode::NO_CONTENT
}

async fn copies(State(page): State<Page>, Json(on): Json<bool>) -> StatusCode {
    page.change(|shown| shown.copies = on);
    (page.0.act)(Act::Copies(on));
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::mpsc::channel;

    use kod_room::Access;

    use super::*;

    #[test]
    fn only_does_what_somebody_with_the_token_asks() {
        let shown = Shown {
            project: "shop".into(),
            link: "https://x.y/r/z#secret".into(),
            online: true,
            why: String::new(),
            people: vec![Person {
                id: 2,
                name: "Eve".into(),
                color: 0,
            }],
            rights: Rights {
                write: true,
                agents: Access::Write,
            },
            copies: true,
        };
        let (sender, acts) = channel();
        let act = move |act| sender.send(act).unwrap();
        let (_page, address) = Page::start(listen(0).unwrap(), shown, act).unwrap();
        let (at, token) = address
            .strip_prefix("http://")
            .unwrap()
            .split_once("/#")
            .unwrap();
        let ask = |request: &str, token: &str, body: &str| {
            let mut stream = TcpStream::connect(at).unwrap();
            write!(
                stream,
                "{request} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\n\
                 Authorization: Bearer {token}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            let status = answer.split(' ').nth(1).unwrap().to_owned();
            (status, answer)
        };
        let page = ask("GET /", "", "");
        assert_eq!(page.0, "200");
        assert!(page.1.contains("content-security-policy") && !page.1.contains("secret"));
        let eve = r#"{"id":2,"name":"Eve"}"#;
        for token in ["", "x", &token[1..]] {
            let (status, answer) = ask("GET /api/state", token, "");
            assert!(status == "401" && !answer.contains("secret"));
            assert_eq!(ask("POST /api/remove", token, eve).0, "401");
        }
        assert!(ask("GET /api/state", token, "").1.contains("z#secret"));
        let other = r#"{"id":2,"name":"Bob"}"#;
        assert_eq!(ask("POST /api/remove", token, other).0, "404");
        assert_eq!(ask("POST /api/remove", token, eve).0, "204");
        assert_eq!(ask("POST /api/copies", token, "false").0, "204");
        let rights = r#"{"write":false,"agents":"off"}"#;
        assert_eq!(ask("POST /api/rights", token, rights).0, "204");
        assert_eq!(ask("POST /api/rights", token, "{}").0, "422");
        let wanted = Rights {
            write: false,
            agents: Access::Off,
        };
        let acts: Vec<_> = acts.try_iter().collect();
        assert_eq!(
            acts,
            [Act::Remove(2), Act::Copies(false), Act::Rights(wanted)]
        );
        assert!(
            ask("GET /api/state", token, "")
                .1
                .contains(r#""agents":"off""#)
        );
    }
}
