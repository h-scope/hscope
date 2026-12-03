//! G-Earth-compatible extension server, so extensions written with G-Python
//! (or any G-Earth extension library) run against hscope unmodified.
//!
//! Extensions connect over TCP to 127.0.0.1:<port> (9092 by default, the same
//! as G-Earth). Every message, in both directions, is framed like a game packet
//! (`u32 len | u16 id | body`). The flow:
//!
//!   hscope -> ext  INFO_REQUEST            ext -> hscope  EXTENSION_INFO
//!   hscope -> ext  INIT [bool delayed]
//!   hscope -> ext  CONNECTION_START [host, port, version, id, type, packet infos]
//!   hscope -> ext  PACKET_INTERCEPT [msg]  ext -> hscope  MANIPULATED_PACKET [msg]
//!                                          ext -> hscope  SEND_MESSAGE [side, packet]
//!   hscope -> ext  CONNECTION_END
//!
//! An intercepted message travels as G-Earth's "stringified HMessage", an
//! ISO-8859-1 string carried with a 4-byte length:
//!   `<blocked 0|1>\t<index>\t<TOCLIENT|TOSERVER>\t<edited 0|1><framed packet bytes>`
//! Each packet visits the connected extensions one after another; any of them
//! may edit or block it.

use crate::headers::{Dir, HeaderMap};
use crate::packet::{Packet, Reader, Value};
use crate::{Event, EventSink};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

/// G-Earth's default extension port; G-Python extensions are started with `-p 9092`.
pub const DEFAULT_PORT: u16 = 9092;

/// How long one extension may hold a packet before it is passed on unchanged.
const INTERCEPT_TIMEOUT: Duration = Duration::from_secs(3);

/// Runs an extension script as `__main__` with its folder and its `.deps`
/// folder (store-installed packages) on the import path. No spaces or double
/// quotes, so it passes through any command line unharmed.
const BOOTSTRAP: &str = "import sys,os,runpy;s=sys.argv[1];d=os.path.dirname(s);sys.path[:0]=[d,os.path.join(d,'.deps')];sys.argv=sys.argv[1:];runpy.run_path(s,run_name='__main__')";

/// Largest message accepted from an extension.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// hscope -> extension message ids.
mod to_ext {
    pub const DOUBLE_CLICK: u16 = 1;
    pub const INFO_REQUEST: u16 = 2;
    pub const PACKET_INTERCEPT: u16 = 3;
    pub const FLAGS_CHECK: u16 = 4;
    pub const CONNECTION_START: u16 = 5;
    pub const CONNECTION_END: u16 = 6;
    pub const INIT: u16 = 7;
    pub const PACKET_TO_STRING_RESPONSE: u16 = 20;
    pub const STRING_TO_PACKET_RESPONSE: u16 = 21;
}

/// extension -> hscope message ids.
mod from_ext {
    pub const EXTENSION_INFO: u16 = 1;
    pub const MANIPULATED_PACKET: u16 = 2;
    pub const REQUEST_FLAGS: u16 = 3;
    pub const SEND_MESSAGE: u16 = 4;
    pub const PACKET_TO_STRING_REQUEST: u16 = 20;
    pub const STRING_TO_PACKET_REQUEST: u16 = 21;
    pub const CONSOLE_LOG: u16 = 98;
}

/// What an extension says about itself.
#[derive(Clone, Debug)]
pub struct ExtInfo {
    pub id: u64,
    pub title: String,
    pub author: String,
    pub version: String,
    pub description: String,
    /// The extension wants a "click" trigger (G-Earth's double-click / play button).
    pub click_trigger: bool,
    /// The script path, when hscope launched it (passed back via `-f`).
    pub file: Option<String>,
}

/// Extension activity for the UI / CLI.
#[derive(Clone, Debug)]
pub enum ExtEvent {
    /// The set of connected extensions changed.
    List(Vec<ExtInfo>),
    /// A line for the extension console.
    Log(String),
}

/// Describes the game session, sent to extensions in CONNECTION_START.
#[derive(Clone, Debug)]
pub struct GameInfo {
    pub host: String,
    pub port: u16,
    pub hotel_version: String,
    pub client_identifier: String,
    /// G-Earth client type name: FLASH, UNITY or NITRO.
    pub client_type: String,
}

/// The result of running a packet through the extensions.
pub struct Intercepted {
    pub packet: Packet,
    pub blocked: bool,
    pub edited: bool,
}

struct Conn {
    info: ExtInfo,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    /// Intercepts awaiting this extension's answer, by message index.
    pending: Mutex<HashMap<u64, oneshot::Sender<Vec<u8>>>>,
}

struct Game {
    session: u64,
    info: GameInfo,
    to_client: mpsc::UnboundedSender<Packet>,
    to_server: mpsc::UnboundedSender<Packet>,
}

pub struct ExtensionHost {
    exts: Mutex<Vec<Arc<Conn>>>,
    game: Mutex<Option<Game>>,
    headers: Mutex<HeaderMap>,
    launched: Mutex<HashMap<String, crate::launch::Proc>>,
    sink: EventSink,
    next_id: AtomicU64,
    next_index: AtomicU64,
    port: AtomicU16,
}

impl ExtensionHost {
    pub fn new(sink: EventSink) -> Arc<Self> {
        Arc::new(Self {
            exts: Mutex::new(Vec::new()),
            game: Mutex::new(None),
            headers: Mutex::new(HeaderMap::load()),
            launched: Mutex::new(HashMap::new()),
            sink,
            next_id: AtomicU64::new(1),
            next_index: AtomicU64::new(1),
            port: AtomicU16::new(0),
        })
    }

    /// Bind 127.0.0.1:`port` and accept extensions in the background. Must be
    /// called inside a tokio runtime. Returns the bound port.
    pub async fn start(self: &Arc<Self>, port: u16) -> Result<u16> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| format!("binding extension port {port} (is G-Earth running?)"))?;
        let port = listener.local_addr()?.port();
        self.port.store(port, Ordering::Relaxed);
        self.log(format!("extension server listening on 127.0.0.1:{port}"));
        let host = self.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((sock, _)) => {
                        let host = host.clone();
                        tokio::spawn(async move {
                            if let Err(e) = host.clone().handle_conn(sock).await {
                                host.log(format!("extension connection failed: {e:#}"));
                            }
                        });
                    }
                    Err(e) => {
                        host.log(format!("extension server stopped: {e}"));
                        break;
                    }
                }
            }
        });
        Ok(port)
    }

    /// The bound port, or 0 before `start`.
    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Relaxed)
    }

    pub fn has_extensions(&self) -> bool {
        !self.exts.lock().unwrap().is_empty()
    }

    pub fn list(&self) -> Vec<ExtInfo> {
        self.exts.lock().unwrap().iter().map(|c| c.info.clone()).collect()
    }

    fn log(&self, msg: impl Into<String>) {
        let _ = self.sink.send(Event::Ext(ExtEvent::Log(msg.into())));
    }

    fn publish_list(&self) {
        let _ = self.sink.send(Event::Ext(ExtEvent::List(self.list())));
    }

    /// A game session began. Packets the extensions send are delivered through
    /// `to_client` / `to_server`. Returns the session id for `session_end`.
    pub fn session_start(
        &self,
        info: GameInfo,
        to_client: mpsc::UnboundedSender<Packet>,
        to_server: mpsc::UnboundedSender<Packet>,
    ) -> u64 {
        *self.headers.lock().unwrap() = HeaderMap::load();
        let session = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut game = self.game.lock().unwrap();
        if game.is_some() {
            self.broadcast(&Packet::new(to_ext::CONNECTION_END).to_wire());
        }
        *game = Some(Game { session, info, to_client, to_server });
        let start = self.connection_start_msg(game.as_ref().unwrap());
        self.broadcast(&start);
        session
    }

    /// The session ended (no-op if a newer session has replaced it).
    pub fn session_end(&self, session: u64) {
        let mut game = self.game.lock().unwrap();
        if game.as_ref().is_some_and(|g| g.session == session) {
            *game = None;
            self.broadcast(&Packet::new(to_ext::CONNECTION_END).to_wire());
        }
    }

    fn broadcast(&self, msg: &[u8]) {
        for c in self.exts.lock().unwrap().iter() {
            let _ = c.tx.send(msg.to_vec());
        }
    }

    fn connection_start_msg(&self, g: &Game) -> Vec<u8> {
        let mut p = Packet::from_values(
            to_ext::CONNECTION_START,
            &[
                Value::Str(g.info.host.clone()),
                Value::Int(g.info.port as i32),
                Value::Str(g.info.hotel_version.clone()),
                Value::Str(g.info.client_identifier.clone()),
                Value::Str(g.info.client_type.clone()),
            ],
        );
        // Packet infos, so extensions can intercept and build packets by name.
        let headers = self.headers.lock().unwrap();
        let infos: Vec<(u16, &String, bool)> = headers
            .incoming
            .iter()
            .map(|(id, n)| (*id, n, false))
            .chain(headers.outgoing.iter().map(|(id, n)| (*id, n, true)))
            .collect();
        p.push(&Value::Int(infos.len() as i32));
        for (id, name, outgoing) in infos {
            p.push(&Value::Int(id as i32));
            p.push(&Value::Str("NULL".into())); // hash
            p.push(&Value::Str(name.clone()));
            p.push(&Value::Str("NULL".into())); // structure
            p.push(&Value::Bool(outgoing));
            p.push(&Value::Str("hscope".into())); // source
        }
        p.to_wire()
    }

    /// Fire an extension's click trigger.
    pub fn click(&self, id: u64) {
        if let Some(c) = self.exts.lock().unwrap().iter().find(|c| c.info.id == id) {
            let _ = c.tx.send(Packet::new(to_ext::DOUBLE_CLICK).to_wire());
        }
    }

    /// Disconnect an extension (and end its process, if hscope launched it).
    pub fn disconnect(&self, id: u64) {
        let conn = {
            let mut exts = self.exts.lock().unwrap();
            let pos = exts.iter().position(|c| c.info.id == id);
            pos.map(|i| exts.remove(i))
        };
        if let Some(c) = conn {
            // Dropping the last sender closes the writer, which closes the socket.
            c.pending.lock().unwrap().clear();
            if let Some(file) = &c.info.file {
                if let Some(mut p) = self.launched.lock().unwrap().remove(file) {
                    p.kill();
                }
            }
            self.log(format!("stopped extension \"{}\"", c.info.title));
            self.publish_list();
        }
    }

    /// Run a packet past every connected extension in turn.
    pub async fn intercept(&self, dir: Dir, packet: Packet) -> Intercepted {
        let conns: Vec<Arc<Conn>> = self.exts.lock().unwrap().clone();
        let mut out = Intercepted { packet, blocked: false, edited: false };
        if conns.is_empty() {
            return out;
        }
        let index = self.next_index.fetch_add(1, Ordering::Relaxed);
        for c in conns {
            let (otx, orx) = oneshot::channel();
            c.pending.lock().unwrap().insert(index, otx);
            let mut msg = Packet::new(to_ext::PACKET_INTERCEPT);
            push_long(&mut msg, &stringify_message(false, index, dir, out.edited, &out.packet));
            if c.tx.send(msg.to_wire()).is_err() {
                c.pending.lock().unwrap().remove(&index);
                continue;
            }
            let reply = match tokio::time::timeout(INTERCEPT_TIMEOUT, orx).await {
                Ok(Ok(reply)) => reply,
                Ok(Err(_)) => continue, // extension went away
                Err(_) => {
                    c.pending.lock().unwrap().remove(&index);
                    self.log(format!("\"{}\" took too long on a packet; passing it on unchanged", c.info.title));
                    continue;
                }
            };
            match parse_message(&reply) {
                Some((_, blocked, edited, packet)) => {
                    if edited {
                        out.packet = packet;
                        out.edited = true;
                    }
                    if blocked {
                        out.blocked = true;
                        return out;
                    }
                }
                None => self.log(format!("\"{}\" returned a malformed packet; ignored", c.info.title)),
            }
        }
        out
    }

    async fn handle_conn(self: Arc<Self>, sock: TcpStream) -> Result<()> {
        sock.set_nodelay(true).ok();
        let (mut rd, mut wr) = sock.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(bytes) = rx.recv().await {
                if wr.write_all(&bytes).await.is_err() {
                    break;
                }
            }
            let _ = wr.shutdown().await;
        });

        let _ = tx.send(Packet::new(to_ext::INFO_REQUEST).to_wire());
        let first = tokio::time::timeout(Duration::from_secs(10), read_msg(&mut rd))
            .await
            .context("no EXTENSION_INFO within 10s")??;
        if first.header != from_ext::EXTENSION_INFO {
            bail!("expected EXTENSION_INFO, got message {}", first.header);
        }
        let mut info = parse_info(&first).context("bad EXTENSION_INFO")?;
        info.id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let conn = Arc::new(Conn { info, tx, pending: Mutex::new(HashMap::new()) });

        // Register under the game lock so a session starting concurrently is
        // announced exactly once.
        {
            let game = self.game.lock().unwrap();
            self.exts.lock().unwrap().push(conn.clone());
            let _ = conn.tx.send(Packet::from_values(to_ext::INIT, &[Value::Bool(false)]).to_wire());
            if let Some(g) = game.as_ref() {
                let _ = conn.tx.send(self.connection_start_msg(g));
            }
        }
        let i = &conn.info;
        self.log(format!("extension connected: \"{}\" v{} by {}", i.title, i.version, i.author));
        self.publish_list();

        let result = self.read_loop(&conn, &mut rd).await;

        let removed = {
            let mut exts = self.exts.lock().unwrap();
            let before = exts.len();
            exts.retain(|c| !Arc::ptr_eq(c, &conn));
            exts.len() != before
        };
        conn.pending.lock().unwrap().clear();
        if removed {
            if let Some(file) = &conn.info.file {
                self.launched.lock().unwrap().remove(file);
            }
            self.log(format!("extension disconnected: \"{}\"", conn.info.title));
            self.publish_list();
        }
        result
    }

    async fn read_loop(&self, conn: &Arc<Conn>, rd: &mut tokio::net::tcp::OwnedReadHalf) -> Result<()> {
        loop {
            let msg = match read_msg(rd).await {
                Ok(m) => m,
                Err(_) => return Ok(()), // closed
            };
            let mut r = msg.reader();
            match msg.header {
                from_ext::MANIPULATED_PACKET => {
                    let Some(bytes) = read_long(&mut r) else { continue };
                    let Some((index, ..)) = parse_message(&bytes) else {
                        self.log(format!("\"{}\" sent a malformed packet", conn.info.title));
                        continue;
                    };
                    if let Some(waiter) = conn.pending.lock().unwrap().remove(&index) {
                        let _ = waiter.send(bytes);
                    }
                }
                from_ext::REQUEST_FLAGS => {
                    // G-Earth forwards its own command-line flags; hscope has none.
                    let _ = conn.tx.send(Packet::from_values(to_ext::FLAGS_CHECK, &[Value::Int(0)]).to_wire());
                }
                from_ext::SEND_MESSAGE => self.on_send(conn, &msg.body),
                from_ext::PACKET_TO_STRING_REQUEST => {
                    let Some(bytes) = read_long(&mut r) else { continue };
                    let packet = bytes.get(1..).and_then(Packet::from_wire);
                    let (string, expr) = match &packet {
                        Some(p) => (
                            gearth_string(&p.to_wire()),
                            format!("{{h:{}}}{}", p.header, crate::expr::format_values(&crate::packet::guess_values(&p.body))),
                        ),
                        None => (String::new(), String::new()),
                    };
                    let mut reply = Packet::new(to_ext::PACKET_TO_STRING_RESPONSE);
                    push_long(&mut reply, &latin1(&string));
                    push_long(&mut reply, expr.as_bytes());
                    let _ = conn.tx.send(reply.to_wire());
                }
                from_ext::STRING_TO_PACKET_REQUEST => {
                    let Some(bytes) = read_long(&mut r) else { continue };
                    let text = String::from_utf8_lossy(&bytes);
                    let headers = self.headers.lock().unwrap().clone();
                    // An unparseable expression comes back as a corrupted packet
                    // (length prefix 0), which G-Python reports as such.
                    let wire = match crate::expr::parse(&text, &headers, Dir::Out) {
                        Ok(e) => Packet::from_values(e.header, &e.values).to_wire(),
                        Err(err) => {
                            self.log(format!("\"{}\": cannot parse packet {text:?}: {err}", conn.info.title));
                            vec![0, 0, 0, 0, 0, 0]
                        }
                    };
                    let mut s = vec![b'0'];
                    s.extend_from_slice(&wire);
                    let mut reply = Packet::new(to_ext::STRING_TO_PACKET_RESPONSE);
                    push_long(&mut reply, &s);
                    let _ = conn.tx.send(reply.to_wire());
                }
                from_ext::CONSOLE_LOG => {
                    if let Ok(text) = r.read_string() {
                        self.log(format!("[{}] {}", conn.info.title, strip_color(&text)));
                    }
                }
                from_ext::EXTENSION_INFO => {}
                other => self.log(format!("\"{}\" sent unknown message {other}", conn.info.title)),
            }
        }
    }

    /// SEND_MESSAGE: `side` (bool/byte: 1 = to server), int length, framed packet.
    fn on_send(&self, conn: &Conn, body: &[u8]) {
        let mut r = Reader::new(body);
        let parsed = (|| {
            let to_server = r.read_byte().ok()? != 0;
            let n = r.read_int().ok()?;
            let bytes = r.read_bytes(usize::try_from(n).ok()?).ok()?;
            Some((to_server, Packet::from_wire(bytes)?))
        })();
        let Some((to_server, packet)) = parsed else {
            self.log(format!("\"{}\" sent a malformed packet to inject", conn.info.title));
            return;
        };
        let game = self.game.lock().unwrap();
        let Some(g) = game.as_ref() else {
            self.log(format!("\"{}\" tried to send a packet with no game connected", conn.info.title));
            return;
        };
        let _ = if to_server { g.to_server.send(packet) } else { g.to_client.send(packet) };
    }

    /// Stop every extension whose script lives under `dir` (before it is
    /// updated or removed).
    pub fn stop_under(&self, dir: &Path) {
        let dir = std::fs::canonicalize(dir).map(strip_verbatim).unwrap_or_else(|_| dir.to_path_buf());
        let inside = |f: &str| Path::new(f).starts_with(&dir);
        let ids: Vec<u64> = self.list().iter().filter(|i| i.file.as_deref().is_some_and(inside)).map(|i| i.id).collect();
        for id in ids {
            self.disconnect(id);
        }
        self.launched.lock().unwrap().retain(|f, p| {
            if inside(f) {
                p.kill();
                false
            } else {
                true
            }
        });
    }

    /// Disconnect every extension and end every process hscope started.
    pub fn stop_all(&self) {
        let ids: Vec<u64> = self.list().iter().map(|i| i.id).collect();
        for id in ids {
            self.disconnect(id);
        }
        self.stop_launched();
    }

    /// Ends every extension process hscope started.
    pub fn stop_launched(&self) {
        for (_, mut p) in self.launched.lock().unwrap().drain() {
            p.kill();
        }
    }

    /// Start a G-Python extension script, the way G-Earth does: with
    /// `-p <port> -f <file>`. It runs without administrator rights, with its
    /// folder's `.deps` (packages installed from the store) importable.
    pub fn launch(&self, script: &Path) -> Result<()> {
        let port = self.port();
        if port == 0 {
            bail!("extension server is not running");
        }
        let script = &std::fs::canonicalize(script)
            .map(strip_verbatim)
            .with_context(|| format!("cannot find {}", script.display()))?;
        let file = script.display().to_string();
        if let Some(p) = self.launched.lock().unwrap().get_mut(&file) {
            if p.is_running() {
                bail!("{} is already running", script.display());
            }
        }
        let python = crate::launch::find_python()
            .context("Python is not installed. Get it from python.org, then try again")?;
        let dir = script.parent().unwrap_or(Path::new("."));
        let args = vec![
            "-u".to_string(),
            "-c".into(),
            BOOTSTRAP.into(),
            file.clone(),
            "-p".into(),
            port.to_string(),
            "-f".into(),
            file.clone(),
        ];
        let proc = crate::launch::spawn(&python, &args, dir)?;
        self.launched.lock().unwrap().insert(file, proc);
        self.log(format!("launched {}", script.display()));
        Ok(())
    }
}

impl Drop for ExtensionHost {
    fn drop(&mut self) {
        self.stop_launched();
    }
}

/// Folders searched for extension scripts: `%APPDATA%\hscope\extensions`,
/// `extensions` in the working directory, and the nearest `extensions` folder
/// beside the executable or above it (an elevated relaunch starts in
/// System32, and a dev build lives in `target\release`).
pub fn extension_dirs() -> Vec<PathBuf> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let mut dirs = vec![base.join("hscope").join("extensions"), PathBuf::from("extensions")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(found) = exe.ancestors().skip(1).take(4).map(|d| d.join("extensions")).find(|d| d.is_dir()) {
            dirs.push(found);
        }
    }
    dirs
}

/// An extension script found on disk.
#[derive(Clone, Debug)]
pub struct Script {
    pub path: PathBuf,
    /// Display name: the store name, or the file name.
    pub name: String,
    /// Set when it was installed from the store.
    pub store: Option<crate::store::InstalledMeta>,
}

/// Installed extension scripts: `*.py` directly in an extensions folder, or a
/// sub-folder holding a store install, `<folder>.py` or `main.py`.
pub fn installed_scripts() -> Vec<Script> {
    let mut out: Vec<Script> = Vec::new();
    for dir in extension_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let file_name = p.file_name().unwrap().to_string_lossy().into_owned();
            if file_name.starts_with('.') {
                continue; // an install in progress, or a leftover
            }
            if p.is_file() && p.extension().is_some_and(|x| x == "py") {
                out.push(Script { name: file_name, path: p, store: None });
            } else if p.is_dir() {
                if let Some(meta) = crate::store::read_meta(&p) {
                    let script = p.join(&meta.entry);
                    if script.is_file() {
                        out.push(Script { name: meta.name.clone(), path: script, store: Some(meta) });
                    }
                } else if let Some(s) = [format!("{file_name}.py"), "main.py".into()].iter().map(|f| p.join(f)).find(|f| f.is_file()) {
                    out.push(Script { name: s.file_name().unwrap().to_string_lossy().into_owned(), path: s, store: None });
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|s| seen.insert(std::fs::canonicalize(&s.path).unwrap_or_else(|_| s.path.clone())));
    for s in &mut out {
        if let Ok(c) = std::fs::canonicalize(&s.path) {
            s.path = strip_verbatim(c);
        }
    }
    out
}

/// `\\?\C:\x` -> `C:\x`, so paths display and pass to Python cleanly.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p,
    }
}

async fn read_msg(rd: &mut tokio::net::tcp::OwnedReadHalf) -> Result<Packet> {
    let mut len = [0u8; 4];
    rd.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    if !(2..=MAX_MESSAGE).contains(&n) {
        bail!("bad message length {n}");
    }
    let mut buf = vec![0u8; n];
    rd.read_exact(&mut buf).await?;
    Ok(Packet { header: u16::from_be_bytes([buf[0], buf[1]]), body: buf[2..].to_vec() })
}

fn parse_info(msg: &Packet) -> Option<ExtInfo> {
    let mut r = msg.reader();
    let title = r.read_string().ok()?;
    let author = r.read_string().ok()?;
    let version = r.read_string().ok()?;
    let description = r.read_string().ok()?;
    let click_trigger = r.read_bool().ok()?;
    let has_file = r.read_bool().ok()?;
    let file = r.read_string().ok()?;
    // Remaining fields (cookie, can_leave, can_delete) are not needed here.
    Some(ExtInfo { id: 0, title, author, version, description, click_trigger, file: has_file.then_some(file) })
}

/// A string with a 4-byte length (G-Earth's "long string").
fn push_long(p: &mut Packet, bytes: &[u8]) {
    p.body.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    p.body.extend_from_slice(bytes);
}

fn read_long(r: &mut Reader) -> Option<Vec<u8>> {
    let n = usize::try_from(r.read_int().ok()?).ok()?;
    Some(r.read_bytes(n).ok()?.to_vec())
}

/// G-Earth's stringified HMessage, as raw ISO-8859-1 bytes.
fn stringify_message(blocked: bool, index: u64, dir: Dir, edited: bool, p: &Packet) -> Vec<u8> {
    let dir = match dir {
        Dir::In => "TOCLIENT",
        Dir::Out => "TOSERVER",
    };
    let mut s = format!("{}\t{index}\t{dir}\t{}", blocked as u8, edited as u8).into_bytes();
    s.extend_from_slice(&p.to_wire());
    s
}

/// Inverse of `stringify_message`: (index, blocked, edited, packet).
fn parse_message(bytes: &[u8]) -> Option<(u64, bool, bool, Packet)> {
    let mut parts = bytes.splitn(4, |&b| b == b'\t');
    let blocked = parts.next()? == b"1";
    let index = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
    let _dir = parts.next()?;
    let rest = parts.next()?;
    let edited = *rest.first()? == b'1';
    Some((index, blocked, edited, Packet::from_wire(&rest[1..])?))
}

/// G-Earth's bracketed packet text: printable ASCII as-is, other bytes `[n]`.
fn gearth_string(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| if (0x20..0x7f).contains(&b) && b != b'[' && b != b']' { (b as char).to_string() } else { format!("[{b}]") })
        .collect()
}

fn latin1(s: &str) -> Vec<u8> {
    s.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect()
}

/// G-Python console lines start with a colour tag, e.g. `[green]`.
fn strip_color(s: &str) -> &str {
    match s.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((tag, rest)) if !tag.is_empty() && tag.chars().all(|c| c.is_ascii_alphabetic()) => rest,
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_roundtrip() {
        let p = Packet::from_values(2580, &[Value::Str("hi\tthere".into()), Value::Int(0)]);
        let s = stringify_message(false, 42, Dir::Out, false, &p);
        assert!(s.starts_with(b"0\t42\tTOSERVER\t0"));
        let (index, blocked, edited, back) = parse_message(&s).unwrap();
        assert_eq!((index, blocked, edited), (42, false, false));
        assert_eq!(back, p);
    }

    #[test]
    fn helpers() {
        assert_eq!(strip_color("[green]hello"), "hello");
        assert_eq!(strip_color("[x y] hi"), "[x y] hi");
        assert_eq!(gearth_string(&[0, 0, 0, 2, 10, 20]), "[0][0][0][2][10][20]");
    }
}
