//! Read RC4 S-boxes out of the running Habbo AIR client's memory.
//!
//! This is how G-Earth decrypts the Flash/AIR stream without touching the
//! client's RSA key: the client negotiates the real key normally, and the proxy
//! lifts the live RC4 state out of the process. The AVM2 runtime stores the
//! 256-entry S-box as 256 consecutive 32-bit ints, each 0..=255 and together a
//! permutation of 0..255 — an invariant RC4 preserves for the whole session, so
//! we scan committed memory for any such window.

#![cfg(windows)]

use anyhow::{anyhow, bail, Result};
use std::mem::{size_of, zeroed};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{
    VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, PAGE_GUARD, PAGE_NOACCESS,
    PAGE_READWRITE, PAGE_EXECUTE_READWRITE, PAGE_WRITECOPY, PAGE_EXECUTE_WRITECOPY,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};

const DEFAULT_PROCESS: &str = "Habbo.exe";

/// Find the pid of the Habbo AIR client (matches `name` case-insensitively on
/// the process' exe). Returns the first match.
pub fn find_process(name: &str) -> Result<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() {
            bail!("CreateToolhelp32Snapshot failed");
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let exe = wide_to_string(&entry.szExeFile);
                if exe.eq_ignore_ascii_case(name) {
                    found = Some(entry.th32ProcessID);
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found.ok_or_else(|| anyhow!("process '{name}' not found (is the AIR client running?)"))
    }
}

pub fn find_habbo() -> Result<u32> {
    find_process(DEFAULT_PROCESS)
}

fn wide_to_string(w: &[u16]) -> String {
    let len = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..len])
}

/// A candidate RC4 S-box found in memory, with where it was.
#[derive(Clone)]
pub struct Candidate {
    pub address: usize,
    pub sbox: [u8; 256],
}

/// Scan a process' committed, readable memory for RC4 S-box permutations.
/// `max_bytes` caps total bytes read (0 = unlimited) to bound runtime.
pub fn scan_rc4_sboxes(pid: u32) -> Result<Vec<Candidate>> {
    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, 0, pid);
        if handle.is_null() {
            bail!("OpenProcess({pid}) failed — run hscope as administrator");
        }
        let result = scan_handle(handle);
        CloseHandle(handle);
        result
    }
}

unsafe fn scan_handle(handle: HANDLE) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    let mut addr: usize = 0;
    // SAFETY: MEMORY_BASIC_INFORMATION is plain data; all-zero is valid.
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
    let mbi_size = size_of::<MEMORY_BASIC_INFORMATION>();

    loop {
        // SAFETY: `handle` is an open process handle; `mbi` is a valid out-buffer of `mbi_size` bytes.
        let got = unsafe { VirtualQueryEx(handle, addr as *const _, &mut mbi, mbi_size) };
        if got == 0 {
            break;
        }
        let region_base = mbi.BaseAddress as usize;
        let region_size = mbi.RegionSize;
        let next = region_base.saturating_add(region_size);
        if next <= addr {
            break; // no progress; avoid infinite loop
        }
        addr = next;

        // The RC4 S-box is a heap allocation: committed, private, writable,
        // non-guard. Restricting to these regions skips mapped images/DLLs and
        // cuts the scan from seconds to well under one.
        let writable = matches!(
            mbi.Protect & 0xFF,
            PAGE_READWRITE | PAGE_EXECUTE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY
        );
        let scannable = mbi.State == MEM_COMMIT
            && mbi.Type == MEM_PRIVATE
            && writable
            && (mbi.Protect & PAGE_GUARD) == 0
            && (mbi.Protect & PAGE_NOACCESS) == 0;
        if !scannable || region_size == 0 {
            continue;
        }

        // Read the region in chunks and scan.
        let mut buf = vec![0u8; region_size.min(8 * 1024 * 1024)];
        let mut offset = 0usize;
        while offset < region_size {
            let want = buf.len().min(region_size - offset);
            let mut read = 0usize;
            // SAFETY: `buf` has room for `want` bytes; a failed read is reported, not faulted.
            let ok = unsafe {
                ReadProcessMemory(handle, (region_base + offset) as *const _, buf.as_mut_ptr() as *mut _, want, &mut read)
            };
            if ok == 0 || read == 0 {
                break;
            }
            scan_buffer(&buf[..read], region_base + offset, &mut candidates);
            offset += read;
        }
    }
    Ok(candidates)
}

/// Scan a byte buffer for 256-consecutive-LE-u32 windows that are a permutation
/// of 0..255. Steps by 4 (the ints are 4-aligned in the AVM2 array).
fn scan_buffer(buf: &[u8], base: usize, out: &mut Vec<Candidate>) {
    const STRIDE: usize = 4;
    const WINDOW: usize = 256 * STRIDE; // 1024 bytes
    if buf.len() < WINDOW {
        return;
    }
    // A u32 window is a permutation iff every u32 is <256 and all distinct.
    // Slide 4 bytes at a time; use a seen-bitmap for O(1) distinctness.
    let end = buf.len() - WINDOW;
    let mut start = 0usize;
    while start <= end {
        if let Some(sbox) = permutation_at(buf, start) {
            out.push(Candidate { address: base + start, sbox });
            // S-boxes don't overlap; skip past this one.
            start += WINDOW;
        } else {
            start += STRIDE;
        }
    }
}

/// If the 256 LE-u32s at `buf[start..]` are a permutation of 0..255, return the
/// S-box as bytes.
fn permutation_at(buf: &[u8], start: usize) -> Option<[u8; 256]> {
    let mut seen = [false; 256];
    let mut sbox = [0u8; 256];
    for i in 0..256 {
        let o = start + i * 4;
        let v = u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
        if v > 255 {
            return None;
        }
        let v = v as u8;
        if seen[v as usize] {
            return None;
        }
        seen[v as usize] = true;
        sbox[i] = v;
    }
    Some(sbox)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_a_planted_sbox() {
        // Build a buffer with junk, a valid S-box (as LE u32s), more junk.
        let mut sbox = [0u8; 256];
        for i in 0..256 {
            sbox[i] = ((i * 7 + 13) % 256) as u8;
        }
        // ensure it's a permutation
        let mut seen = [false; 256];
        for &b in &sbox {
            assert!(!seen[b as usize]);
            seen[b as usize] = true;
        }
        let mut buf = vec![0xAAu8; 40];
        for &b in &sbox {
            buf.extend_from_slice(&(b as u32).to_le_bytes());
        }
        buf.extend_from_slice(&[0x55u8; 40]);

        let mut out = Vec::new();
        scan_buffer(&buf, 0x1000, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].sbox, sbox);
        assert_eq!(out[0].address, 0x1000 + 40);
    }

    #[test]
    fn rejects_non_permutation() {
        // 256 u32s but with a duplicate -> not a permutation.
        let mut buf = Vec::new();
        for i in 0..256u32 {
            let v = if i == 200 { 5 } else { i };
            buf.extend_from_slice(&v.to_le_bytes());
        }
        assert!(permutation_at(&buf, 0).is_none());
    }
}
