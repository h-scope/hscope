//! Automatic connection capture: resolve the real server, then redirect the
//! game host to the local proxy by managing a marked block in the Windows hosts
//! file. Added on Connect, removed on Disconnect — so the only user action is
//! clicking Connect (the app already runs elevated for memory reads).

#![cfg(windows)]

use anyhow::{anyhow, bail, Context, Result};
use std::net::ToSocketAddrs;
use std::path::PathBuf;

const BEGIN: &str = "# >>> hscope begin >>>";
const END: &str = "# <<< hscope end <<<";

fn hosts_path() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("drivers").join("etc").join("hosts")
}

/// Resolve the real server IP via the system resolver. Call this AFTER removing
/// any stale redirect, so it doesn't resolve our own 127.0.0.1 entry.
pub fn resolve_real_ip(host: &str, port: u16) -> Result<String> {
    let addr = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("resolving {host}"))?
        .find(|a| a.is_ipv4())
        .ok_or_else(|| anyhow!("no IPv4 address for {host}"))?;
    let ip = addr.ip().to_string();
    if ip.starts_with("127.") {
        bail!("{host} resolves to {ip} — a stale redirect is still in the hosts file");
    }
    Ok(ip)
}

fn read_hosts() -> Result<String> {
    std::fs::read_to_string(hosts_path()).context("reading hosts file")
}

fn write_hosts(contents: &str) -> Result<()> {
    std::fs::write(hosts_path(), contents)
        .context("writing hosts file — are you running as administrator?")
}

/// Strip any existing hscope block from the hosts file.
pub fn remove_redirect() -> Result<()> {
    let text = match read_hosts() {
        Ok(t) => t,
        Err(_) => return Ok(()),
    };
    if !text.contains(BEGIN) {
        return Ok(());
    }
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    for line in text.lines() {
        if line.trim() == BEGIN {
            skipping = true;
            continue;
        }
        if line.trim() == END {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    write_hosts(&out)?;
    flush_dns();
    Ok(())
}

/// Redirect `hosts` (one or more hostnames) to 127.0.0.1. Replaces any existing
/// block first.
pub fn add_redirect(hostnames: &[&str]) -> Result<()> {
    remove_redirect()?;
    let mut text = read_hosts().unwrap_or_default();
    if !text.ends_with('\n') {
        text.push_str("\r\n");
    }
    text.push_str(BEGIN);
    text.push_str("\r\n");
    for h in hostnames {
        text.push_str(&format!("127.0.0.1 {h}\r\n"));
    }
    text.push_str(END);
    text.push_str("\r\n");
    write_hosts(&text)?;
    flush_dns();
    Ok(())
}

fn flush_dns() {
    let _ = std::process::Command::new("ipconfig").arg("/flushdns").output();
}
