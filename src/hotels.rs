//! The Habbo hotels the AIR client can connect to, and the user's choice.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The AIR client's game port (the same for every hotel).
pub const GAME_PORT: u16 = 30000;

pub struct Hotel {
    /// Short code, as in the client's `-server hh<code>` argument.
    pub code: &'static str,
    pub name: &'static str,
    pub host: &'static str,
}

pub const HOTELS: &[Hotel] = &[
    Hotel { code: "us", name: "Habbo.com", host: "game-us.habbo.com" },
    Hotel { code: "br", name: "Habbo.com.br", host: "game-br.habbo.com" },
    Hotel { code: "de", name: "Habbo.de", host: "game-de.habbo.com" },
    Hotel { code: "es", name: "Habbo.es", host: "game-es.habbo.com" },
    Hotel { code: "fi", name: "Habbo.fi", host: "game-fi.habbo.com" },
    Hotel { code: "fr", name: "Habbo.fr", host: "game-fr.habbo.com" },
    Hotel { code: "it", name: "Habbo.it", host: "game-it.habbo.com" },
    Hotel { code: "nl", name: "Habbo.nl", host: "game-nl.habbo.com" },
    Hotel { code: "tr", name: "Habbo.com.tr", host: "game-tr.habbo.com" },
];

pub fn find(code: &str) -> &'static Hotel {
    HOTELS.iter().find(|h| h.code == code).unwrap_or(&HOTELS[0])
}

/// Settings remembered between runs, in `%APPDATA%\hscope\settings.json`.
#[derive(Serialize, Deserialize)]
pub struct Settings {
    pub hotel: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { hotel: HOTELS[0].code.into() }
    }
}

impl Settings {
    fn path() -> PathBuf {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        base.join("hscope").join("settings.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let p = Self::path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, serde_json::to_string_pretty(self).unwrap());
    }
}
