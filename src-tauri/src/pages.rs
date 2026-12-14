//! HTML docs as live pages in the side panel (`docs.rs` has the rest of what
//! a doc is). A page runs its own scripts, so it is kept away from the app:
//! the panel shows it in a sandboxed frame, and the frame loads it from here,
//! a small server on 127.0.0.1 and a port picked by the system.
//!
//! Why a server and not one of the app's own URL schemes: Tauri counts every
//! scheme an app registers as the app itself, so a frame loaded from one may
//! run the app's commands once it holds the window's key, and on Windows
//! every frame is handed that key. A page from `http://127.0.0.1` is an
//! outside website to Tauri, and those are refused every command (no
//! capability names one), key or not.
//!
//! Each folder a page is opened from gets a random token; the page and the
//! files beside or under it are reached at `/<token>/<path>`. Hidden files
//! and anything a link leads out of the folder to are refused. A page can
//! load its folder's scripts, styles, fonts and pictures, but can't read
//! other files there (no CORS header for them), the same as a page opened
//! from disk in a browser. Every HTML file served gets `page_helper.js` as
//! its first script: the frame's side of find, comments and keys.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// The frame's side of the panel's find, comments and keys.
const HELPER: &str = include_str!("page_helper.js");

/// The biggest file served: a page's pictures and fonts, not its videos.
const MAX_FILE: u64 = 32 * 1024 * 1024;
/// The biggest request body read and thrown away (a form posting to its page).
const MAX_BODY: usize = 64 * 1024;

/// What the frame may do. Never `allow-same-origin` (the page would stop
/// being a stranger to its own server) or `allow-top-navigation` (it could
/// replace the app's window). Sent with each page too, so one opened outside
/// the frame is held to the same.
pub const SANDBOX: &str = "allow-scripts allow-forms";

#[derive(Default)]
struct Roots {
    folders: HashMap<String, PathBuf>,
    tokens: HashMap<PathBuf, String>,
}

struct Server {
    port: u16,
    roots: Mutex<Roots>,
}

impl Server {
    /// The token `folder` is served under, the same one each time.
    fn token_for(&self, folder: &Path) -> String {
        let mut roots = self.roots.lock().unwrap();
        if let Some(token) = roots.tokens.get(folder) {
            return token.clone();
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        roots.tokens.insert(folder.to_path_buf(), token.clone());
        roots.folders.insert(token.clone(), folder.to_path_buf());
        token
    }
}

static SERVER: OnceLock<Result<Arc<Server>, String>> = OnceLock::new();

fn server() -> Result<Arc<Server>, String> {
    SERVER
        .get_or_init(|| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            let server = Arc::new(Server { port, roots: Mutex::default() });
            let serving = server.clone();
            tauri::async_runtime::spawn(async move {
                let Ok(listener) = TcpListener::from_std(listener) else {
                    crate::log_warn!("pages", "the page server couldn't start");
                    return;
                };
                while let Ok((stream, _)) = listener.accept().await {
                    let server = serving.clone();
                    tokio::spawn(async move {
                        let _ = serve(server, stream).await;
                    });
                }
            });
            Ok(server)
        })
        .clone()
}

/// The address the panel's frame loads an HTML file from. Only an absolute
/// path to an HTML file that is there.
pub fn open(path: &Path) -> Result<String, String> {
    let server = server()?;
    address(&server, path)
}

fn address(server: &Server, path: &Path) -> Result<String, String> {
    if !path.is_absolute() || !crate::docs::is_page(path) {
        return Err("Only HTML files show as pages.".into());
    }
    let file = fs::canonicalize(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "That file doesn't exist.".to_string(),
        _ => e.to_string(),
    })?;
    if !file.is_file() {
        return Err("That isn't a file.".into());
    }
    let (Some(folder), Some(name)) = (file.parent(), file.file_name().and_then(|n| n.to_str())) else {
        return Err("That isn't a file.".into());
    };
    if name.starts_with('.') {
        return Err("Hidden files don't show as pages.".into());
    }
    Ok(format!("http://127.0.0.1:{}/{}/{}", server.port, server.token_for(folder), encode(name)))
}

/// A file name as one piece of a URL's path.
fn encode(name: &str) -> String {
    let mut out = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A URL path's `%xx` turned back into text. `None` if it isn't UTF-8.
fn decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| path.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The file under `root` a URL's path names. `None` for hidden files and
/// folders, for a way out of the folder (`..`, or a link leading out), and
/// for what isn't a file.
fn resolve(root: &Path, rest: &str) -> Option<PathBuf> {
    let rest = decode(rest)?;
    let mut file = root.to_path_buf();
    for part in rest.split('/') {
        if part.is_empty() || part.starts_with('.') || part.contains(['\\', ':', '\0']) {
            return None;
        }
        file.push(part);
    }
    let file = fs::canonicalize(file).ok()?;
    // Where a link led is held to the same rules as the path asked for.
    let inside = file.strip_prefix(root).ok()?;
    if inside.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
        return None;
    }
    file.is_file().then_some(file)
}

/// What kind of file a name says it is, and whether a page may read it from
/// script (module scripts and fonts are only loaded when it may).
fn kind(file: &Path) -> (&'static str, bool) {
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => ("text/html; charset=utf-8", false),
        "css" => ("text/css; charset=utf-8", true),
        "js" | "mjs" => ("text/javascript; charset=utf-8", true),
        "svg" => ("image/svg+xml", true),
        "png" => ("image/png", true),
        "jpg" | "jpeg" => ("image/jpeg", true),
        "gif" => ("image/gif", true),
        "webp" => ("image/webp", true),
        "avif" => ("image/avif", true),
        "ico" => ("image/x-icon", true),
        "woff" => ("font/woff", true),
        "woff2" => ("font/woff2", true),
        "ttf" => ("font/ttf", true),
        "otf" => ("font/otf", true),
        "json" | "map" => ("application/json", false),
        "txt" => ("text/plain; charset=utf-8", false),
        "mp4" => ("video/mp4", false),
        "webm" => ("video/webm", false),
        "mp3" => ("audio/mpeg", false),
        "wav" => ("audio/wav", false),
        _ => ("application/octet-stream", false),
    }
}

/// A page with the helper as its first script: right after `<head>` if the
/// page has one, else after its doctype (a script ahead of that would change
/// how the page is laid out), else at the very start.
fn with_helper(page: &[u8]) -> Vec<u8> {
    // ASCII only, so places in `lower` are places in `page`.
    let lower = page.to_ascii_lowercase();
    let find = |what: &[u8], from: usize| lower[from..].windows(what.len()).position(|w| w == what).map(|at| at + from);
    let tag_end = |at: usize| find(b">", at).map(|end| end + 1);
    let mut head = None;
    let mut from = 0;
    while let Some(at) = find(b"<head", from) {
        from = at + 5;
        // `<header>` is some other tag.
        if matches!(lower.get(from), Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')) {
            head = tag_end(at);
            break;
        }
    }
    let at = head.or_else(|| find(b"<!doctype", 0).and_then(tag_end)).unwrap_or(0);
    let mut out = Vec::with_capacity(page.len() + HELPER.len() + 32);
    out.extend_from_slice(&page[..at]);
    out.extend_from_slice(b"<script>");
    out.extend_from_slice(HELPER.as_bytes());
    out.extend_from_slice(b"</script>");
    out.extend_from_slice(&page[at..]);
    out
}

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn empty(status: u16) -> Self {
        Reply { status, headers: Vec::new(), body: Vec::new() }
    }
}

/// Answers one request: a file from a folder a page was opened in.
fn answer(server: &Server, method: &str, target: &str, host: &str) -> Reply {
    if method != "GET" && method != "HEAD" {
        return Reply::empty(405);
    }
    // Another site's name pointed at this port is not this server.
    if host != format!("127.0.0.1:{}", server.port) {
        return Reply::empty(403);
    }
    let path = target.split(['?', '#']).next().unwrap_or_default();
    let Some((token, rest)) = path.strip_prefix('/').and_then(|p| p.split_once('/')) else {
        return Reply::empty(404);
    };
    let Some(root) = server.roots.lock().unwrap().folders.get(token).cloned() else {
        return Reply::empty(404);
    };
    let Some(file) = resolve(&root, rest) else {
        return Reply::empty(404);
    };
    let Ok(open) = fs::File::open(&file) else {
        return Reply::empty(404);
    };
    let mut body = Vec::new();
    if open.take(MAX_FILE + 1).read_to_end(&mut body).is_err() {
        return Reply::empty(404);
    }
    if body.len() as u64 > MAX_FILE {
        return Reply::empty(413);
    }
    let (kind, readable) = kind(&file);
    let mut headers = vec![("Content-Type", kind.to_string())];
    if readable {
        headers.push(("Access-Control-Allow-Origin", "*".to_string()));
    }
    if kind.starts_with("text/html") {
        headers.push(("Content-Security-Policy", format!("sandbox {SANDBOX}")));
        body = with_helper(&body);
    }
    Reply { status: 200, headers, body }
}

/// One connection: requests one after another, kept open between them.
async fn serve(server: Arc<Server>, stream: TcpStream) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let target = parts.next().unwrap_or_default().to_string();
        let mut host = String::new();
        let mut length = 0usize;
        let mut close = false;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).await? == 0 {
                return Ok(());
            }
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                let value = value.trim();
                match name.trim().to_ascii_lowercase().as_str() {
                    "host" => host = value.to_string(),
                    "content-length" => length = value.parse().unwrap_or(0),
                    "connection" => close = value.eq_ignore_ascii_case("close"),
                    _ => {}
                }
            }
        }
        if length > MAX_BODY {
            send(&mut write, &method, Reply::empty(413)).await?;
            return Ok(());
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await?;

        let reply = {
            let server = server.clone();
            let method = method.clone();
            tokio::task::spawn_blocking(move || answer(&server, &method, &target, &host))
                .await
                .unwrap_or_else(|_| Reply::empty(500))
        };
        send(&mut write, &method, reply).await?;
        if close {
            return Ok(());
        }
    }
}

async fn send(write: &mut tokio::net::tcp::OwnedWriteHalf, method: &str, reply: Reply) -> std::io::Result<()> {
    let reason = match reply.status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    };
    // Never kept by the frame: the file is read again each time it is shown.
    // No address of a page is told to the sites it loads things from.
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    write.write_all(head.as_bytes()).await?;
    if method != "HEAD" {
        write.write_all(&reply.body).await?;
    }
    write.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tilde-pages-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    fn quiet() -> Server {
        Server { port: 4321, roots: Mutex::default() }
    }

    const HOST: &str = "127.0.0.1:4321";

    fn header<'a>(reply: &'a Reply, name: &str) -> Option<&'a str> {
        reply.headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    /// The path part of a page's address.
    fn path_of(url: &str) -> &str {
        url.strip_prefix("http://127.0.0.1:4321").unwrap()
    }

    #[test]
    fn a_page_is_served_with_the_helper_and_held_to_the_sandbox() {
        let dir = folder("serve");
        let page = dir.join("my page.html");
        fs::write(&page, "<!doctype html><html><head><title>x</title></head><body>hi</body></html>").unwrap();
        let server = quiet();
        let url = address(&server, &page).unwrap();
        assert!(url.ends_with("/my%20page.html"), "{url}");
        assert_eq!(address(&server, &page).unwrap(), url, "one address for a page, each time");

        let reply = answer(&server, "GET", path_of(&url), HOST);
        assert_eq!(reply.status, 200);
        assert_eq!(header(&reply, "Content-Type"), Some("text/html; charset=utf-8"));
        assert_eq!(header(&reply, "Content-Security-Policy"), Some("sandbox allow-scripts allow-forms"));
        assert_eq!(header(&reply, "Access-Control-Allow-Origin"), None, "a page's script can't read another page");
        let body = String::from_utf8(reply.body).unwrap();
        assert!(body.starts_with("<!doctype html><html><head><script>"));
        assert!(body.ends_with("</script><title>x</title></head><body>hi</body></html>"));

        // A query (a form sent to its own page) names the same file.
        assert_eq!(answer(&server, "GET", &format!("{}?r=2", path_of(&url)), HOST).status, 200);
        assert_eq!(answer(&server, "POST", path_of(&url), HOST).status, 405);
        assert_eq!(answer(&server, "GET", path_of(&url), "evil.example:4321").status, 403);
        assert_eq!(answer(&server, "GET", "/nope/my%20page.html", HOST).status, 404);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_html_files_that_are_there_get_an_address() {
        let dir = folder("address");
        let server = quiet();
        fs::write(dir.join("notes.md"), "# x").unwrap();
        fs::write(dir.join(".secret.html"), "x").unwrap();
        fs::create_dir_all(dir.join("folder.html")).unwrap();
        assert!(address(&server, &dir.join("notes.md")).is_err());
        assert!(address(&server, &dir.join("missing.html")).is_err());
        assert!(address(&server, &dir.join(".secret.html")).is_err());
        assert!(address(&server, &dir.join("folder.html")).is_err());
        assert!(address(&server, Path::new("page.html")).is_err(), "relative paths are refused");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_page_reaches_its_own_folder_and_nothing_else() {
        let outer = folder("reach");
        let dir = outer.join("site");
        fs::create_dir_all(dir.join("css")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        let page = dir.join("index.html");
        fs::write(&page, "<p>hi</p>").unwrap();
        fs::write(dir.join("css/look.css"), "p{}").unwrap();
        fs::write(dir.join("data.json"), "{}").unwrap();
        fs::write(dir.join(".env"), "KEY=1").unwrap();
        fs::write(dir.join(".git/config"), "x").unwrap();
        fs::write(outer.join("secret.txt"), "no").unwrap();
        let server = quiet();
        let url = address(&server, &page).unwrap();
        let base = path_of(&url).strip_suffix("index.html").unwrap().to_string();
        let get = |rest: &str| answer(&server, "GET", &format!("{base}{rest}"), HOST);

        let css = get("css/look.css");
        assert_eq!((css.status, header(&css, "Content-Type")), (200, Some("text/css; charset=utf-8")));
        assert_eq!(header(&css, "Access-Control-Allow-Origin"), Some("*"), "fonts and module scripts need it");
        assert_eq!(css.body, b"p{}", "only pages get the helper");
        let data = get("data.json");
        assert_eq!(data.status, 200);
        assert_eq!(header(&data, "Access-Control-Allow-Origin"), None, "not read from script");

        for refused in [".env", ".git/config", "../secret.txt", "%2e%2e/secret.txt", "css/../../secret.txt", "css", "", "css//look.css", "missing.css"] {
            assert_eq!(get(refused).status, 404, "{refused}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outer.join("secret.txt"), dir.join("link.txt")).unwrap();
            std::os::unix::fs::symlink(dir.join(".env"), dir.join("env.txt")).unwrap();
            std::os::unix::fs::symlink(dir.join("data.json"), dir.join("same.json")).unwrap();
            assert_eq!(get("link.txt").status, 404, "a link out of the folder");
            assert_eq!(get("env.txt").status, 404, "a link to a hidden file");
            assert_eq!(get("same.json").status, 200, "a link that stays inside");
        }
        fs::remove_dir_all(&outer).unwrap();
    }

    #[test]
    fn the_helper_goes_first_without_changing_how_the_page_is_read() {
        let script = format!("<script>{HELPER}</script>");
        let page = |text: &str| String::from_utf8(with_helper(text.as_bytes())).unwrap();
        assert_eq!(page("<!DOCTYPE html>\n<HTML><HEAD lang=en>\n<meta>"), format!("<!DOCTYPE html>\n<HTML><HEAD lang=en>{script}\n<meta>"));
        assert_eq!(page("<!doctype html><header>x</header>"), format!("<!doctype html>{script}<header>x</header>"), "no head: after the doctype");
        assert_eq!(page("<p>hi</p>"), format!("{script}<p>hi</p>"));
        assert_eq!(page(""), script);
        assert!(!HELPER.to_ascii_lowercase().contains("</script"), "the helper would end its own tag");
    }

    #[test]
    fn paths_are_decoded_once() {
        assert_eq!(decode("my%20page.html").as_deref(), Some("my page.html"));
        assert_eq!(decode("100%.html").as_deref(), Some("100%.html"));
        assert_eq!(decode("%252e").as_deref(), Some("%2e"));
        assert_eq!(decode("%ff"), None);
        assert_eq!(decode(&encode("a b/ü.html")).as_deref(), Some("a b/ü.html"));
    }

    #[tokio::test]
    async fn pages_are_served_over_the_wire() {
        let dir = folder("wire");
        let page = dir.join("index.html");
        fs::write(&page, "<p>hi</p>").unwrap();
        let url = open(&page).unwrap();
        let rest = url.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();

        let mut stream = TcpStream::connect(host).await.unwrap();
        let ask = format!("HEAD /{path} HTTP/1.1\r\nHost: {host}\r\n\r\nGET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(ask.as_bytes()).await.unwrap();
        let mut got = String::new();
        stream.read_to_string(&mut got).await.unwrap();
        assert_eq!(got.matches("HTTP/1.1 200 OK").count(), 2, "{got}");
        assert!(got.contains("Cache-Control: no-store") && got.contains("Referrer-Policy: no-referrer"));
        assert_eq!(got.matches("<p>hi</p>").count(), 1, "a HEAD has no body");
        fs::remove_dir_all(&dir).unwrap();
    }
}
