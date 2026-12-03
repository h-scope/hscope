//! Keeps the header map in step with the installed Habbo client.
//!
//! Header ids change with every client build. The build ("release") is read
//! from the installed client's HabboAir.swf; when it differs from the release
//! the saved map was made for, the names for that release are fetched from
//! Sulek (sulek.dev, the public header database G-Earth uses) and saved.
//! Only the public release name is sent.

use crate::headers::HeaderMap;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::PathBuf;

/// What `update_headers` did.
pub enum Outcome {
    /// Fetched and saved names for a new release.
    Updated { release: String, count: usize },
    /// The saved map already matches the installed client.
    Current { release: String },
}

/// Where the Habbo Launcher keeps AIR client builds (one numbered folder each).
fn launcher_air_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Habbo Launcher").join("downloads").join("air")
}

/// The release of the newest installed client, e.g. `WIN63-202611201617-120873662`.
pub fn installed_release() -> Result<String> {
    let dir = launcher_air_dir();
    let swf = std::fs::read_dir(&dir)
        .with_context(|| format!("Habbo client not found in {}", dir.display()))?
        .flatten()
        .map(|e| e.path().join("HabboAir.swf"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max()
        .map(|(_, p)| p)
        .ok_or_else(|| anyhow!("no HabboAir.swf under {}", dir.display()))?;
    let raw = std::fs::read(&swf).with_context(|| format!("reading {}", swf.display()))?;
    let body = match raw.get(..3) {
        Some(b"CWS") => {
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(&raw[8..]).read_to_end(&mut out).context("decompressing HabboAir.swf")?;
            out
        }
        Some(b"FWS") => raw[8..].to_vec(),
        _ => bail!("{} is not a SWF this can read", swf.display()),
    };
    let re = regex::bytes::Regex::new(r"WIN63-\d{12}-\d+").unwrap();
    let m = re.find(&body).ok_or_else(|| anyhow!("no release string in {}", swf.display()))?;
    Ok(String::from_utf8_lossy(m.as_bytes()).into_owned())
}

/// Fetch header names for `release` from Sulek. Names lose their
/// `MessageComposer` / `MessageEvent` / `Composer` / `Event` suffix
/// (`ChatMessageComposer` -> `Chat`) unless that would make two names clash.
pub fn fetch_headers(release: &str) -> Result<HeaderMap> {
    let url = format!("https://api.sulek.dev/releases/{release}/messages");
    let text = ureq::get(&url)
        .timeout(std::time::Duration::from_secs(15))
        .call()
        .map_err(|e| anyhow!("Sulek has no names for {release} yet ({e})"))?
        .into_string()?;
    let v: serde_json::Value = serde_json::from_str(&text).context("Sulek returned unexpected data")?;
    let side = |key: &str| -> Result<BTreeMap<u16, String>> {
        let list = v["messages"][key].as_array().ok_or_else(|| anyhow!("Sulek response has no {key} list"))?;
        let entries: Vec<(u16, String)> = list
            .iter()
            .filter_map(|m| Some((u16::try_from(m["id"].as_u64()?).ok()?, m["name"].as_str()?.to_string())))
            .collect();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for (_, n) in &entries {
            *counts.entry(short_name(n).to_string()).or_default() += 1;
        }
        Ok(entries
            .into_iter()
            .map(|(id, n)| {
                let s = short_name(&n);
                let name = if counts[s] == 1 { s.to_string() } else { n.clone() };
                (id, name)
            })
            .collect())
    };
    let map = HeaderMap { incoming: side("incoming")?, outgoing: side("outgoing")?, release: Some(release.to_string()) };
    if map.incoming.is_empty() && map.outgoing.is_empty() {
        bail!("Sulek returned no names for {release}");
    }
    Ok(map)
}

fn short_name(name: &str) -> &str {
    for suffix in ["MessageComposer", "MessageEvent", "Composer", "Event"] {
        if let Some(s) = name.strip_suffix(suffix) {
            if !s.is_empty() {
                return s;
            }
        }
    }
    name
}

/// Make sure the saved header map matches the installed client, fetching new
/// names if it changed. On failure the saved map is left as it is.
pub fn update_headers() -> Result<Outcome> {
    let release = installed_release()?;
    if HeaderMap::load().release.as_deref() == Some(release.as_str()) {
        return Ok(Outcome::Current { release });
    }
    let map = fetch_headers(&release)?;
    let count = map.incoming.len() + map.outgoing.len();
    map.save().context("saving headers.json")?;
    Ok(Outcome::Updated { release, count })
}

/// `update_headers` as a one-line message for the UI.
pub fn update_headers_message() -> String {
    match update_headers() {
        Ok(Outcome::Updated { release, count }) => format!("packet names updated for Habbo {release} ({count} names)"),
        Ok(Outcome::Current { release }) => format!("packet names are up to date for Habbo {release}"),
        Err(e) => format!("could not update packet names: {e:#} (using the saved ones)"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn short_names() {
        assert_eq!(super::short_name("ChatMessageComposer"), "Chat");
        assert_eq!(super::short_name("ChatMessageEvent"), "Chat");
        assert_eq!(super::short_name("GetMySanctionStatus"), "GetMySanctionStatus");
        assert_eq!(super::short_name("Event"), "Event");
    }
}
