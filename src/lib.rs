//! hscope: a Habbo AIR packet logger in Rust, in the vein of G-Earth: a relay
//! that decodes the client's traffic, a packet log, an auto-updated header
//! map, and G-Earth-compatible (G-Python) extensions.

pub mod crypto;
#[cfg(windows)]
pub mod elevate;
pub mod expr;
pub mod extensions;
pub mod headers;
pub mod hotels;
pub mod launch;
#[cfg(windows)]
pub mod hosts;
pub mod lockon;
#[cfg(windows)]
pub mod memscan;
pub mod packet;
#[cfg(windows)]
pub mod relay;
pub mod store;
pub mod sulek;

/// A logged packet, either direction, with the moment it was seen.
#[derive(Clone, Debug)]
pub struct LogEntry {
    pub seq: u64,
    pub dir: headers::Dir,
    pub header: u16,
    pub name: Option<String>,
    pub values: String,
    /// What extensions did to it: "edited", "blocked", "injected" — or None.
    pub note: Option<&'static str>,
    pub body: Vec<u8>,
    pub at: chrono::DateTime<chrono::Local>,
}

/// Events the relay emits to whatever is driving it (the UI, or the CLI printer).
#[derive(Clone, Debug)]
pub enum Event {
    /// A human-readable status change (listening, connected, locked on, closed).
    Status(String),
    /// A decoded packet.
    Packet(LogEntry),
    /// A notice for the user that is not about the relay (e.g. header updates).
    Info(String),
    /// Extension activity (connects, console output).
    Ext(extensions::ExtEvent),
}

/// Where the relay sends its events.
pub type EventSink = std::sync::mpsc::Sender<Event>;
