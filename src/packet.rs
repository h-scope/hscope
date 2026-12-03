//! Habbo wire format.
//!
//! A packet on the wire is `u32 length | u16 header | body`, big-endian, where
//! `length` counts the header and body (not itself). Body primitives:
//! int = i32 BE, short = i16 BE, long = i64 BE, bool/byte = 1 byte,
//! string = u16 BE byte length + UTF-8.

use serde::{Deserialize, Serialize};
use std::fmt;

/// One typed body value. Serialized as a one-key object, e.g. `{"s":"hi"}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    #[serde(rename = "i")]
    Int(i32),
    #[serde(rename = "s")]
    Str(String),
    #[serde(rename = "b")]
    Bool(bool),
    #[serde(rename = "u")]
    Short(i16),
    #[serde(rename = "l")]
    Long(i64),
    #[serde(rename = "y")]
    Byte(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub header: u16,
    pub body: Vec<u8>,
}

impl Packet {
    pub fn new(header: u16) -> Self {
        Self { header, body: Vec::new() }
    }

    pub fn from_values(header: u16, values: &[Value]) -> Self {
        let mut p = Self::new(header);
        for v in values {
            p.push(v);
        }
        p
    }

    pub fn push(&mut self, v: &Value) {
        match v {
            Value::Int(i) => self.body.extend_from_slice(&i.to_be_bytes()),
            Value::Short(s) => self.body.extend_from_slice(&s.to_be_bytes()),
            Value::Long(l) => self.body.extend_from_slice(&l.to_be_bytes()),
            Value::Bool(b) => self.body.push(*b as u8),
            Value::Byte(b) => self.body.push(*b),
            Value::Str(s) => {
                let bytes = s.as_bytes();
                let n = bytes.len().min(u16::MAX as usize);
                self.body.extend_from_slice(&(n as u16).to_be_bytes());
                self.body.extend_from_slice(&bytes[..n]);
            }
        }
    }

    /// Full framed bytes, ready for a socket.
    pub fn to_wire(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(6 + self.body.len());
        out.extend_from_slice(&((self.body.len() + 2) as u32).to_be_bytes());
        out.extend_from_slice(&self.header.to_be_bytes());
        out.extend_from_slice(&self.body);
        out
    }

    /// Parse one full framed packet (`len | header | body`), as G-Earth hands
    /// them around. The length prefix is checked against the actual size.
    pub fn from_wire(bytes: &[u8]) -> Option<Packet> {
        if bytes.len() < 6 || u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize != bytes.len() - 4 {
            return None;
        }
        Some(Packet { header: u16::from_be_bytes([bytes[4], bytes[5]]), body: bytes[6..].to_vec() })
    }

    pub fn reader(&self) -> Reader<'_> {
        Reader::new(&self.body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError;

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("read past end of packet")
    }
}
impl std::error::Error for ReadError {}

/// Cursor over a packet body.
pub struct Reader<'a> {
    buf: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
    /// Read `n` raw bytes.
    pub fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], ReadError> {
        self.take(n)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], ReadError> {
        if self.remaining() < n {
            return Err(ReadError);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub fn read_int(&mut self) -> Result<i32, ReadError> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn read_short(&mut self) -> Result<i16, ReadError> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub fn read_long(&mut self) -> Result<i64, ReadError> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn read_byte(&mut self) -> Result<u8, ReadError> {
        Ok(self.take(1)?[0])
    }
    pub fn read_bool(&mut self) -> Result<bool, ReadError> {
        Ok(self.read_byte()? != 0)
    }
    pub fn read_string(&mut self) -> Result<String, ReadError> {
        let n = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
}

/// Reassembles packets from a byte stream that arrives in arbitrary chunks
/// (TCP reads, or WebSocket frames where head and body are split).
#[derive(Default)]
pub struct FrameBuffer {
    buf: Vec<u8>,
}

/// Anything bigger is treated as a desync and the buffer is dropped.
const MAX_PACKET: usize = 8 * 1024 * 1024;

impl FrameBuffer {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Drain and return whatever bytes remain unframed.
    pub fn take_all(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buf)
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True when the buffered length prefix is impossible — `next_packet` would
    /// drop the buffer. Lets a forwarding caller rescue the bytes first.
    pub fn is_desynced(&self) -> bool {
        self.buf.len() >= 4 && !(2..=MAX_PACKET).contains(&(u32::from_be_bytes(self.buf[..4].try_into().unwrap()) as usize))
    }

    pub fn next_packet(&mut self) -> Option<Packet> {
        if self.buf.len() < 4 {
            return None;
        }
        let len = u32::from_be_bytes(self.buf[..4].try_into().unwrap()) as usize;
        if !(2..=MAX_PACKET).contains(&len) {
            self.buf.clear();
            return None;
        }
        if self.buf.len() < 4 + len {
            return None;
        }
        let header = u16::from_be_bytes([self.buf[4], self.buf[5]]);
        let body = self.buf[6..4 + len].to_vec();
        self.buf.drain(..4 + len);
        Some(Packet { header, body })
    }
}

fn plausible_text(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.chars().all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t')),
        Err(_) => false,
    }
}

/// Best-effort guess of a body's structure, for display when the real types are
/// unknown. Prefers strings (u16 length + printable UTF-8), then ints, then
/// shorts/bytes for the tail.
pub fn guess_values(body: &[u8]) -> Vec<Value> {
    let mut r = Reader::new(body);
    let mut out = Vec::new();
    while r.remaining() > 0 {
        let rem = r.remaining();
        if rem >= 2 {
            let n = u16::from_be_bytes([body[r.pos], body[r.pos + 1]]) as usize;
            // An empty string is two zero bytes, indistinguishable from the start of a
            // small int; only call it a string when nothing else fits.
            let empty_ok = n == 0 && rem == 2;
            if (n > 0 && n <= rem - 2 && plausible_text(&body[r.pos + 2..r.pos + 2 + n])) || empty_ok {
                out.push(Value::Str(r.read_string().unwrap()));
                continue;
            }
        }
        if rem >= 4 {
            out.push(Value::Int(r.read_int().unwrap()));
        } else if rem >= 2 {
            out.push(Value::Short(r.read_short().unwrap()));
        } else {
            let b = r.read_byte().unwrap();
            out.push(if b <= 1 { Value::Bool(b == 1) } else { Value::Byte(b) });
        }
    }
    out
}

pub fn hex_dump(bytes: &[u8]) -> String {
    let mut s = String::new();
    for (i, chunk) in bytes.chunks(16).enumerate() {
        s.push_str(&format!("{:06x}  ", i * 16));
        for j in 0..16 {
            match chunk.get(j) {
                Some(b) => s.push_str(&format!("{b:02x} ")),
                None => s.push_str("   "),
            }
            if j == 7 {
                s.push(' ');
            }
        }
        s.push(' ');
        for &b in chunk {
            s.push(if (0x20..0x7f).contains(&b) { b as char } else { '.' });
        }
        s.push('\n');
    }
    s
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let vals = vec![Value::Str("héllo".into()), Value::Int(-5), Value::Bool(true), Value::Short(7), Value::Long(1 << 40)];
        let p = Packet::from_values(2580, &vals);
        let mut r = p.reader();
        assert_eq!(r.read_string().unwrap(), "héllo");
        assert_eq!(r.read_int().unwrap(), -5);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_short().unwrap(), 7);
        assert_eq!(r.read_long().unwrap(), 1 << 40);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn framing_split() {
        let a = Packet::from_values(231, &[Value::Int(3), Value::Str("hey".into())]);
        let b = Packet::new(3894);
        let mut wire = a.to_wire();
        wire.extend(b.to_wire());
        let mut fb = FrameBuffer::default();
        fb.push(&wire[..6]);
        assert_eq!(fb.next_packet(), None);
        fb.push(&wire[6..]);
        assert_eq!(fb.next_packet(), Some(a));
        assert_eq!(fb.next_packet(), Some(b));
        assert_eq!(fb.next_packet(), None);
    }

    #[test]
    fn guess_chat() {
        let p = Packet::from_values(231, &[Value::Int(12), Value::Str("hello there".into()), Value::Int(0), Value::Int(2)]);
        assert_eq!(guess_values(&p.body), vec![Value::Int(12), Value::Str("hello there".into()), Value::Int(0), Value::Int(2)]);
    }
}
