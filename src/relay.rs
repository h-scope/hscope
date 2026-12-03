//! Relay with memory-scraped decryption — the G-Earth approach.
//!
//! The proxy never touches the handshake: client and server negotiate the real
//! RC4 key as usual and the proxy relays the raw bytes until it can decrypt.
//! Once it holds the key, packets pass through the extensions (which may edit,
//! block or inject) and are re-encrypted toward the server. On the
//! client->server leg it tracks the plaintext handshake; the first packet after
//! CompleteDiffieHandshake is encrypted, so it scrapes the client's memory for
//! the RC4 S-box, locks onto the stream, and decrypts everything after. The
//! server->client leg is plaintext on this build (serverClientEncryption=false),
//! so it is framed directly.

#![cfg(windows)]

use crate::crypto::Rc4;
use crate::extensions::{ExtensionHost, GameInfo};
use crate::headers::{Dir, HeaderMap};
use crate::packet::{self, FrameBuffer, Packet};
use crate::{lockon, memscan, Event, EventSink, LogEntry};
use anyhow::{Context, Result};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub struct RelayCtx {
    pub headers: HeaderMap,
    pub process: String,
    pub seq: AtomicU64,
    pub sink: EventSink,
    /// Extensions that see (and may edit, block or inject) the traffic.
    pub extensions: Arc<ExtensionHost>,
    /// Reported to extensions on connection start.
    pub game_host: String,
    pub game_port: u16,
    pub release: String,
}

impl RelayCtx {
    pub fn status(&self, msg: impl Into<String>) {
        let _ = self.sink.send(Event::Status(msg.into()));
    }
}

/// Ends the extensions' view of a session when the relay is done with it.
struct SessionGuard(Arc<ExtensionHost>, u64);
impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.0.session_end(self.1);
    }
}

/// Bridge one client connection to the real server. Traffic is decoded, run
/// past the extensions, and re-encoded (and re-encrypted) on the way out.
pub async fn handle_client(client: TcpStream, upstream: &str, ctx: &Arc<RelayCtx>) -> Result<()> {
    let server = TcpStream::connect(upstream).await.with_context(|| format!("dialing {upstream}"))?;
    client.set_nodelay(true).ok();
    server.set_nodelay(true).ok();
    let (mut cr, mut cw) = client.into_split();
    let (mut sr, mut sw) = server.into_split();

    // Packets extensions want to send.
    let (inject_srv_tx, mut inject_srv) = mpsc::unbounded_channel::<Packet>();
    let (inject_cli_tx, mut inject_cli) = mpsc::unbounded_channel::<Packet>();
    let info = GameInfo {
        host: ctx.game_host.clone(),
        port: ctx.game_port,
        hotel_version: ctx.release.clone(),
        client_identifier: String::new(),
        client_type: "FLASH".into(),
    };
    let session = ctx.extensions.session_start(info, inject_cli_tx, inject_srv_tx);
    let _guard = SessionGuard(ctx.extensions.clone(), session);

    let ctx_out = ctx.clone();
    let to_server = tokio::spawn(async move {
        let mut dec = ClientDecoder::new(ctx_out.clone());
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let out = tokio::select! {
                r = cr.read(&mut buf) => match r {
                    Ok(0) | Err(_) => break,
                    Ok(n) => dec.feed(&buf[..n]).await,
                },
                Some(p) = inject_srv.recv() => match dec.inject(&p) {
                    Some(bytes) => {
                        log_packet(&ctx_out, Dir::Out, &p, Some("injected"));
                        bytes
                    }
                    None => {
                        ctx_out.status("cannot send to server yet: the RC4 key has not been recovered");
                        continue;
                    }
                },
            };
            if !out.is_empty() && sw.write_all(&out).await.is_err() {
                break;
            }
        }
        let _ = sw.shutdown().await;
    });

    // Server->client is plaintext on this build, so it is framed directly.
    let ctx_in = ctx.clone();
    let to_client = tokio::spawn(async move {
        let mut fb = FrameBuffer::default();
        let mut raw = false;
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let out = tokio::select! {
                r = sr.read(&mut buf) => match r {
                    Ok(0) | Err(_) => break,
                    Ok(n) if raw => buf[..n].to_vec(),
                    Ok(n) => {
                        fb.push(&buf[..n]);
                        let mut out = Vec::new();
                        while let Some(p) = fb.next_packet() {
                            if let Some(p) = run_extensions(&ctx_in, Dir::In, p).await {
                                out.extend_from_slice(&p.to_wire());
                            }
                        }
                        if fb.is_desynced() {
                            // Not framed the way we expect: stop decoding, keep relaying.
                            ctx_in.status("server stream is not framed as expected; relaying it undecoded");
                            out.extend(fb.take_all());
                            raw = true;
                        }
                        out
                    }
                },
                Some(p) = inject_cli.recv() => {
                    log_packet(&ctx_in, Dir::In, &p, Some("injected"));
                    p.to_wire()
                }
            };
            if !out.is_empty() && cw.write_all(&out).await.is_err() {
                break;
            }
        }
        let _ = cw.shutdown().await;
    });

    let _ = tokio::join!(to_server, to_client);
    ctx.status("session closed");
    Ok(())
}

/// Log a packet and run it past the extensions; None if one blocked it.
async fn run_extensions(ctx: &RelayCtx, dir: Dir, p: Packet) -> Option<Packet> {
    if !ctx.extensions.has_extensions() {
        log_packet(ctx, dir, &p, None);
        return Some(p);
    }
    let r = ctx.extensions.intercept(dir, p).await;
    let note = if r.blocked {
        Some("blocked")
    } else if r.edited {
        Some("edited")
    } else {
        None
    };
    log_packet(ctx, dir, &r.packet, note);
    (!r.blocked).then_some(r.packet)
}

enum Phase {
    /// Relaying/parsing the plaintext handshake packets.
    Handshake,
    /// Collecting the first encrypted bytes, trying to lock on.
    Capturing { cipher: Vec<u8> },
    /// Locked on: decrypting the client's stream with `dec`, and encrypting
    /// what goes to the server with `enc`. They start equal and drift apart
    /// once extensions change packet sizes or inject packets. `sent_prefix`
    /// counts bytes of a packet already relayed as-is before lock-on.
    Decrypting { dec: Rc4, enc: Rc4, fb: FrameBuffer, sent_prefix: usize },
    /// Gave up locking on; stop decoding (traffic still relays).
    Failed,
}

struct ClientDecoder {
    ctx: Arc<RelayCtx>,
    phase: Phase,
    handshake: FrameBuffer,
    seen_complete_dh: bool,
}

impl ClientDecoder {
    fn new(ctx: Arc<RelayCtx>) -> Self {
        Self { ctx, phase: Phase::Handshake, handshake: FrameBuffer::default(), seen_complete_dh: false }
    }

    /// Is this the client's CompleteDiffieHandshake, the last plaintext packet?
    /// Header ids change with every client build, so recognise it by shape too:
    /// its body is a single string holding the RSA-encrypted DH key in hex.
    fn is_complete_dh(&self, p: &Packet) -> bool {
        if self.ctx.headers.id(Dir::Out, "CompleteDiffieHandshake") == Some(p.header)
            || self.ctx.headers.id(Dir::Out, "CompleteDiffieHandshakeMessageComposer") == Some(p.header)
        {
            return true;
        }
        let mut r = p.reader();
        matches!(r.read_string(), Ok(s) if r.remaining() == 0 && s.len() >= 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// Take bytes from the client; return the bytes to send to the server.
    async fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        match &mut self.phase {
            Phase::Handshake => {
                self.handshake.push(data);
                if self.handshake.is_desynced() {
                    // Encrypted bytes arrived but the handshake end was not recognised.
                    self.ctx.status("outgoing traffic is encrypted but the handshake was not recognised; not decoding it");
                    self.phase = Phase::Failed;
                    return data.to_vec();
                }
                while let Some(p) = self.handshake.next_packet() {
                    log_packet(&self.ctx, Dir::Out, &p, None);
                    if self.is_complete_dh(&p) {
                        self.seen_complete_dh = true;
                        break;
                    }
                }
                if self.seen_complete_dh {
                    // Anything still buffered is the first ciphertext.
                    let leftover = self.handshake.take_all();
                    self.phase = Phase::Capturing { cipher: leftover };
                    self.try_lock();
                }
                data.to_vec()
            }
            Phase::Capturing { cipher } => {
                cipher.extend_from_slice(data);
                self.try_lock();
                data.to_vec()
            }
            Phase::Decrypting { dec, enc, fb, sent_prefix } => {
                let mut plain = data.to_vec();
                dec.apply(&mut plain);
                fb.push(&plain);
                let mut out = Vec::new();
                while let Some(p) = fb.next_packet() {
                    if *sent_prefix > 0 {
                        // Began before lock-on and already partly sent as-is:
                        // send the rest unchanged.
                        log_packet(&self.ctx, Dir::Out, &p, None);
                        out.extend_from_slice(&p.to_wire()[*sent_prefix..]);
                        *sent_prefix = 0;
                    } else if let Some(p) = run_extensions(&self.ctx, Dir::Out, p).await {
                        out.extend_from_slice(&p.to_wire());
                    }
                }
                enc.apply(&mut out);
                out
            }
            Phase::Failed => data.to_vec(),
        }
    }

    /// Encrypt an extension's packet for the server, if we hold the key.
    fn inject(&mut self, p: &Packet) -> Option<Vec<u8>> {
        match &mut self.phase {
            // Only between whole packets, or the server would see a spliced frame.
            Phase::Decrypting { enc, fb, sent_prefix: 0, .. } if fb.is_empty() => {
                let mut bytes = p.to_wire();
                enc.apply(&mut bytes);
                Some(bytes)
            }
            _ => None,
        }
    }

    fn try_lock(&mut self) {
        let Phase::Capturing { cipher } = &self.phase else { return };
        if cipher.len() < 6 {
            return; // need at least one framed packet's worth
        }
        let pid = match memscan::find_process(&self.ctx.process) {
            Ok(p) => p,
            Err(e) => {
                self.ctx.status(format!("lock-on failed: {e}"));
                self.phase = Phase::Failed;
                return;
            }
        };
        self.ctx.status(format!("first encrypted packet seen; scanning {} (pid {pid}) for the RC4 key...", self.ctx.process));
        let t = std::time::Instant::now();
        let sboxes: Vec<[u8; 256]> = match memscan::scan_rc4_sboxes(pid) {
            Ok(c) => c.into_iter().map(|c| c.sbox).collect(),
            Err(e) => {
                self.ctx.status(format!("memory scan failed: {e}"));
                self.phase = Phase::Failed;
                return;
            }
        };
        match lockon::lock_on_with(cipher, &sboxes, lockon::plausible_prefix) {
            Some(lock) => {
                self.ctx.status(format!("key recovered from {} candidate(s) in {:?} — decrypting", sboxes.len(), t.elapsed()));
                // Everything captured so far has already been relayed as-is;
                // decrypt it for the log, then take over the stream.
                let mut dec = lock.fresh;
                let mut plain = cipher.clone();
                dec.apply(&mut plain);
                let mut fb = FrameBuffer::default();
                fb.push(&plain);
                while let Some(p) = fb.next_packet() {
                    log_packet(&self.ctx, Dir::Out, &p, None);
                }
                // The server's keystream is exactly where the client's is.
                let enc = dec.clone();
                let sent_prefix = fb.len();
                self.phase = Phase::Decrypting { dec, enc, fb, sent_prefix };
            }
            None => {
                // Keep collecting; a longer sample may lock on. Give up past 4 KiB.
                if cipher.len() > 4096 {
                    self.ctx.status(format!("could not recover the key from {} candidate(s); is the client in a room?", sboxes.len()));
                    self.phase = Phase::Failed;
                }
            }
        }
    }
}

fn log_packet(ctx: &RelayCtx, dir: Dir, pkt: &Packet, note: Option<&'static str>) {
    let seq = ctx.seq.fetch_add(1, Ordering::Relaxed);
    let name = ctx.headers.name(dir, pkt.header).map(str::to_string);
    let values = crate::expr::format_values(&packet::guess_values(&pkt.body));
    let _ = ctx.sink.send(Event::Packet(LogEntry {
        seq,
        dir,
        header: pkt.header,
        name,
        values,
        note,
        body: pkt.body.clone(),
        at: chrono::Local::now(),
    }));
}
