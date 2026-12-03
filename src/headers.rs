//! Header id <-> name map, per direction. Stored as JSON in
//! `%APPDATA%\hscope\headers.json` and editable from the UI.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    /// Server -> client.
    In,
    /// Client -> server.
    Out,
}

impl Dir {
    pub fn as_str(self) -> &'static str {
        match self {
            Dir::In => "in",
            Dir::Out => "out",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HeaderMap {
    #[serde(default)]
    pub incoming: BTreeMap<u16, String>,
    #[serde(default)]
    pub outgoing: BTreeMap<u16, String>,
    /// The client release these names are for (set when fetched from Sulek).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
}

impl HeaderMap {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        base.join("hscope").join("headers.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let p = Self::path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(p, serde_json::to_string_pretty(self).unwrap())
    }

    fn side(&self, dir: Dir) -> &BTreeMap<u16, String> {
        match dir {
            Dir::In => &self.incoming,
            Dir::Out => &self.outgoing,
        }
    }

    pub fn name(&self, dir: Dir, id: u16) -> Option<&str> {
        self.side(dir).get(&id).map(String::as_str)
    }

    pub fn id(&self, dir: Dir, name: &str) -> Option<u16> {
        self.side(dir).iter().find(|(_, n)| n.eq_ignore_ascii_case(name)).map(|(id, _)| *id)
    }

    /// Set or clear (empty name) a header's name.
    pub fn set(&mut self, dir: Dir, id: u16, name: &str) {
        let side = match dir {
            Dir::In => &mut self.incoming,
            Dir::Out => &mut self.outgoing,
        };
        let name = name.trim();
        if name.is_empty() {
            side.remove(&id);
        } else {
            side.insert(id, name.to_string());
        }
    }
}
