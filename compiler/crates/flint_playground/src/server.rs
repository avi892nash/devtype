//! Hand-rolled HTTP/1.1 over `std::net::TcpListener` — no framework, no async.
//!
//! Routing lives in [`Router::handle`], which is a pure function of
//! `(method, path, body)` given the read-only [`Context`]; the socket plumbing
//! ([`serve`]) is a thin shell around it so tests can exercise every route
//! without opening a port.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::compile::{compile, duplicate_sanitized_name, tokens, Context, InputFile};
use crate::examples::examples_json;

/// The embedded, self-contained UI (no external network dependencies).
pub const INDEX_HTML: &str = include_str!("../playground/index.html");

/// Maximum accepted request-body size (1 MiB).
pub const MAX_BODY: usize = 1024 * 1024;

/// A minimal HTTP response.
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    fn json(status: u16, value: &Value) -> Response {
        Response {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }
    fn html(body: &str) -> Response {
        Response {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: body.as_bytes().to_vec(),
        }
    }
    fn error(status: u16, message: &str) -> Response {
        Response::json(status, &json!({ "error": message }))
    }
    fn status_text(&self) -> &'static str {
        match self.status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            413 => "Payload Too Large",
            _ => "OK",
        }
    }
}

/// The request router: owns the read-only compile context.
pub struct Router {
    pub ctx: Context,
}

impl Router {
    pub fn new(ctx: Context) -> Router {
        Router { ctx }
    }

    /// Route a request. Pure over `(method, path, body)` — the unit of testing.
    pub fn handle(&self, method: &str, path: &str, body: &[u8]) -> Response {
        // Strip any query string for routing.
        let route = path.split('?').next().unwrap_or(path);
        match (method, route) {
            ("GET", "/") => Response::html(INDEX_HTML),
            ("GET", "/api/examples") => Response::json(200, &examples_json()),
            ("POST", "/api/compile") => self.route_compile(body),
            ("POST", "/api/tokens") => self.route_tokens(body),
            ("GET", _) | ("POST", _) => Response::error(404, "not found"),
            _ => Response::error(405, "method not allowed"),
        }
    }

    fn route_compile(&self, body: &[u8]) -> Response {
        if body.len() > MAX_BODY {
            return Response::error(413, "request body too large (max 1 MiB)");
        }
        let value: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => return Response::error(400, &format!("invalid JSON: {e}")),
        };
        let files = match parse_files(&value) {
            Ok(f) => f,
            Err(msg) => return Response::error(400, &msg),
        };
        if files.is_empty() {
            return Response::error(400, "`files` must contain at least one file");
        }
        // Files are written into one flat scratch dir keyed by basename, so two
        // inputs that reduce to the same flat name would clobber each other.
        // Reject the request instead of silently dropping a file.
        if let Some(name) = duplicate_sanitized_name(&files) {
            return Response::error(
                400,
                &format!("duplicate file name after sanitisation: `{name}`"),
            );
        }
        Response::json(200, &compile(&self.ctx, &files))
    }

    fn route_tokens(&self, body: &[u8]) -> Response {
        if body.len() > MAX_BODY {
            return Response::error(413, "request body too large (max 1 MiB)");
        }
        let value: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => return Response::error(400, &format!("invalid JSON: {e}")),
        };
        let content = value.get("content").and_then(|v| v.as_str());
        match content {
            Some(c) => Response::json(200, &tokens(c)),
            None => Response::error(400, "`content` (string) is required"),
        }
    }
}

/// Parse the `{ "files": [{ "name", "content" }] }` request body.
fn parse_files(value: &Value) -> Result<Vec<InputFile>, String> {
    let arr = value
        .get("files")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "`files` (array) is required".to_string())?;
    let mut out = Vec::new();
    for (i, f) in arr.iter().enumerate() {
        let name = f
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("files[{i}].name (string) is required"))?;
        let content = f
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("files[{i}].content (string) is required"))?;
        out.push(InputFile {
            name: name.to_string(),
            content: content.to_string(),
        });
    }
    Ok(out)
}

/// Bind, print the URL, and serve forever (thread-per-connection).
pub fn serve(ctx: Context, host: &str, port: u16) -> std::io::Result<()> {
    let listener = TcpListener::bind((host, port))?;
    let addr = listener.local_addr()?;
    println!("Flint playground listening on http://{addr}/");
    println!("  (open that URL in a browser; Ctrl-C to stop)");

    let router = Arc::new(Router::new(ctx));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let router = Arc::clone(&router);
                std::thread::spawn(move || {
                    if let Err(e) = handle_connection(&router, stream) {
                        eprintln!("connection error: {e}");
                    }
                });
            }
            Err(e) => eprintln!("accept error: {e}"),
        }
    }
    Ok(())
}

/// Read one request off the socket, route it, and write the response.
fn handle_connection(router: &Router, stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
    let mut reader = BufReader::new(stream.try_clone()?);

    // --- Request line ---
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(()); // client closed
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();

    // --- Headers ---
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break; // end of headers
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }

    // --- Body (capped) ---
    let response = if content_length > MAX_BODY {
        // Do not read a huge body into memory; reject immediately.
        Response::error(413, "request body too large (max 1 MiB)")
    } else {
        let mut body = vec![0u8; content_length];
        if content_length > 0 {
            reader.read_exact(&mut body)?;
        }
        router.handle(&method, &path, &body)
    };

    write_response(stream, &response)
}

/// Build the HTTP response header block. Extracted from [`write_response`] so it
/// can be asserted in tests (e.g. that no CORS header is emitted). The UI is
/// served same-origin from this server, so no `Access-Control-Allow-Origin` is
/// sent.
fn response_header(response: &Response) -> String {
    format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.status,
        response.status_text(),
        response.content_type,
        response.body.len(),
    )
}

fn write_response(mut stream: TcpStream, response: &Response) -> std::io::Result<()> {
    stream.write_all(response_header(response).as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_router() -> Router {
        // The duplicate-name check runs before any compile, so the std root and
        // config path need not exist; `Context::new` falls back to a minimal
        // in-memory config when the config file is absent.
        let ctx = Context::new(
            PathBuf::from("/nonexistent-std-root"),
            std::path::Path::new("/nonexistent-flint.json"),
        );
        Router::new(ctx)
    }

    #[test]
    fn duplicate_file_names_are_rejected() {
        let router = test_router();
        let body = br#"{"files":[
            {"name":"a/Main.flint","content":"module A.Main\n"},
            {"name":"b/Main.flint","content":"module B.Main\n"}
        ]}"#;
        let resp = router.handle("POST", "/api/compile", body);
        assert_eq!(resp.status, 400);
        let value: Value = serde_json::from_slice(&resp.body).unwrap();
        let err = value.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            err.contains("Main.flint"),
            "error should name the colliding file, got: {err}"
        );
    }

    #[test]
    fn response_header_has_no_cors_header() {
        let header = response_header(&Response::error(400, "nope"));
        assert!(
            !header
                .to_ascii_lowercase()
                .contains("access-control-allow-origin"),
            "no CORS header should be emitted (same-origin UI); got:\n{header}"
        );
    }
}
