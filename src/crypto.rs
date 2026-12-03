//! RC4 stream cipher, as Habbo uses it on the AIR game socket.

#[derive(Clone)]
pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    pub fn new(key: &[u8]) -> Self {
        let mut s = [0u8; 256];
        for (i, b) in s.iter_mut().enumerate() {
            *b = i as u8;
        }
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j as usize);
        }
        Self { s, i: 0, j: 0 }
    }

    /// Build from an explicit S-box and stream indices — used when the live RC4
    /// state is lifted from the client's memory (see `memscan`).
    pub fn from_state(sbox: [u8; 256], i: u8, j: u8) -> Self {
        Self { s: sbox, i, j }
    }

    /// XOR the keystream over `data` in place (encrypt or decrypt — same op).
    pub fn apply(&mut self, data: &mut [u8]) {
        for byte in data {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[self.i as usize]);
            self.s.swap(self.i as usize, self.j as usize);
            let k = self.s[self.i as usize].wrapping_add(self.s[self.j as usize]);
            *byte ^= self.s[k as usize];
        }
    }

    /// Run the state machine backwards by `n` steps, rewinding i/j and the S-box
    /// to an earlier point in the stream. Mirrors G-Earth's `undoRc4`.
    pub fn rewind(&mut self, n: usize) {
        for _ in 0..n {
            self.s.swap(self.i as usize, self.j as usize);
            self.j = self.j.wrapping_sub(self.s[self.i as usize]);
            self.i = self.i.wrapping_sub(1);
        }
    }

    /// A just-keyed RC4 (immediately after KSA, before any byte) has i == j == 0.
    /// The first encrypted packet of a Habbo session starts from this point.
    pub fn could_be_fresh(&self) -> bool {
        self.i == 0 && self.j == 0
    }

    pub fn state(&self) -> ([u8; 256], u8, u8) {
        (self.s, self.i, self.j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6229 test vector: key "Key", keystream start.
    #[test]
    fn rc4_known_vector() {
        let mut c = Rc4::new(b"Key");
        let mut buf = *b"Plaintext";
        c.apply(&mut buf);
        assert_eq!(buf, [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
    }

    #[test]
    fn rc4_roundtrip() {
        let data = b"the quick brown fox";
        let mut enc = data.to_vec();
        Rc4::new(b"secret").apply(&mut enc);
        assert_ne!(&enc, data);
        Rc4::new(b"secret").apply(&mut enc);
        assert_eq!(&enc, data);
    }

    #[test]
    fn rewind_returns_to_fresh_state() {
        // Encrypt n bytes, then rewind n — state must return to the fresh KSA
        // state (i == j == 0), which is how lock-on recognizes the stream start.
        let fresh = Rc4::new(b"habbo-session-key");
        let mut c = fresh.clone();
        assert!(c.could_be_fresh());
        let mut buf = vec![0u8; 37];
        c.apply(&mut buf);
        assert!(!c.could_be_fresh());
        c.rewind(37);
        assert!(c.could_be_fresh());
        assert_eq!(c.state(), fresh.state());
    }
}
