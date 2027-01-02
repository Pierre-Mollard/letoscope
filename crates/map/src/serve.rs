//! The local web server: the page, and what it draws.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::{Mutex, OnceLock};
use std::thread;

use model::Outline;
use tiny_http::{Header, Method, Request, Response, Server};

use crate::page;

const NO_CRASH: &str = "no thread stops here";

const NO_PAGE: &str = "this letoscope was built without its page: run `trunk build --release` in crates/map-page, then build it again";

/// What is being done, for the page to show it.
#[derive(Default)]
pub struct Progress(Mutex<String>);

impl Progress {
    pub fn say(&self, text: impl Into<String>) {
        *self.0.lock().expect(NO_CRASH) = text.into();
    }

    fn text(&self) -> String {
        self.0.lock().expect(NO_CRASH).clone()
    }
}

/// A text that nobody can guess: the standard library takes its seeds from the system.
fn secret() -> String {
    let part = |at: u8| RandomState::new().hash_one(at);
    format!("{:016x}{:016x}", part(0), part(1))
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("these are plain letters")
}

/// Serves the map of a project, only on this computer, until the program stops. `read` gives what to draw: the page is there before the end
/// of it. `show` gets the address.
pub fn serve(
    name: &str,
    read: impl FnOnce(&Progress) -> Result<Outline, String> + Send,
    show: impl FnOnce(&str),
) -> Result<(), String> {
    if page::file("").is_none() {
        return Err(NO_PAGE.into());
    }
    let server = Server::http("127.0.0.1:0").map_err(|error| error.to_string())?;
    let address = server.server_addr().to_ip();
    let port = address.ok_or("the web server has no address")?.port();
    let secret = secret();
    let progress = Progress::default();
    let drawing: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    thread::scope(|scope| {
        scope.spawn(|| {
            let found = read(&progress).map(|outline| {
                progress.say("placing the files");
                crate::draw(name, outline).to_bytes()
            });
            if let Err(error) = &found {
                eprintln!("letoscope: {error}");
            }
            let _ = drawing.set(found);
        });
        show(&format!("http://localhost:{port}/{secret}/"));
        for request in server.incoming_requests() {
            let _ = answer(request, &secret, &progress, drawing.get());
        }
    });
    Ok(())
}

fn answer(
    request: Request,
    secret: &str,
    progress: &Progress,
    drawing: Option<&Result<Vec<u8>, String>>,
) -> std::io::Result<()> {
    let path = request.url().split('?').next().unwrap_or_default();
    let own = path.strip_prefix('/').and_then(|path| {
        let (key, rest) = path.split_once('/')?;
        (key == secret).then_some(rest)
    });
    let Some(own) = own.filter(|_| *request.method() == Method::Get) else {
        return request.respond(Response::from_string("not found").with_status_code(404));
    };
    let (status, kind, bytes) = match own {
        "drawing" => match drawing {
            Some(Ok(bytes)) => (200, "application/octet-stream", &**bytes),
            Some(Err(error)) => (500, "text/plain; charset=utf-8", error.as_bytes()),
            // It asks again soon.
            None => {
                let text = progress.text();
                let response = Response::from_string(text).with_status_code(202);
                return request.respond(response.with_header(header("Cache-Control", "no-store")));
            }
        },
        _ => match page::file(own) {
            Some(file) => (200, file.kind, file.bytes),
            None => (404, "text/plain; charset=utf-8", &b"not found"[..]),
        },
    };
    let headers = vec![
        header("Content-Type", kind),
        header("Cache-Control", "no-store"),
        // The address has the key in it.
        header("Referrer-Policy", "no-referrer"),
    ];
    let response = Response::new(status.into(), headers, bytes, Some(bytes.len()), None);
    request.respond(response)
}

#[cfg(test)]
mod tests {
    use model::Drawing;

    use super::*;

    #[test]
    fn secrets() {
        assert_eq!(secret().len(), 32);
        assert_ne!(secret(), secret());
    }

    #[test]
    fn what_is_drawn() {
        let outline = Outline {
            paths: vec!["a.c".into(), "b.c".into()],
            ..Outline::default()
        };
        let drawing = crate::draw("name", outline);
        assert_eq!(Drawing::from_bytes(&drawing.to_bytes()), Ok(drawing));
    }
}
