//! Zero-dependency HTTP/1.1 host test server backed by the real `folio_android`
//! router, CSP builder, MIME resolver, path sanitizer, and one-time token vault.
//!
//! Enables Playwright/Chromium end-to-end tests against the real Rust engine
//! serving the Folio web repository + `android/bridge/`.

#[cfg(target_os = "android")]
fn main() {}

#[cfg(not(target_os = "android"))]
fn main() {
    host_server::run();
}

#[cfg(not(target_os = "android"))]
mod host_server {
    use std::fs::File;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock};
    use std::thread;

    use folio_android::assets::DirAssetSource;
    use folio_android::path::APP_ORIGIN;
    use folio_android::router::{handle_request, HttpResponse};
    use folio_android::vault::TokenVault;
    use serde::Deserialize;

    struct ServerState {
        assets: DirAssetSource,
        cached_csp: OnceLock<String>,
        vault: TokenVault,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RegisterRequest {
        path: String,
        #[serde(default)]
        display_name: String,
        #[serde(default)]
        relative_path: String,
    }

    pub fn run() {
        let mut port: u16 = 8765;
        let mut web_root = PathBuf::from("../..");
        let mut bridge_dir: Option<PathBuf> = None;

        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--port" => {
                    if let Some(val) = args.next() {
                        port = val.parse().expect("invalid --port");
                    }
                }
                "--web-root" => {
                    if let Some(val) = args.next() {
                        web_root = PathBuf::from(val);
                    }
                }
                "--bridge-dir" => {
                    if let Some(val) = args.next() {
                        bridge_dir = Some(PathBuf::from(val));
                    }
                }
                "--help" | "-h" => {
                    println!(
                        "Usage: folio-test-server [--port 8765] [--web-root ../..] [--bridge-dir ../bridge]"
                    );
                    return;
                }
                other => {
                    eprintln!("Unknown argument: {other}");
                    std::process::exit(2);
                }
            }
        }

        let assets = DirAssetSource::with_bridge_dir(&web_root, bridge_dir.as_deref())
            .expect("failed to open web/bridge directories");

        let state = Arc::new(ServerState {
            assets,
            cached_csp: OnceLock::new(),
            vault: TokenVault::new(),
        });

        let listener =
            TcpListener::bind(("127.0.0.1", port)).expect("failed to bind 127.0.0.1");
        let addr = listener.local_addr().expect("local_addr");
        println!("LISTENING http://{addr}");
        let _ = std::io::stdout().flush();

        for stream in listener.incoming().flatten() {
            let st = Arc::clone(&state);
            thread::spawn(move || {
                let _ = handle_connection(stream, &st);
            });
        }
    }

    fn handle_connection(mut stream: TcpStream, state: &ServerState) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut req_line = String::new();
        if reader.read_line(&mut req_line)? == 0 {
            return Ok(());
        }
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("/");

        let mut content_length: usize = 0;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line)?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
        }

        // Localhost test helper: register a file path in the real TokenVault.
        if method.eq_ignore_ascii_case("POST") && target == "/__test/register-file" {
            let cap = content_length.min(1024 * 1024);
            let mut body = vec![0u8; cap];
            if cap > 0 {
                reader.read_exact(&mut body)?;
            }
            let resp = match serde_json::from_slice::<RegisterRequest>(&body) {
                Ok(req) => match state
                    .vault
                    .register(req.path, req.display_name, req.relative_path)
                {
                    Ok(token) => {
                        let json = serde_json::json!({
                            "token": token,
                            "url": format!("/.open/{token}"),
                        })
                        .to_string();
                        HttpResponse {
                            status: 200,
                            mime: "application/json".to_string(),
                            encoding: Some("utf-8".to_string()),
                            headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
                            body: json.into_bytes(),
                        }
                    }
                    Err(e) => HttpResponse {
                        status: 400,
                        mime: "text/plain".to_string(),
                        encoding: Some("utf-8".to_string()),
                        headers: vec![],
                        body: e.into_bytes(),
                    },
                },
                Err(e) => HttpResponse {
                    status: 400,
                    mime: "text/plain".to_string(),
                    encoding: Some("utf-8".to_string()),
                    headers: vec![],
                    body: format!("invalid json: {e}").into_bytes(),
                },
            };
            return write_response(&mut stream, &resp);
        }

        // Real single-use `/.open/<token>` handoff via TokenVault.
        if (method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD"))
            && target.starts_with("/.open/")
        {
            let token = target
                .strip_prefix("/.open/")
                .unwrap_or("")
                .split(['?', '#'])
                .next()
                .unwrap_or("");
            if let Some(entry) = state.vault.consume(token) {
                if let Ok(mut f) = File::open(&entry.file_path) {
                    let mut data = Vec::new();
                    if f.read_to_end(&mut data).is_ok() {
                        let is_head = method.eq_ignore_ascii_case("HEAD");
                        let resp = HttpResponse {
                            status: 200,
                            mime: "application/octet-stream".to_string(),
                            encoding: None,
                            headers: vec![
                                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
                                ("Cache-Control".to_string(), "no-store".to_string()),
                            ],
                            body: if is_head { Vec::new() } else { data },
                        };
                        return write_response(&mut stream, &resp);
                    }
                }
            }
            // Fall through to router, which returns 404 for unknown/replayed `/.open/*`.
        }

        let synthetic_url = format!("{APP_ORIGIN}{target}");
        let resp = handle_request(&state.assets, method, &synthetic_url, &state.cached_csp);
        write_response(&mut stream, &resp)
    }

    fn write_response(stream: &mut TcpStream, resp: &HttpResponse) -> std::io::Result<()> {
        let reason = match resp.status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            _ => "Error",
        };
        let content_type = match resp.encoding {
            Some(ref enc) if !enc.is_empty() => format!("{}; charset={enc}", resp.mime),
            _ => resp.mime.clone(),
        };

        let mut head = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
            resp.status,
            resp.body.len()
        );
        for (k, v) in &resp.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");

        stream.write_all(head.as_bytes())?;
        if !resp.body.is_empty() {
            stream.write_all(&resp.body)?;
        }
        stream.flush()
    }
}
