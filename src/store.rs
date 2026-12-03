//! The extension store: a catalogue on GitHub (h-scope/hscope-store) listing
//! reviewed extensions, each pinned to one commit of its author's repository
//! with a SHA-256 per file. Installing downloads exactly those files, checks
//! them, installs the extension's Python packages into its own `.deps` folder,
//! and only then replaces any older version.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const INDEX_URL: &str = "https://raw.githubusercontent.com/h-scope/hscope-store/main/index.json";
/// Where people go to publish an extension.
pub const STORE_PAGE: &str = "https://github.com/h-scope/hscope-store#publishing-an-extension";
/// Marks a folder as installed from the store.
const META_FILE: &str = ".hscope-store.json";
const MAX_TOTAL: usize = 5 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct Listing {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub version: String,
    #[serde(default)]
    pub homepage: Option<String>,
    pub repo: String,
    pub commit: String,
    #[serde(default)]
    pub root: Option<String>,
    pub files: Vec<FileRef>,
    pub entry: String,
    #[serde(default)]
    pub requirements: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FileRef {
    pub path: String,
    pub sha256: String,
}

#[derive(Deserialize)]
struct Index {
    format: u32,
    extensions: Vec<Listing>,
}

/// What hscope records about a store install, in `<folder>/.hscope-store.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledMeta {
    pub id: String,
    pub name: String,
    pub version: String,
    pub entry: String,
}

/// Store installs live in `%APPDATA%\hscope\extensions\<id>`.
pub fn install_root() -> PathBuf {
    crate::extensions::extension_dirs().remove(0)
}

pub fn installed(id: &str) -> Option<InstalledMeta> {
    read_meta(&install_root().join(id))
}

pub fn read_meta(dir: &Path) -> Option<InstalledMeta> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(META_FILE)).ok()?).ok()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(30)).user_agent("hscope").build()
}

/// Download the catalogue. Listings that fail the safety checks are dropped.
pub fn fetch_index() -> Result<Vec<Listing>> {
    let text = agent().get(INDEX_URL).call().map_err(|e| anyhow!("cannot reach the store ({e})"))?.into_string()?;
    let index: Index = serde_json::from_str(&text).context("the store returned unexpected data")?;
    if index.format != 1 {
        bail!("this store needs a newer hscope");
    }
    Ok(index.extensions.into_iter().filter(|l| check(l).is_ok()).collect())
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A relative path with no `..`, drive letters or empty parts.
fn safe_rel(p: &str) -> bool {
    !p.is_empty() && !p.starts_with('/') && !p.contains(':') && !p.contains('\\') && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
}

/// The path a file is installed to, relative to the extension's folder.
fn install_path<'a>(l: &Listing, f: &'a FileRef) -> Option<&'a str> {
    let rel = match l.root.as_deref().map(|r| r.trim_matches('/')).filter(|r| !r.is_empty()) {
        Some(root) => f.path.strip_prefix(root)?.strip_prefix('/')?,
        None => f.path.as_str(),
    };
    safe_rel(rel).then_some(rel)
}

/// The same rules the store's own checks apply, enforced again here.
fn check(l: &Listing) -> Result<()> {
    let id_ok = (2..=40).contains(&l.id.len())
        && l.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !l.id.starts_with('-');
    if !id_ok {
        bail!("bad id");
    }
    let repo_ok = l.repo.split('/').count() == 2 && l.repo.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-._".contains(&b));
    if !repo_ok || !is_hex(&l.commit, 40) || l.files.is_empty() || l.files.len() > 50 {
        bail!("bad source");
    }
    for f in &l.files {
        if !is_hex(&f.sha256, 64) || install_path(l, f).is_none() {
            bail!("bad file {}", f.path);
        }
    }
    if !l.entry.ends_with(".py") || !l.files.iter().any(|f| install_path(l, f) == Some(l.entry.as_str())) {
        bail!("bad entry");
    }
    let req_ok = |r: &String| {
        (r.contains("==") || r.contains(">=") || r.contains("~="))
            && r.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-=<>~!*+[],".contains(&b))
    };
    if !l.requirements.iter().all(req_ok) {
        bail!("bad requirement");
    }
    Ok(())
}

/// Install (or update to) `l`. The extension must not be running.
pub fn install(l: &Listing) -> Result<()> {
    check(l)?;
    let python = crate::launch::find_python();
    if !l.requirements.is_empty() && python.is_none() {
        bail!("{} needs Python. Get it from python.org, then try again", l.name);
    }
    let root = install_root();
    std::fs::create_dir_all(&root)?;
    let final_dir = root.join(&l.id);
    let tmp = root.join(format!(".{}.partial", l.id));
    let _ = std::fs::remove_dir_all(&tmp);
    let result = (|| -> Result<()> {
        let agent = agent();
        let mut total = 0usize;
        for f in &l.files {
            let url = format!("https://raw.githubusercontent.com/{}/{}/{}", l.repo, l.commit, f.path);
            let mut data = Vec::new();
            agent
                .get(&url)
                .call()
                .map_err(|e| anyhow!("downloading {}: {e}", f.path))?
                .into_reader()
                .take((MAX_TOTAL - total + 1) as u64)
                .read_to_end(&mut data)?;
            total += data.len();
            if total > MAX_TOTAL {
                bail!("the download is larger than the store allows");
            }
            let hash: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
            if hash != f.sha256 {
                bail!("{} does not match the reviewed version; not installing", f.path);
            }
            let dest = tmp.join(install_path(l, f).unwrap());
            std::fs::create_dir_all(dest.parent().unwrap())?;
            std::fs::write(&dest, &data)?;
        }
        if !l.requirements.is_empty() {
            crate::launch::pip_install(python.as_deref().unwrap(), &tmp.join(".deps"), &l.requirements)?;
        }
        let meta = InstalledMeta { id: l.id.clone(), name: l.name.clone(), version: l.version.clone(), entry: l.entry.clone() };
        std::fs::write(tmp.join(META_FILE), serde_json::to_string_pretty(&meta)?)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }

    // Swap the new version in.
    let old = root.join(format!(".{}.old", l.id));
    let _ = std::fs::remove_dir_all(&old);
    if final_dir.exists() {
        std::fs::rename(&final_dir, &old).context("the old version is in use; stop the extension and try again")?;
    }
    if let Err(e) = std::fs::rename(&tmp, &final_dir) {
        let _ = std::fs::rename(&old, &final_dir);
        return Err(e).context("finishing the install");
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Remove a store-installed extension. It must not be running.
pub fn uninstall(id: &str) -> Result<()> {
    let dir = install_root().join(id);
    if read_meta(&dir).is_none() {
        bail!("{id} was not installed from the store");
    }
    std::fs::remove_dir_all(&dir).context("the extension is in use; stop it and try again")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing() -> Listing {
        serde_json::from_str(
            r#"{"id":"caesar","name":"Caesar","author":"a","description":"d","version":"1.0",
                "repo":"h-scope/hscope","commit":"d1071a25721a72f74dce627c1fc667d21f9c6a7e",
                "root":"extensions/caesar",
                "files":[{"path":"extensions/caesar/caesar.py","sha256":"3e53f3634b5e425a3f36f853509adf6173bc357500a1a276b3774fa01c82c16c"}],
                "entry":"caesar.py","requirements":["g-python==0.1.6"]}"#,
        )
        .unwrap()
    }

    #[test]
    fn accepts_good_listing() {
        assert!(check(&listing()).is_ok());
    }

    #[test]
    fn rejects_escaping_paths_and_loose_requirements() {
        let mut l = listing();
        l.files.push(FileRef { path: "extensions/caesar/../../evil.py".into(), sha256: "0".repeat(64) });
        assert!(check(&l).is_err());
        let mut l = listing();
        l.root = None;
        l.files[0].path = "../evil.py".into();
        assert!(check(&l).is_err());
        let mut l = listing();
        l.requirements = vec!["requests".into()];
        assert!(check(&l).is_err());
        let mut l = listing();
        l.id = "../x".into();
        assert!(check(&l).is_err());
    }
}
