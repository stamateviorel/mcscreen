//! Optional web interface (`mcscreen --web on`).
//!
//! A small HTTPS server that shows the screen sessions in a browser: a
//! terminal (xterm.js) per session, session tabs and touch keys. It is off
//! until enabled, asks for a password, and runs as a systemd user service.
//!
//! Each terminal in the browser is a WebSocket; behind it `screen -d -r`
//! runs in a hidden terminal, exactly as when the menu opens a session.

use std::{
    collections::HashMap,
    env, fs,
    io::{self, BufRead, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    os::{
        fd::AsRawFd,
        unix::fs::{OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hmac::{Hmac, Mac};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::{
    embed, list_sessions, output_within, screen_query, screen_x, session_tabs, setup, valid_name,
    COMMAND_LIMIT, MAX_NAME_LEN,
};

const DEFAULT_PORT: u16 = 8022;
const UNIT: &str = "mcscreen-web.service";
const PBKDF2_ROUNDS: u32 = 120_000;
/// How long a login lasts.
const LOGIN_SECONDS: u64 = 30 * 24 * 3600;
const MAX_CONNECTIONS: usize = 64;

// ───────────────────────────── bundled web app ─────────────────────────────

const ASSETS: [(&str, &str, &[u8]); 7] = [
    ("/", "text/html; charset=utf-8", include_bytes!("../web/index.html")),
    ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../web/app.js")),
    ("/app.css", "text/css; charset=utf-8", include_bytes!("../web/app.css")),
    ("/sw.js", "text/javascript; charset=utf-8", include_bytes!("../web/sw.js")),
    ("/vendor/xterm.js", "text/javascript; charset=utf-8", include_bytes!("../web/vendor/xterm.js")),
    ("/vendor/xterm.css", "text/css; charset=utf-8", include_bytes!("../web/vendor/xterm.css")),
    (
        "/vendor/addon-fit.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/vendor/addon-fit.js"),
    ),
];

// ───────────────────────────── name, colour, icon ─────────────────────────────

/// Colours a server can have (icon, highlights), so that several servers
/// installed as apps on one phone can be told apart.
const COLOURS: [(&str, [u8; 3]); 8] = [
    ("cyan", [0x2e, 0xc4, 0xc4]),
    ("green", [0x5f, 0xd0, 0x68]),
    ("orange", [0xff, 0x9f, 0x43]),
    ("magenta", [0xd7, 0x7b, 0xff]),
    ("yellow", [0xf4, 0xd0, 0x3f]),
    ("red", [0xff, 0x6b, 0x6b]),
    ("blue", [0x5a, 0xa9, 0xff]),
    ("white", [0xe6, 0xe6, 0xe6]),
];

impl WebConfig {
    /// The name shown as the app's name: the chosen one, else the host name.
    fn app_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let host = hostname();
        if host.is_empty() { "mcscreen".into() } else { host }
    }

    /// The chosen colour, else one picked from the name (so two servers
    /// usually differ without anybody choosing).
    fn colour(&self) -> (&'static str, [u8; 3]) {
        if let Some(c) = COLOURS.iter().find(|(n, _)| *n == self.color) {
            return *c;
        }
        let sum = self.app_name().bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b.into()));
        COLOURS[sum as usize % COLOURS.len()]
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// The app icon (">_" in the server's colour on black) as a PNG: two colours,
/// one bit per pixel, stored without compression.
fn icon_png(size: u32, rgb: [u8; 3]) -> Vec<u8> {
    let u = size as f32 / 16.0;
    // The same shapes at every size: a ">" made of steps, then "_".
    let mut rects: Vec<(f32, f32, f32, f32)> = [(4, 5), (5, 6), (6, 7), (7, 8), (6, 9), (5, 10), (4, 11)]
        .iter()
        .map(|&(x, y)| (x as f32, y as f32, x as f32 + 1.4, y as f32 + 1.0))
        .collect();
    rects.push((8.6, 10.6, 12.0, 11.6));
    let stride = (size as usize).div_ceil(8);
    let mut raw = vec![0u8; (stride + 1) * size as usize]; // each row: filter byte + bits
    for (x0, y0, x1, y1) in rects {
        for y in (y0 * u) as usize..(y1 * u) as usize {
            for x in (x0 * u) as usize..(x1 * u) as usize {
                raw[y * (stride + 1) + 1 + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    // zlib stream of "stored" blocks.
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        z.push(u8::from(blocks.peek().is_none()));
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&size.to_be_bytes());
    header.extend_from_slice(&size.to_be_bytes());
    header.extend_from_slice(&[1, 3, 0, 0, 0]); // 1 bit, palette
    chunk(b"IHDR", &header);
    chunk(b"PLTE", &[0, 0, 0, rgb[0], rgb[1], rgb[2]]);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    png
}

// ───────────────────────────── settings ─────────────────────────────

/// `~/.config/mcscreen/web`: written by `mcscreen --web on`.
#[derive(Clone, Default)]
struct WebConfig {
    port: u16,
    bind: String,
    tls: bool,
    /// "pbkdf2-sha256$rounds$salt$hash" (hex).
    password: String,
    /// Key that signs login cookies (hex).
    secret: String,
    /// App name shown on the phone ("" = the host name).
    name: String,
    /// One of COLOURS ("" = picked from the name).
    color: String,
    /// Where uploaded files go: "" = ~/uploads, "off" = no uploads, else a folder.
    uploads: String,
}

fn dir() -> PathBuf {
    setup::config_path().parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

fn web_path() -> PathBuf {
    dir().join("web")
}

fn cert_path() -> PathBuf {
    dir().join("web-cert.pem")
}

fn key_path() -> PathBuf {
    dir().join("web-key.pem")
}

fn load_config() -> WebConfig {
    let mut c = WebConfig { port: DEFAULT_PORT, bind: "0.0.0.0".into(), tls: true, ..Default::default() };
    for line in fs::read_to_string(web_path()).unwrap_or_default().lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "port" => c.port = v.parse().unwrap_or(DEFAULT_PORT),
            "bind" => c.bind = v.to_string(),
            "tls" => c.tls = v != "off",
            "password" => c.password = v.to_string(),
            "secret" => c.secret = v.to_string(),
            "name" => c.name = v.to_string(),
            "color" => c.color = v.to_string(),
            "uploads" => c.uploads = v.to_string(),
            _ => {}
        }
    }
    c
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(data)
}

fn save_config(c: &WebConfig) -> io::Result<()> {
    let text = format!(
        "# mcscreen web interface. Managed by `mcscreen --web ...`.\n\
         port = {}\nbind = {}\ntls = {}\npassword = {}\nsecret = {}\nname = {}\ncolor = {}\nuploads = {}\n",
        c.port,
        c.bind,
        if c.tls { "on" } else { "off" },
        c.password,
        c.secret,
        c.name,
        c.color,
        c.uploads
    );
    write_private(&web_path(), text.as_bytes())
}

// ───────────────────────────── small helpers ─────────────────────────────

fn random_bytes(n: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; n];
    fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf)
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Compare without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn hash_password(password: &str) -> io::Result<String> {
    let salt = random_bytes(16)?;
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, PBKDF2_ROUNDS, &mut out);
    Ok(format!("pbkdf2-sha256${PBKDF2_ROUNDS}${}${}", hex(&salt), hex(&out)))
}

fn check_password(stored: &str, password: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    let [_, rounds, salt, hash] = parts[..] else { return false };
    let (Ok(rounds), Some(salt), Some(hash)) = (rounds.parse::<u32>(), unhex(salt), unhex(hash))
    else {
        return false;
    };
    let mut out = vec![0u8; hash.len()];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, rounds, &mut out);
    same(&out, &hash)
}

fn sign(secret: &[u8], text: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("any key length works");
    mac.update(text.as_bytes());
    hex(&mac.finalize().into_bytes())
}

/// Login cookie value: "<expiry>.<signature>".
fn make_token(secret: &[u8]) -> String {
    let expiry = (now() + LOGIN_SECONDS).to_string();
    format!("{expiry}.{}", sign(secret, &expiry))
}

fn token_valid(secret: &[u8], token: &str) -> bool {
    let Some((expiry, sig)) = token.split_once('.') else { return false };
    expiry.parse::<u64>().is_ok_and(|e| e > now()) && same(sign(secret, expiry).as_bytes(), sig.as_bytes())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The string value of `"key": "..."` in a small flat JSON object.
fn json_str(body: &str, key: &str) -> Option<String> {
    let start = body.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = body[start..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    loop {
        match chars.next()? {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'u' => {
                    let code: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
                }
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ───────────────────────────── connections ─────────────────────────────

enum Conn {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ServerConnection, TcpStream>>),
}

impl Conn {
    fn sock(&self) -> &TcpStream {
        match self {
            Conn::Plain(s) => s,
            Conn::Tls(t) => &t.sock,
        }
    }

    /// Decrypted data that is already waiting (nothing is read from the network).
    fn drain_ready(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let Conn::Tls(t) = self else { return Ok(false) };
        let mut tmp = [0u8; 8192];
        loop {
            match t.conn.reader().read(&mut tmp) {
                Ok(0) => return Ok(true),
                Ok(n) => out.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e),
            }
        }
    }

    /// The socket is readable: take what is there. Returns true at end of stream.
    fn pump_in(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        match self {
            Conn::Plain(s) => {
                let mut tmp = [0u8; 8192];
                let n = s.read(&mut tmp)?;
                out.extend_from_slice(&tmp[..n]);
                Ok(n == 0)
            }
            Conn::Tls(t) => {
                if t.conn.read_tls(&mut t.sock)? == 0 {
                    return Ok(true);
                }
                t.conn.process_new_packets().map_err(io::Error::other)?;
                let eof = self.drain_ready(out)?;
                if let Conn::Tls(t) = self {
                    while t.conn.wants_write() {
                        t.conn.write_tls(&mut t.sock)?;
                    }
                }
                Ok(eof)
            }
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(t) => t.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(t) => t.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(t) => t.flush(),
        }
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    /// Content-Length. The body of an upload is not read with the request:
    /// it is checked first and then streamed to disk by [`upload`].
    length: u64,
}

impl Request {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map(String::as_str).unwrap_or("")
    }

    fn cookie(&self, name: &str) -> Option<&str> {
        self.header("cookie")
            .split(';')
            .find_map(|kv| kv.trim().split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v))
    }

    /// Browsers say where a request comes from; it must be this very site.
    /// (Stops other web pages from using the login of someone who is signed in.)
    fn same_origin(&self, need_origin: bool) -> bool {
        match self.headers.get("origin") {
            None => !need_origin,
            Some(origin) => origin
                .split_once("://")
                .is_some_and(|(_, host)| !host.is_empty() && host == self.header("host")),
        }
    }
}

/// Read one HTTP request. `buf` keeps bytes that arrived after it.
fn read_request(conn: &mut Conn, buf: &mut Vec<u8>) -> io::Result<Option<Request>> {
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 16384 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request too large"));
        }
        let n = conn.read(&mut tmp)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("").to_string();
    let target = first.next().unwrap_or("");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length: u64 = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if method == "POST" && path == "/api/upload" {
        buf.drain(..head_end + 4);
        return Ok(Some(Request {
            method,
            path: path.to_string(),
            query: query.to_string(),
            headers,
            body: Vec::new(),
            length,
        }));
    }
    let length = length as usize;
    if length > 65536 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "body too large"));
    }
    let total = head_end + 4 + length;
    while buf.len() < total {
        let n = conn.read(&mut tmp)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[head_end + 4..total].to_vec();
    buf.drain(..total);
    Ok(Some(Request {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body,
        length: length as u64,
    }))
}

const SECURITY_HEADERS: &str = "X-Content-Type-Options: nosniff\r\n\
    X-Frame-Options: DENY\r\n\
    Referrer-Policy: no-referrer\r\n\
    Content-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; \
    connect-src 'self' ws: wss:; img-src 'self' data:; frame-ancestors 'none'\r\n";

fn respond(conn: &mut Conn, status: &str, ctype: &str, extra: &str, body: &[u8]) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
         Cache-Control: no-cache\r\n{SECURITY_HEADERS}{extra}\r\n",
        body.len()
    );
    conn.write_all(head.as_bytes())?;
    conn.write_all(body)?;
    conn.flush()
}

fn respond_json(conn: &mut Conn, status: &str, body: &str) -> io::Result<()> {
    respond(conn, status, "application/json", "", body.as_bytes())
}

// ───────────────────────────── server ─────────────────────────────

struct Server {
    cfg: WebConfig,
    secret: Vec<u8>,
    tls: Option<Arc<ServerConfig>>,
    /// App icons in this server's colour: 192 and 512 pixels.
    icons: [Vec<u8>; 2],
    /// Wrong passwords per address: (count, time of the first).
    fails: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    connections: AtomicUsize,
}

impl Server {
    fn authed(&self, req: &Request) -> bool {
        req.cookie("mcs").is_some_and(|t| token_valid(&self.secret, t))
    }

    fn cookie(&self, value: &str, max_age: u64) -> String {
        format!(
            "Set-Cookie: mcs={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Strict{}\r\n",
            if self.cfg.tls { "; Secure" } else { "" }
        )
    }

    /// False when this address has guessed wrong too often lately.
    fn may_try(&self, ip: IpAddr) -> bool {
        let mut fails = self.fails.lock().unwrap_or_else(|e| e.into_inner());
        fails.retain(|_, (_, since)| since.elapsed() < Duration::from_secs(300));
        fails.get(&ip).is_none_or(|(n, _)| *n < 5)
    }

    fn failed(&self, ip: IpAddr) {
        let mut fails = self.fails.lock().unwrap_or_else(|e| e.into_inner());
        fails.entry(ip).or_insert((0, Instant::now())).0 += 1;
    }
}

fn load_tls() -> Result<Arc<ServerConfig>, String> {
    let read = |p: PathBuf| fs::read(&p).map_err(|e| format!("cannot read {}: {e}", p.display()));
    let certs: Vec<_> = rustls_pemfile::certs(&mut &read(cert_path())?[..])
        .collect::<Result<_, _>>()
        .map_err(|e| format!("bad certificate: {e}"))?;
    let key = rustls_pemfile::private_key(&mut &read(key_path())?[..])
        .map_err(|e| format!("bad key: {e}"))?
        .ok_or("no private key in the key file")?;
    let cfg = ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(cfg))
}

/// `mcscreen --web run`: serve until killed.
fn run() -> i32 {
    let cfg = load_config();
    if cfg.password.is_empty() {
        eprintln!("mcscreen: the web interface has no password yet - run:  mcscreen --web on");
        return 1;
    }
    let Some(secret) = unhex(&cfg.secret).filter(|s| s.len() >= 16) else {
        eprintln!("mcscreen: {} is damaged - run:  mcscreen --web on", web_path().display());
        return 1;
    };
    let tls = if cfg.tls {
        match load_tls() {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("mcscreen: {e}\nCreate a new certificate with:  mcscreen --web cert");
                return 1;
            }
        }
    } else {
        None
    };
    // A service has no terminal type of its own; screen wants one.
    if env::var_os("TERM").is_none_or(|t| t.is_empty() || t == "dumb") {
        env::set_var("TERM", "xterm-256color");
    }
    env::remove_var("STY");
    let listener = match TcpListener::bind((cfg.bind.as_str(), cfg.port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("mcscreen: cannot listen on {}:{}: {e}", cfg.bind, cfg.port);
            return 1;
        }
    };
    println!(
        "mcscreen web interface listening on {}://{}:{}",
        if cfg.tls { "https" } else { "http" },
        cfg.bind,
        cfg.port
    );
    let rgb = cfg.colour().1;
    let server = Arc::new(Server {
        icons: [icon_png(192, rgb), icon_png(512, rgb)],
        cfg,
        secret,
        tls,
        fails: Mutex::new(HashMap::new()),
        connections: AtomicUsize::new(0),
    });
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if server.connections.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            continue; // dropped: too many at once
        }
        let server = server.clone();
        server.connections.fetch_add(1, Ordering::Relaxed);
        thread::spawn(move || {
            let _ = serve(&server, stream);
            server.connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
    0
}

fn serve(server: &Server, stream: TcpStream) -> io::Result<()> {
    let peer = stream.peer_addr()?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let _ = stream.set_nodelay(true);
    let mut conn = match &server.tls {
        Some(cfg) => {
            let tls = ServerConnection::new(cfg.clone()).map_err(io::Error::other)?;
            Conn::Tls(Box::new(StreamOwned::new(tls, stream)))
        }
        None => Conn::Plain(stream),
    };
    let mut buf = Vec::new();
    while let Some(req) = read_request(&mut conn, &mut buf)? {
        if req.path == "/ws" {
            return websocket(server, conn, req, buf);
        }
        if req.method == "POST" && req.path == "/api/upload" {
            if !upload(server, &mut conn, &req, &mut buf)? {
                break;
            }
            continue;
        }
        route(server, &mut conn, &req, peer)?;
        if req.header("connection").eq_ignore_ascii_case("close") {
            break;
        }
    }
    Ok(())
}

fn sessions_json() -> String {
    let list = list_sessions().unwrap_or_default();
    let items: Vec<String> = list
        .iter()
        .filter(|s| !s.status.contains("Dead"))
        .map(|s| {
            let tabs: Vec<String> =
                session_tabs(&s.pid).iter().map(|t| format!("\"{}\"", json_escape(t))).collect();
            format!(
                "{{\"id\":\"{}\",\"name\":\"{}\",\"attached\":{},\"tabs\":[{}]}}",
                json_escape(&s.id),
                json_escape(&s.name),
                s.status.contains("Attached"),
                tabs.join(",")
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// The id of an existing session, or None. Everything that is passed on to
/// `screen` goes through this, so only real session ids ever reach it.
fn known_session(id: &str) -> Option<String> {
    list_sessions().ok()?.into_iter().find(|s| s.id == id && !s.status.contains("Dead")).map(|s| s.id)
}

fn route(server: &Server, conn: &mut Conn, req: &Request, peer: SocketAddr) -> io::Result<()> {
    let body = String::from_utf8_lossy(&req.body).into_owned();
    let ok = |conn: &mut Conn| respond_json(conn, "200 OK", "{\"ok\":true}");
    let fail = |conn: &mut Conn, msg: &str| {
        respond_json(conn, "400 Bad Request", &format!("{{\"error\":\"{}\"}}", json_escape(msg)))
    };
    let colour = {
        let [r, g, b] = server.cfg.colour().1;
        format!("#{r:02x}{g:02x}{b:02x}")
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/icon-192.png") => respond(conn, "200 OK", "image/png", "", &server.icons[0]),
        ("GET", "/icon-512.png") => respond(conn, "200 OK", "image/png", "", &server.icons[1]),
        // Name and colour of this server (public: the sign-in page shows them).
        ("GET", "/api/info") => respond_json(
            conn,
            "200 OK",
            &format!(
                "{{\"name\":\"{}\",\"color\":\"{colour}\",\"version\":\"{}\"}}",
                json_escape(&server.cfg.app_name()),
                env!("CARGO_PKG_VERSION")
            ),
        ),
        ("GET", "/manifest.webmanifest") => {
            let name = json_escape(&server.cfg.app_name());
            let body = format!(
                "{{\"name\":\"{name}\",\"short_name\":\"{name}\",\
                 \"description\":\"GNU screen sessions on {name} (mcscreen)\",\
                 \"id\":\"/\",\"start_url\":\"/\",\"scope\":\"/\",\"display\":\"standalone\",\
                 \"orientation\":\"any\",\"background_color\":\"#000000\",\"theme_color\":\"#000000\",\
                 \"icons\":[\
                 {{\"src\":\"/icon-192.png\",\"sizes\":\"192x192\",\"type\":\"image/png\",\"purpose\":\"any\"}},\
                 {{\"src\":\"/icon-512.png\",\"sizes\":\"512x512\",\"type\":\"image/png\",\"purpose\":\"any\"}},\
                 {{\"src\":\"/icon-512.png\",\"sizes\":\"512x512\",\"type\":\"image/png\",\"purpose\":\"maskable\"}}]}}"
            );
            respond(conn, "200 OK", "application/manifest+json", "", body.as_bytes())
        }
        ("GET", path) if !path.starts_with("/api/") && path != "/cert" => {
            match ASSETS.iter().find(|(p, _, _)| *p == path) {
                Some((p, ctype, data)) if *p == "/sw.js" => {
                    // The cache name carries the version, so an update replaces the cache.
                    let text = String::from_utf8_lossy(data)
                        .replace("__VERSION__", env!("CARGO_PKG_VERSION"));
                    respond(conn, "200 OK", ctype, "", text.as_bytes())
                }
                Some((_, ctype, data)) => respond(conn, "200 OK", ctype, "", data),
                None => respond(conn, "404 Not Found", "text/plain", "", b"not found\n"),
            }
        }
        // The certificate is public; phones download it here to trust it.
        ("GET", "/cert") => match fs::read(ca_path()).or_else(|_| fs::read(cert_path())) {
            Ok(pem) if server.cfg.tls => respond(
                conn,
                "200 OK",
                "application/x-x509-ca-cert",
                "Content-Disposition: attachment; filename=\"mcscreen-ca.crt\"\r\n",
                &pem,
            ),
            _ => respond(conn, "404 Not Found", "text/plain", "", b"no certificate\n"),
        },
        ("POST", _) if !req.same_origin(false) => {
            respond_json(conn, "403 Forbidden", "{\"error\":\"wrong origin\"}")
        }
        ("POST", "/api/login") => {
            let ip = peer.ip();
            if !server.may_try(ip) {
                return respond_json(
                    conn,
                    "429 Too Many Requests",
                    "{\"error\":\"Too many wrong passwords. Wait five minutes.\"}",
                );
            }
            let password = json_str(&body, "password").unwrap_or_default();
            if check_password(&server.cfg.password, &password) {
                let cookie = server.cookie(&make_token(&server.secret), LOGIN_SECONDS);
                respond(conn, "200 OK", "application/json", &cookie, b"{\"ok\":true}")
            } else {
                server.failed(ip);
                thread::sleep(Duration::from_millis(600));
                respond_json(conn, "401 Unauthorized", "{\"error\":\"Wrong password\"}")
            }
        }
        ("POST", "/api/logout") => {
            respond(conn, "200 OK", "application/json", &server.cookie("", 0), b"{\"ok\":true}")
        }
        _ if !server.authed(req) => respond_json(conn, "401 Unauthorized", "{\"error\":\"login\"}"),
        ("GET", "/api/me") => respond_json(
            conn,
            "200 OK",
            &format!(
                "{{\"ok\":true,\"version\":\"{}\",\"upload\":{}}}",
                env!("CARGO_PKG_VERSION"),
                if server.cfg.upload_dir().is_some() { UPLOAD_MAX } else { 0 }
            ),
        ),
        ("GET", "/api/sessions") => respond_json(conn, "200 OK", &sessions_json()),
        // Commands from the shell history, newest first (for suggestions in the page).
        ("GET", "/api/history") => {
            let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
            let mut text = String::new();
            for file in [".zsh_history", ".bash_history"] {
                text.push_str(&read_tail(&home.join(file), HISTORY_BYTES));
                text.push('\n');
            }
            let items: Vec<String> =
                history_commands(&text).iter().map(|c| format!("\"{}\"", json_escape(c))).collect();
            respond_json(conn, "200 OK", &format!("[{}]", items.join(",")))
        }
        ("POST", "/api/new") => {
            let name = json_str(&body, "name").unwrap_or_default();
            if let Err(e) = valid_name(&name) {
                return fail(conn, e);
            }
            if name.chars().count() > MAX_NAME_LEN {
                return fail(conn, "Name is too long");
            }
            let made = output_within(
                Command::new("screen").args(["-dmS", &name]).env_remove("STY"),
                COMMAND_LIMIT,
            );
            match made {
                Ok(out) if out.status.success() => {
                    let id = list_sessions()
                        .unwrap_or_default()
                        .iter()
                        .filter(|s| s.name == name)
                        .max_by_key(|s| s.pid.parse::<u64>().unwrap_or(0))
                        .map(|s| s.id.clone())
                        .unwrap_or_default();
                    respond_json(conn, "200 OK", &format!("{{\"ok\":true,\"id\":\"{}\"}}", json_escape(&id)))
                }
                _ => fail(conn, "screen could not create the session"),
            }
        }
        ("POST", "/api/kill" | "/api/rename" | "/api/tab") => {
            let Some(id) = json_str(&body, "id").and_then(|id| known_session(&id)) else {
                return fail(conn, "No such session");
            };
            let result = match req.path.as_str() {
                "/api/kill" => screen_x(&id, &["quit"]),
                "/api/rename" => {
                    let name = json_str(&body, "name").unwrap_or_default();
                    if let Err(e) = valid_name(&name) {
                        return fail(conn, e);
                    }
                    if name.chars().count() > MAX_NAME_LEN {
                        return fail(conn, "Name is too long");
                    }
                    screen_x(&id, &["sessionname", &name])
                }
                _ => match json_str(&body, "action").as_deref() {
                    Some("new") => screen_x(&id, &["screen"]),
                    Some("prev") => screen_x(&id, &["prev"]),
                    Some("next") => screen_x(&id, &["next"]),
                    _ => return fail(conn, "Unknown action"),
                },
            };
            match result {
                Ok(()) => ok(conn),
                Err(e) => fail(conn, &e),
            }
        }
        _ => respond(conn, "404 Not Found", "text/plain", "", b"not found\n"),
    }
}

// ───────────────────────────── shell history ─────────────────────────────

/// How much of the end of a history file is looked at.
const HISTORY_BYTES: u64 = 512 * 1024;
/// Most commands handed to the page.
const HISTORY_MAX: usize = 2000;

/// The last `limit` bytes of a file as text ("" if it cannot be read),
/// starting at a line boundary.
fn read_tail(path: &Path, limit: u64) -> String {
    use std::io::{Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let cut = len > limit;
    if cut && f.seek(SeekFrom::Start(len - limit)).is_err() {
        return String::new();
    }
    let mut data = Vec::new();
    if f.take(limit).read_to_end(&mut data).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&data).into_owned();
    match text.find('\n') {
        Some(i) if cut => text[i + 1..].to_string(), // drop the line that was cut in two
        _ => text,
    }
}

/// Commands of a bash or zsh history file, newest first, each one once.
/// Time stamps (`#1700000000`, `: 1700000000:0;`) are left out, and so is
/// anything that is not a plain single line of reasonable length.
fn history_commands(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in text.lines().rev() {
        let mut cmd = line.trim_end();
        if let Some(rest) = cmd.strip_prefix(": ") {
            // zsh: ": <time>:<seconds>;command"
            if let Some((stamp, c)) = rest.split_once(';') {
                if stamp.chars().all(|ch| ch.is_ascii_digit() || ch == ':') {
                    cmd = c;
                }
            }
        }
        let stamp = cmd.len() > 1 && cmd.starts_with('#') && cmd[1..].chars().all(|c| c.is_ascii_digit());
        if cmd.trim().is_empty()
            || stamp
            || cmd.chars().count() > 400
            || cmd.chars().any(char::is_control)
            || cmd.ends_with('\\')
        {
            continue;
        }
        if seen.insert(cmd) {
            out.push(cmd.to_string());
            if out.len() >= HISTORY_MAX {
                break;
            }
        }
    }
    out
}

// ───────────────────────────── file upload ─────────────────────────────

/// Largest file the page may upload.
const UPLOAD_MAX: u64 = 50 * 1024 * 1024;
/// Space that must stay free on the disk after an upload.
const UPLOAD_KEEP_FREE: u64 = 100 * 1024 * 1024;

impl WebConfig {
    /// The folder uploads go to, or None when they are switched off.
    fn upload_dir(&self) -> Option<PathBuf> {
        match self.uploads.as_str() {
            "off" => None,
            "" => Some(PathBuf::from(env::var_os("HOME").unwrap_or_default()).join("uploads")),
            dir => Some(PathBuf::from(dir)),
        }
    }
}

/// A file name that is safe to store and to type into a terminal: no folders,
/// no hidden files, and only letters, digits and `. - _ +` (anything else,
/// spaces included, becomes `_`).
fn safe_file_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut name: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') { c } else { '_' })
        .collect();
    name = name.trim_start_matches(['.', '-']).trim_end_matches('.').to_string();
    if name.chars().count() > 100 {
        // Keep the ending (.png, .tar.gz) and shorten the front part.
        let (stem, ext) = match name.rfind('.') {
            Some(i) if name.len() - i <= 12 => name.split_at(i),
            _ => (name.as_str(), ""),
        };
        let keep = 100usize.saturating_sub(ext.chars().count());
        name = stem.chars().take(keep).chain(ext.chars()).collect();
    }
    if name.is_empty() || name.chars().all(|c| c == '_') {
        name = "file".into();
    }
    name
}

/// `name`, `name-1`, `name-2` ... with the number before the ending.
fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{}-{n}{}", &name[..i], &name[i..]),
        _ => format!("{name}-{n}"),
    }
}

/// Free bytes on the disk holding `dir` (None if that cannot be found out).
fn free_space(dir: &Path) -> Option<u64> {
    let path = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: statvfs fills the zeroed struct for a valid, NUL-terminated path.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut st) == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
    }
}

/// Read and drop up to `want` bytes of a request body (what is already in
/// `buf` first). True when all of it was taken, so the connection is clean.
fn discard(conn: &mut Conn, buf: &mut Vec<u8>, want: u64, limit: u64) -> bool {
    let have = (buf.len() as u64).min(want);
    buf.drain(..have as usize);
    let mut left = want - have;
    let mut budget = limit;
    let started = Instant::now();
    let mut tmp = [0u8; 16384];
    while left > 0 {
        if budget == 0 || started.elapsed() > Duration::from_secs(10) {
            return false;
        }
        let n = (tmp.len() as u64).min(left).min(budget) as usize;
        match conn.read(&mut tmp[..n]) {
            Ok(0) | Err(_) => return false,
            Ok(n) => {
                left -= n as u64;
                budget -= n as u64;
            }
        }
    }
    true
}

/// Removes the unfinished file unless the upload completed.
struct PartFile(PathBuf);

impl Drop for PartFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// `POST /api/upload?name=FILE` with the file as the body: store it in the
/// upload folder under a safe name that is not taken yet, and answer with its
/// path. Nothing is read from the body before the request has been checked.
/// Returns whether the connection can take another request.
fn upload(server: &Server, conn: &mut Conn, req: &Request, buf: &mut Vec<u8>) -> io::Result<bool> {
    let length = req.length;
    let dir = server.cfg.upload_dir();
    let refusal: Option<(&str, String)> = if !req.same_origin(false) {
        Some(("403 Forbidden", "wrong origin".into()))
    } else if !server.authed(req) {
        Some(("401 Unauthorized", "login".into()))
    } else if dir.is_none() {
        Some(("403 Forbidden", "Uploads are switched off on this server".into()))
    } else if req.header("transfer-encoding") != "" || req.header("content-length").is_empty() {
        Some(("411 Length Required", "The upload must say how large it is".into()))
    } else if length == 0 {
        Some(("400 Bad Request", "The file is empty".into()))
    } else if length > UPLOAD_MAX {
        Some((
            "413 Payload Too Large",
            format!("The file is too large (limit: {} MB)", UPLOAD_MAX / 1024 / 1024),
        ))
    } else {
        None
    };
    let refuse = |conn: &mut Conn, buf: &mut Vec<u8>, status: &str, msg: &str| -> io::Result<bool> {
        let body = format!("{{\"error\":\"{}\"}}", json_escape(msg));
        if req.header("transfer-encoding") != "" {
            respond_json(conn, status, &body)?;
            return Ok(false); // a body of unknown length follows: hang up
        }
        // A small body is taken first, so the browser gets the answer and not
        // a broken connection; a large one is answered at once and cut off.
        if length <= 4 * 1024 * 1024 {
            let clean = discard(conn, buf, length, length);
            respond_json(conn, status, &body)?;
            Ok(clean)
        } else {
            respond_json(conn, status, &body)?;
            discard(conn, buf, length, 8 * 1024 * 1024);
            Ok(false)
        }
    };
    if let Some((status, msg)) = refusal {
        return refuse(conn, buf, status, &msg);
    }
    let dir = dir.unwrap_or_default();
    let name = safe_file_name(&percent_decode(query_param(&req.query, "name").unwrap_or("")));

    // The folder: made on first use, private to this user.
    if !dir.is_dir() {
        let made = fs::create_dir_all(&dir)
            .and_then(|()| fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)));
        if let Err(e) = made {
            return refuse(conn, buf, "500 Internal Server Error", &format!("Cannot create {}: {e}", dir.display()));
        }
    }
    // Left-overs of uploads that were cut off (older than an hour).
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(3600)));
        if file.starts_with(".upload-") && file.ends_with(".part") && old {
            let _ = fs::remove_file(entry.path());
        }
    }
    if free_space(&dir).is_some_and(|free| free < length + UPLOAD_KEEP_FREE) {
        return refuse(conn, buf, "507 Insufficient Storage", "Not enough free disk space on the server");
    }

    let part = PartFile(dir.join(format!(".upload-{}.part", hex(&random_bytes(8)?))));
    let opened = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part.0);
    let mut file = match opened {
        Ok(f) => f,
        Err(e) => {
            return refuse(conn, buf, "500 Internal Server Error", &format!("Cannot write to {}: {e}", dir.display()));
        }
    };
    // The body: what came with the headers, then the rest from the connection.
    let mut left = length;
    let have = (buf.len() as u64).min(left) as usize;
    let mut stored = file.write_all(&buf[..have]);
    buf.drain(..have);
    left -= have as u64;
    let mut tmp = vec![0u8; 65536];
    while left > 0 {
        let want = (tmp.len() as u64).min(left) as usize;
        let n = match conn.read(&mut tmp[..want]) {
            Ok(0) => return Ok(false), // the browser gave up; `part` is removed
            Ok(n) => n,
            Err(e) => return Err(e),
        };
        left -= n as u64;
        if stored.is_ok() {
            stored = file.write_all(&tmp[..n]);
        }
    }
    if let Err(e) = stored.and_then(|()| file.flush()) {
        respond_json(
            conn,
            "500 Internal Server Error",
            &format!("{{\"error\":\"{}\"}}", json_escape(&format!("Could not store the file: {e}"))),
        )?;
        return Ok(true);
    }
    drop(file);

    // A name that is free: claimed by creating it, then replaced by the upload.
    // (An existing file is never overwritten.)
    for n in 0..10_000 {
        let target = dir.join(numbered(&name, n));
        match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&target) {
            Ok(_) => {
                if let Err(e) = fs::rename(&part.0, &target) {
                    let _ = fs::remove_file(&target);
                    return Err(e);
                }
                let shown = target.to_string_lossy();
                respond_json(
                    conn,
                    "200 OK",
                    &format!(
                        "{{\"ok\":true,\"path\":\"{}\",\"name\":\"{}\",\"size\":{length}}}",
                        json_escape(&shown),
                        json_escape(&numbered(&name, n))
                    ),
                )?;
                return Ok(true);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                respond_json(
                    conn,
                    "500 Internal Server Error",
                    &format!("{{\"error\":\"{}\"}}", json_escape(&format!("Could not store the file: {e}"))),
                )?;
                return Ok(true);
            }
        }
    }
    respond_json(conn, "500 Internal Server Error", "{\"error\":\"Too many files with this name\"}")?;
    Ok(true)
}

// ───────────────────────────── terminal over WebSocket ─────────────────────────────

fn ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + 10);
    f.push(0x80 | opcode);
    match payload.len() {
        n if n < 126 => f.push(n as u8),
        n if n < 65536 => {
            f.push(126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            f.push(127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    f.extend_from_slice(payload);
    f
}

/// Take one complete frame from the front of `buf`: (opcode, final?, payload).
fn ws_parse(buf: &mut Vec<u8>) -> io::Result<Option<(u8, bool, Vec<u8>)>> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let (fin, opcode) = (buf[0] & 0x80 != 0, buf[0] & 0x0f);
    let masked = buf[1] & 0x80 != 0;
    let (len, mut at) = match buf[1] & 0x7f {
        126 if buf.len() >= 4 => (usize::from(u16::from_be_bytes([buf[2], buf[3]])), 4),
        127 if buf.len() >= 10 => {
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[2..10]);
            (usize::try_from(u64::from_be_bytes(b)).unwrap_or(usize::MAX), 10)
        }
        126 | 127 => return Ok(None),
        n => (usize::from(n), 2),
    };
    if !masked || len > 1 << 20 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad websocket frame"));
    }
    if buf.len() < at + 4 + len {
        return Ok(None);
    }
    let mask = [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
    at += 4;
    let payload: Vec<u8> = buf[at..at + len].iter().enumerate().map(|(i, b)| b ^ mask[i % 4]).collect();
    buf.drain(..at + len);
    Ok(Some((opcode, fin, payload)))
}

fn set_size(fd: i32, cols: u16, rows: u16) {
    let ws = embed::winsize(rows.clamp(2, 300), cols.clamp(2, 500));
    // SAFETY: fd is the open master side of the hidden terminal.
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws) };
}

/// Once the session is attached here, switch off screen's own bars (the web
/// page has its own) and make sure the keys are bound.
fn prepare_session(id: String) {
    thread::spawn(move || {
        for _ in 0..50 {
            thread::sleep(Duration::from_millis(100));
            let attached = list_sessions()
                .is_ok_and(|l| l.iter().any(|s| s.id == id && s.status.contains("Attached")));
            if attached {
                let keys = setup::session_keys(setup::config(), true);
                let mut cmds = vec!["eval", "hardstatus ignore", "caption splitonly"];
                cmds.extend(keys.iter().map(String::as_str));
                let _ = screen_x(&id, &cmds);
                return;
            }
        }
    });
}

/// Why the terminal ended, for the page: "ended", "next", "prev", "taken"
/// (opened somewhere else) or "detached".
fn exit_reason(id: &str) -> &'static str {
    let Some(sess) = list_sessions().ok().and_then(|l| l.into_iter().find(|s| s.id == id)) else {
        return "ended";
    };
    match screen_query(id, "$MCS_NAV").as_deref() {
        Some("next") => {
            let _ = screen_x(id, &["setenv", "MCS_NAV", "none"]);
            "next"
        }
        Some("prev") => {
            let _ = screen_x(id, &["setenv", "MCS_NAV", "none"]);
            "prev"
        }
        _ if sess.status.contains("Attached") => "taken",
        _ => "detached",
    }
}

fn websocket(server: &Server, mut conn: Conn, req: Request, mut inbuf: Vec<u8>) -> io::Result<()> {
    let key = req.header("sec-websocket-key");
    if !server.authed(&req) || !req.same_origin(true) || key.is_empty() {
        return respond(&mut conn, "403 Forbidden", "text/plain", "", b"forbidden\n");
    }
    let id = percent_decode(query_param(&req.query, "id").unwrap_or(""));
    let Some(id) = known_session(&id) else {
        return respond(&mut conn, "404 Not Found", "text/plain", "", b"no such session\n");
    };
    let num = |k: &str, d: u16| query_param(&req.query, k).and_then(|v| v.parse().ok()).unwrap_or(d);
    let (cols, rows) = (num("cols", 80).clamp(2, 500), num("rows", 24).clamp(2, 300));

    let accept = base64(&Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
    conn.write_all(
        format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        .as_bytes(),
    )?;
    conn.flush()?;

    let _ = screen_x(&id, &["setenv", "MCS_NAV", "none"]);
    let mut cmd = Command::new("screen");
    cmd.args(["-d", "-r", &id]).env("TERM", "xterm-256color").env_remove("STY");
    let (mut child, master) = match embed::spawn_in_pty(&mut cmd, rows, cols) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("{{\"type\":\"exit\",\"reason\":\"error\",\"text\":\"{}\"}}", json_escape(&e.to_string()));
            conn.write_all(&ws_frame(1, msg.as_bytes()))?;
            return conn.flush();
        }
    };
    prepare_session(id.clone());
    let pty = master.as_raw_fd();
    let sock = conn.sock().as_raw_fd();
    let hang_up = |child: &std::process::Child| {
        // SAFETY: the child is still ours (not waited for yet).
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
    };

    let mut out = vec![0u8; 16384];
    let mut message: Vec<u8> = Vec::new(); // a message split over several frames
    let mut message_op = 0u8;
    let mut last_heard = Instant::now();
    let mut last_ping = Instant::now();
    let mut eof = conn.drain_ready(&mut inbuf)?;
    let result: io::Result<bool> = (|| loop {
        // Frames from the browser.
        while let Some((opcode, fin, payload)) = ws_parse(&mut inbuf)? {
            last_heard = Instant::now();
            match opcode {
                8 => return Ok(false),
                9 => {
                    conn.write_all(&ws_frame(10, &payload))?;
                    conn.flush()?;
                }
                10 => {}
                0 | 1 | 2 => {
                    if opcode != 0 {
                        message.clear();
                        message_op = opcode;
                    }
                    if message.len() + payload.len() > 1 << 20 {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
                    }
                    message.extend_from_slice(&payload);
                    if fin && message_op == 2 {
                        match message.split_first() {
                            Some((0, keys)) => embed::write_paced(pty, keys),
                            Some((1, [c1, c0, r1, r0])) => set_size(
                                pty,
                                u16::from_be_bytes([*c1, *c0]),
                                u16::from_be_bytes([*r1, *r0]),
                            ),
                            _ => {}
                        }
                    }
                }
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "bad opcode")),
            }
        }
        if eof {
            return Ok(false);
        }
        let mut fds = [
            libc::pollfd { fd: sock, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: pty, events: libc::POLLIN, revents: 0 },
        ];
        // SAFETY: fds is a valid array of two pollfd.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, 5000) };
        if ready > 0 && fds[1].revents != 0 {
            let n = embed::read_fd(pty, &mut out);
            if n > 0 {
                conn.write_all(&ws_frame(2, &out[..n as usize]))?;
                conn.flush()?;
            } else if n == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return Ok(true); // the session let go of us
            }
        }
        if ready > 0 && fds[0].revents != 0 {
            eof = conn.pump_in(&mut inbuf)?;
        }
        if ready == 0 && child.try_wait()?.is_some() {
            return Ok(true);
        }
        // Keep the connection alive through phones and VPNs, and notice a
        // browser that silently went away.
        if last_ping.elapsed() > Duration::from_secs(25) {
            last_ping = Instant::now();
            conn.write_all(&ws_frame(9, b""))?;
            conn.flush()?;
        }
        if last_heard.elapsed() > Duration::from_secs(90) {
            return Ok(false);
        }
    })();

    match result {
        Ok(true) => {
            let _ = child.wait();
            let msg = format!("{{\"type\":\"exit\",\"reason\":\"{}\"}}", exit_reason(&id));
            let _ = conn.write_all(&ws_frame(1, msg.as_bytes()));
            let _ = conn.write_all(&ws_frame(8, &1000u16.to_be_bytes()));
            let _ = conn.flush();
        }
        _ => {
            // The browser went away: let go of the session, it keeps running.
            hang_up(&child);
            drop(master);
            let _ = child.wait();
        }
    }
    Ok(())
}

// ───────────────────────────── certificate ─────────────────────────────

fn hostname() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_default()
}

/// This machine's addresses (IPv4), for the certificate and for showing links.
fn local_addresses() -> Vec<String> {
    output_within(Command::new("hostname").arg("-I"), COMMAND_LIMIT)
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .filter(|a| a.parse::<std::net::Ipv4Addr>().is_ok())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn ca_path() -> PathBuf {
    dir().join("web-ca.pem")
}

fn ca_key_path() -> PathBuf {
    dir().join("web-ca-key.pem")
}

fn openssl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("openssl").args(args).stdin(Stdio::null()).output().map_err(|e| {
        format!(
            "cannot run openssl ({e}). Install it (e.g. sudo apt install openssl) or use:  mcscreen --web on --no-tls"
        )
    })?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("openssl failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Create the certificates with the `openssl` program, the usual way:
///
/// * a private certificate authority (made once, valid 10 years) - this is
///   what a phone installs to trust the page, served at /cert;
/// * the server's own certificate, signed by it, naming this machine's host
///   name and addresses plus `extra`. It can be made anew at any time (new
///   address, expiry) without touching the phones again.
///
/// Returns the names in the server certificate and whether a new authority
/// was created.
fn make_cert(extra: &[String]) -> Result<(Vec<String>, bool), String> {
    let host = hostname();
    let mut names: Vec<String> = vec!["localhost".into(), "127.0.0.1".into()];
    if !host.is_empty() {
        names.push(host.clone());
        names.push(format!("{host}.local"));
    }
    names.extend(local_addresses());
    names.extend(extra.iter().cloned());
    names.sort();
    names.dedup();
    let valid = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c));
    if let Some(bad) = names.iter().find(|n| !valid(n)) {
        return Err(format!("'{bad}' is not a host name or address"));
    }
    let san: Vec<String> = names
        .iter()
        .map(|n| if n.parse::<IpAddr>().is_ok() { format!("IP:{n}") } else { format!("DNS:{n}") })
        .collect();
    fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let tmp = |name: &str| dir().join(format!("web-{name}.tmp"));
    let private = |p: &Path| write_private(p, b"").map_err(|e| e.to_string());
    let curve = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"];

    // 1. The authority, unless there is one already.
    let new_ca = !(ca_path().exists() && ca_key_path().exists());
    if new_ca {
        let key = tmp("ca-key");
        private(&key)?;
        let mut args = vec!["req", "-x509"];
        args.extend(curve);
        let subject = format!("/O=mcscreen/CN=mcscreen private CA ({host})");
        let (key_s, ca_s) = (text(&key), text(&ca_path()));
        args.extend(["-days", "3650", "-subj", &subject]);
        args.extend(["-addext", "basicConstraints=critical,CA:TRUE,pathlen:0"]);
        args.extend(["-addext", "keyUsage=critical,keyCertSign,cRLSign"]);
        args.extend(["-keyout", &key_s, "-out", &ca_s]);
        openssl(&args).inspect_err(|_| {
            let _ = fs::remove_file(&key);
        })?;
        let _ = fs::set_permissions(&key, fs::Permissions::from_mode(0o600));
        fs::rename(&key, ca_key_path()).map_err(|e| e.to_string())?;
    }

    // 2. The server certificate, signed by the authority.
    let (key, csr, ext, leaf) = (tmp("key"), tmp("csr"), tmp("ext"), tmp("leaf"));
    let cleanup = || {
        for f in [&key, &csr, &ext, &leaf] {
            let _ = fs::remove_file(f);
        }
    };
    private(&key)?;
    let made = (|| {
        let subject = format!("/O=mcscreen/CN={}", if host.is_empty() { "mcscreen" } else { &host });
        let (key_s, csr_s) = (text(&key), text(&csr));
        let mut args = vec!["req", "-new"];
        args.extend(curve);
        args.extend(["-subj", &subject, "-keyout", &key_s, "-out", &csr_s]);
        openssl(&args)?;
        fs::write(
            &ext,
            format!(
                "subjectAltName={}\nbasicConstraints=critical,CA:FALSE\n\
                 keyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n\
                 subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n",
                san.join(",")
            ),
        )
        .map_err(|e| e.to_string())?;
        let serial = format!("0x{}", hex(&random_bytes(16).map_err(|e| e.to_string())?));
        let (ca_s, ca_key_s, ext_s, leaf_s) =
            (text(&ca_path()), text(&ca_key_path()), text(&ext), text(&leaf));
        // 820 days: phones refuse server certificates valid for longer than 825.
        openssl(&[
            "x509", "-req", "-in", &csr_s, "-CA", &ca_s, "-CAkey", &ca_key_s, "-set_serial", &serial,
            "-days", "820", "-sha256", "-extfile", &ext_s, "-out", &leaf_s,
        ])?;
        // What the server presents: its certificate followed by the authority's.
        let mut chain = fs::read(&leaf).map_err(|e| e.to_string())?;
        chain.extend(fs::read(ca_path()).map_err(|e| e.to_string())?);
        fs::write(cert_path(), chain).map_err(|e| e.to_string())?;
        let _ = fs::set_permissions(&key, fs::Permissions::from_mode(0o600));
        fs::rename(&key, key_path()).map_err(|e| e.to_string())
    })();
    cleanup();
    made.map(|()| (names, new_ca))
}

// ───────────────────────────── the service ─────────────────────────────

fn unit_path() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("systemd/user")
        .join(UNIT)
}

fn systemctl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run systemctl: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(text.trim().to_string())
    } else {
        Err(text.trim().to_string())
    }
}

/// Restart the service if it is running (after an update or a settings change).
pub fn restart_if_running() {
    if unit_path().exists() {
        let _ = systemctl(&["try-restart", UNIT]);
    }
}

fn read_password() -> Result<String, String> {
    if let Ok(p) = env::var("MCSCREEN_WEB_PASSWORD") {
        return Ok(p);
    }
    // SAFETY: plain termios calls on stdin with a valid struct.
    let ask = |prompt: &str| -> Result<String, String> {
        eprint!("{prompt}");
        let mut term: libc::termios = unsafe { std::mem::zeroed() };
        let is_tty = unsafe { libc::tcgetattr(0, &mut term) } == 0;
        if is_tty {
            let mut quiet = term;
            quiet.c_lflag &= !libc::ECHO;
            unsafe { libc::tcsetattr(0, libc::TCSANOW, &quiet) };
        }
        let mut line = String::new();
        let read = io::stdin().lock().read_line(&mut line);
        if is_tty {
            unsafe { libc::tcsetattr(0, libc::TCSANOW, &term) };
            eprintln!();
        }
        read.map_err(|e| e.to_string())?;
        Ok(line.trim_end_matches(['\n', '\r']).to_string())
    };
    let first = ask("Choose a password for the web interface: ")?;
    if first.chars().count() < 8 {
        return Err("the password needs at least 8 characters".into());
    }
    if ask("Type it again: ")? != first {
        return Err("the two passwords differ".into());
    }
    Ok(first)
}

fn print_links(c: &WebConfig) {
    let scheme = if c.tls { "https" } else { "http" };
    let addrs = if c.bind == "0.0.0.0" { local_addresses() } else { vec![c.bind.clone()] };
    println!("Open it in a browser:");
    for a in &addrs {
        println!("    {scheme}://{a}:{}", c.port);
    }
    if c.tls {
        println!(
            "The browser will warn about the certificate once; accept it and the page works.\n\
             To install the page as an app, the phone must trust the certificate first:\n\
             open  {scheme}://<address>:{}/cert  on the phone and install the file as a\n\
             \"CA certificate\" (Android: Settings > Security > Encryption & credentials >\n\
             Install a certificate > CA certificate). The page's menu then offers the install.",
            c.port
        );
    }
}

fn on(args: &[String]) -> i32 {
    let mut c = load_config();
    let mut service = true;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => match it.next().and_then(|p| p.parse().ok()) {
                Some(p) => c.port = p,
                None => {
                    eprintln!("mcscreen: --port needs a number");
                    return 2;
                }
            },
            "--bind" => match it.next().filter(|b| b.parse::<IpAddr>().is_ok()) {
                Some(b) => c.bind = b.clone(),
                None => {
                    eprintln!("mcscreen: --bind needs an address, e.g. --bind 10.0.0.1");
                    return 2;
                }
            },
            "--no-tls" => c.tls = false,
            "--no-service" => service = false,
            "--tls" => c.tls = true,
            other => {
                eprintln!("mcscreen: unknown option '{other}' (use --port N, --bind ADDRESS, --no-tls)");
                return 2;
            }
        }
    }
    if c.password.is_empty() {
        match read_password().and_then(|p| hash_password(&p).map_err(|e| e.to_string())) {
            Ok(h) => c.password = h,
            Err(e) => {
                eprintln!("mcscreen: {e}");
                return 1;
            }
        }
    }
    if unhex(&c.secret).is_none_or(|s| s.len() < 16) {
        match random_bytes(32) {
            Ok(s) => c.secret = hex(&s),
            Err(e) => {
                eprintln!("mcscreen: cannot read /dev/urandom: {e}");
                return 1;
            }
        }
    }
    if c.tls && !(cert_path().exists() && key_path().exists() && ca_path().exists()) {
        match make_cert(&[]) {
            Ok((names, _)) => println!("Certificate created for: {}", names.join(", ")),
            Err(e) => {
                eprintln!("mcscreen: {e}");
                return 1;
            }
        }
    }
    if let Err(e) = save_config(&c) {
        eprintln!("mcscreen: cannot write {}: {e}", web_path().display());
        return 1;
    }
    if !service {
        println!("Settings saved. Start the server yourself with:  mcscreen --web run");
        print_links(&c);
        return 0;
    }
    let exe = match env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("mcscreen: {e}");
            return 1;
        }
    };
    // KillMode=process: stopping or restarting the service must never take
    // down screen sessions that were created from the web page.
    let unit = format!(
        "[Unit]\nDescription=mcscreen web interface\nAfter=network-online.target\n\n\
         [Service]\nExecStart={} --web run\nRestart=on-failure\nRestartSec=3\nKillMode=process\n\n\
         [Install]\nWantedBy=default.target\n",
        exe.display()
    );
    let path = unit_path();
    let written = path.parent().map(fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| fs::write(&path, unit));
    if let Err(e) = written {
        eprintln!("mcscreen: cannot write {}: {e}", path.display());
        return 1;
    }
    let started = systemctl(&["daemon-reload"])
        .and_then(|_| systemctl(&["enable", UNIT]))
        .and_then(|_| systemctl(&["restart", UNIT]));
    if let Err(e) = started {
        eprintln!(
            "mcscreen: could not start the service with systemd ({e}).\n\
             You can run it by hand instead:  mcscreen --web run"
        );
        return 1;
    }
    // Without "linger" the service (and sessions made from the web page)
    // would stop when you log out, and would not start at boot.
    let user = env::var("USER").unwrap_or_default();
    let linger = Command::new("loginctl").args(["enable-linger", &user]).stdin(Stdio::null()).output();
    if !linger.is_ok_and(|o| o.status.success()) {
        eprintln!(
            "mcscreen: note - could not enable start-at-boot. Run once:\n    sudo loginctl enable-linger {user}"
        );
    }
    println!("The web interface is running (port {}).", c.port);
    print_links(&c);
    0
}

fn off() -> i32 {
    let path = unit_path();
    if !path.exists() {
        println!("The web interface is not enabled.");
        return 0;
    }
    let _ = systemctl(&["disable", "--now", UNIT]);
    let _ = fs::remove_file(&path);
    let _ = systemctl(&["daemon-reload"]);
    println!("The web interface is stopped and disabled. Your sessions keep running.");
    0
}

/// Stop the service and remove its unit, quietly (for `--uninstall`).
pub fn remove_service() -> io::Result<bool> {
    let path = unit_path();
    if !path.exists() {
        return Ok(false);
    }
    let _ = systemctl(&["disable", "--now", UNIT]);
    fs::remove_file(&path)?;
    let _ = systemctl(&["daemon-reload"]);
    Ok(true)
}

fn status() -> i32 {
    let c = load_config();
    if !unit_path().exists() {
        println!("The web interface is not enabled. Enable it with:  mcscreen --web on");
        return 0;
    }
    let active = systemctl(&["is-active", UNIT]).unwrap_or_else(|e| e);
    println!("Service: {active}");
    match c.upload_dir() {
        Some(dir) => println!("Uploads go to: {}", dir.display()),
        None => println!("Uploads: switched off"),
    }
    print_links(&c);
    0
}

fn password() -> i32 {
    let mut c = load_config();
    let made = read_password()
        .and_then(|p| hash_password(&p).map_err(|e| e.to_string()))
        .and_then(|h| random_bytes(32).map(|s| (h, s)).map_err(|e| e.to_string()));
    match made {
        Ok((h, secret)) => {
            c.password = h;
            // A new signing key signs everybody out.
            c.secret = hex(&secret);
        }
        Err(e) => {
            eprintln!("mcscreen: {e}");
            return 1;
        }
    }
    if let Err(e) = save_config(&c) {
        eprintln!("mcscreen: cannot write {}: {e}", web_path().display());
        return 1;
    }
    restart_if_running();
    println!("Password changed. Everyone has to sign in again.");
    0
}

/// `mcscreen --web name [NAME [COLOUR]]`: what the app is called on a phone
/// and which colour it has - to tell several servers apart.
fn name(args: &[String]) -> i32 {
    let mut c = load_config();
    let colours: Vec<&str> = COLOURS.iter().map(|(n, _)| *n).collect();
    if args.is_empty() {
        println!("Name: {}\nColour: {}", c.app_name(), c.colour().0);
        println!("Change with:  mcscreen --web name NAME [{}]", colours.join("|"));
        return 0;
    }
    let new_name = args[0].trim();
    if new_name.is_empty() || new_name.chars().count() > 30 || new_name.chars().any(char::is_control) {
        eprintln!("mcscreen: the name must have 1 to 30 characters");
        return 2;
    }
    if let Some(colour) = args.get(1) {
        if !colours.contains(&colour.as_str()) {
            eprintln!("mcscreen: unknown colour '{colour}' (use one of: {})", colours.join(", "));
            return 2;
        }
        c.color = colour.clone();
    }
    c.name = new_name.to_string();
    if let Err(e) = save_config(&c) {
        eprintln!("mcscreen: cannot write {}: {e}", web_path().display());
        return 1;
    }
    restart_if_running();
    println!("This server is now called '{}' (colour: {}).", c.app_name(), c.colour().0);
    println!("An app that is already installed keeps its old name and icon: remove it from the");
    println!("phone and install it again from the page's menu.");
    0
}

fn cert(extra: &[String]) -> i32 {
    match make_cert(extra) {
        Ok((names, new_ca)) => {
            println!("New server certificate created for: {}", names.join(", "));
            if new_ca {
                let c = load_config();
                println!(
                    "A new certificate authority was created too. Each phone has to install it once:\n\
                     open  https://<address>:{}/cert  on the phone and install it as a CA certificate\n\
                     (and remove the old 'mcscreen' certificate there, if you installed one).",
                    c.port
                );
            } else {
                println!("Phones that already trust mcscreen's certificate need to do nothing.");
            }
            restart_if_running();
            0
        }
        Err(e) => {
            eprintln!("mcscreen: {e}");
            1
        }
    }
}

pub const USAGE: &str = "\
mcscreen --web on [--port N] [--bind ADDRESS] [--no-tls] [--no-service]
                        enable the web interface (asks for a password the first time);
                        --no-service only saves the settings (no systemd)
mcscreen --web off      stop and disable it
mcscreen --web status   is it running, and at which addresses
mcscreen --web password change the password
mcscreen --web name [NAME [COLOUR]]
                        the app's name and colour on phones (to tell servers apart)
mcscreen --web uploads [DIR|on|off]
                        where files uploaded from the page go (default: ~/uploads)
mcscreen --web cert [NAME...]
                        new certificate; extra host names or addresses can be added
mcscreen --web run      run the server in the foreground (what the service does)
";

/// `mcscreen --web ...`
/// `mcscreen --web uploads [DIR|on|off]`
fn uploads(args: &[String]) -> i32 {
    let mut c = load_config();
    let show = |c: &WebConfig| match c.upload_dir() {
        Some(dir) => println!(
            "Uploads from the page go to: {}  (limit: {} MB per file)",
            dir.display(),
            UPLOAD_MAX / 1024 / 1024
        ),
        None => println!("Uploads from the page are switched off."),
    };
    let Some(arg) = args.first() else {
        show(&c);
        println!("Change with:  mcscreen --web uploads DIR|on|off");
        return 0;
    };
    c.uploads = match arg.as_str() {
        "off" => "off".into(),
        "on" => String::new(),
        dir => {
            let path = Path::new(dir);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                env::current_dir().unwrap_or_default().join(path)
            };
            if path.exists() && !path.is_dir() {
                eprintln!("mcscreen: {} is not a folder", path.display());
                return 2;
            }
            let text = path.to_string_lossy().into_owned();
            if text.chars().any(char::is_control) {
                eprintln!("mcscreen: that folder name cannot be used");
                return 2;
            }
            text
        }
    };
    if let Err(e) = save_config(&c) {
        eprintln!("mcscreen: cannot write {}: {e}", web_path().display());
        return 1;
    }
    restart_if_running();
    show(&c);
    0
}

pub fn main(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("on") => on(&args[1..]),
        Some("off") => off(),
        Some("run") => run(),
        Some("status") => status(),
        Some("password") | Some("passwd") => password(),
        Some("cert") => cert(&args[1..]),
        Some("name") => name(&args[1..]),
        Some("uploads") | Some("upload") => uploads(&args[1..]),
        _ => {
            eprint!("{USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_and_tokens() {
        let stored = hash_password("correct horse").unwrap();
        assert!(check_password(&stored, "correct horse"));
        assert!(!check_password(&stored, "correct horsf"));
        assert!(!check_password("garbage", "x"));
        let secret = b"0123456789abcdef0123456789abcdef";
        let token = make_token(secret);
        assert!(token_valid(secret, &token));
        assert!(!token_valid(b"another secret key!!", &token));
        let old = format!("1.{}", sign(secret, "1"));
        assert!(!token_valid(secret, &old));
        let (expiry, sig) = token.split_once('.').unwrap();
        assert!(!token_valid(secret, &format!("{}9.{sig}", expiry)));
    }

    #[test]
    fn icon_is_a_valid_png() {
        let png = icon_png(192, [1, 2, 3]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(png[16..24], [0, 0, 0, 192, 0, 0, 0, 192]);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
        let named = WebConfig { name: "Garage".into(), color: "red".into(), ..Default::default() };
        assert_eq!((named.app_name().as_str(), named.colour().0), ("Garage", "red"));
        let auto = WebConfig { name: "Garage".into(), ..Default::default() };
        assert_eq!(auto.colour(), auto.colour());
    }

    #[test]
    fn websocket_frames() {
        assert_eq!(base64(b"any carnal pleas"), "YW55IGNhcm5hbCBwbGVhcw==");
        // The example from RFC 6455.
        let accept = base64(&Sha1::digest(b"dGhlIHNhbXBsZSBub25jZQ==258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        // Masked "Hello" from the RFC.
        let mut buf = vec![0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58, 0xff];
        assert_eq!(ws_parse(&mut buf).unwrap(), Some((1, true, b"Hello".to_vec())));
        assert_eq!(buf, [0xff]);
        let mut part = vec![0x82, 0x85, 0x37];
        assert_eq!(ws_parse(&mut part).unwrap(), None);
        assert!(ws_parse(&mut vec![0x81, 0x05, b'H', b'e', b'l', b'l', b'o']).is_err());
        assert_eq!(ws_frame(2, &[7; 200])[..4], [0x82, 126, 0, 200]);
    }

    #[test]
    fn small_json_and_queries() {
        assert_eq!(json_str(r#"{"id":"12.a","name":"x \"y\" é"}"#, "name").as_deref(), Some("x \"y\" é"));
        assert_eq!(json_str(r#"{"id" : "12.a"}"#, "id").as_deref(), Some("12.a"));
        assert_eq!(json_str(r#"{"id":5}"#, "id"), None);
        assert_eq!(json_escape("a\"b\\c\n"), "a\\\"b\\\\c\\n");
        assert_eq!(query_param("id=1.a&cols=80", "cols"), Some("80"));
        assert_eq!(percent_decode("12.a%20b%2Fc"), "12.a b/c");
    }

    #[test]
    fn history_is_newest_first_and_clean() {
        let text = "ls -la\n#1700000000\ngit status\nls -la\n: 1700000001:0;make test\n\n  \n\
                    echo one \\\ntwo\ncat a\tb\ngit status\n";
        assert_eq!(history_commands(text), ["git status", "two", "make test", "ls -la"]);
        assert_eq!(history_commands(""), Vec::<String>::new());
        let long = "x".repeat(401);
        assert_eq!(history_commands(&format!("{long}\nok\n")), ["ok"]);
        assert_eq!(read_tail(Path::new("/nonexistent/history"), 100), "");
    }

    #[test]
    fn upload_names() {
        assert_eq!(safe_file_name("photo.jpg"), "photo.jpg");
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("C:\\Users\\me\\My File (1).PDF"), "My_File__1_.PDF");
        assert_eq!(safe_file_name(".bashrc"), "bashrc");
        assert_eq!(safe_file_name("..."), "file");
        assert_eq!(safe_file_name(""), "file");
        assert_eq!(safe_file_name("a;rm -rf $HOME`x`.txt"), "a_rm_-rf__HOME_x_.txt");
        assert_eq!(safe_file_name("-rf"), "rf");
        assert_eq!(safe_file_name("été ñ.png"), "été_ñ.png");
        let long = safe_file_name(&format!("{}.tar.gz", "x".repeat(300)));
        assert_eq!(long.chars().count(), 100);
        assert!(long.ends_with(".gz"));
        assert_eq!(numbered("a.png", 0), "a.png");
        assert_eq!(numbered("a.png", 2), "a-2.png");
        assert_eq!(numbered("notes", 1), "notes-1");
        let on = WebConfig::default();
        assert!(on.upload_dir().is_some_and(|d| d.ends_with("uploads")));
        let off = WebConfig { uploads: "off".into(), ..Default::default() };
        assert_eq!(off.upload_dir(), None);
    }
}
