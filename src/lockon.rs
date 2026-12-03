//! Recover the live RC4 keystream from S-box candidates + captured ciphertext.
//!
//! The client's RC4 is freshly keyed (i == j == 0) at the first encrypted
//! packet. By the time we read the S-box out of memory it has advanced by the
//! bytes already sent. So for each candidate S-box we guess the stream indices,
//! rewind by the ciphertext length, and accept the guess if (a) it lands on a
//! fresh state and (b) decrypting the ciphertext yields well-formed packets.
//! This mirrors G-Earth's `Rc4Obtainer.bruteFlash`.

use crate::crypto::Rc4;
use crate::packet::FrameBuffer;

/// A validated lock-on: the fresh RC4 state (i == j == 0) at stream start.
pub struct LockOn {
    pub fresh: Rc4,
}

/// Does `plain` decode into one or more complete packets with nothing left over
/// and plausible headers? This is the signal that a candidate key is correct.
/// Used when the captured buffer ends exactly on a packet boundary.
pub fn decodes_cleanly(plain: &[u8]) -> bool {
    let mut fb = FrameBuffer::default();
    fb.push(plain);
    let mut count = 0;
    while fb.next_packet().is_some() {
        count += 1;
        if count > 10_000 {
            break;
        }
    }
    count > 0 && fb.is_empty()
}

/// Looser validator for live capture, where the ciphertext ends mid-packet: the
/// decrypted bytes must begin with at least one complete, plausibly-framed
/// packet, and whatever remains must be a valid partial (a packet still
/// arriving). A wrong key almost never produces even one validly-framed packet
/// in the 2..=1 MiB length window, and the fresh-state gate filters first.
pub fn plausible_prefix(plain: &[u8]) -> bool {
    const MIN: usize = 2;
    const MAX: usize = 1024 * 1024;
    let mut pos = 0;
    let mut complete = 0;
    while pos + 4 <= plain.len() {
        let len = u32::from_be_bytes([plain[pos], plain[pos + 1], plain[pos + 2], plain[pos + 3]]) as usize;
        if !(MIN..=MAX).contains(&len) {
            return false;
        }
        if pos + 4 + len <= plain.len() {
            complete += 1;
            pos += 4 + len;
        } else {
            // Remainder is an in-progress packet: fine.
            break;
        }
    }
    complete >= 1
}

/// Try to lock on, validating decrypted output with `valid` (use
/// `decodes_cleanly` for boundary-aligned captures, `plausible_prefix` for live
/// mid-packet captures). `cipher` is the first encrypted bytes of the
/// client->server stream (fresh at position 0).
pub fn lock_on_with(cipher: &[u8], sboxes: &[[u8; 256]], valid: impl Fn(&[u8]) -> bool + Copy) -> Option<LockOn> {
    let n = cipher.len();
    let est_i = (n % 256) as u8;
    // Fast path: after n bytes, i == n (mod 256). Try that i with every j.
    for sbox in sboxes {
        if let Some(l) = try_sbox(cipher, *sbox, Some(est_i), valid) {
            return Some(l);
        }
    }
    // Slow path: try every (i, j).
    for sbox in sboxes {
        if let Some(l) = try_sbox(cipher, *sbox, None, valid) {
            return Some(l);
        }
    }
    None
}

/// Lock on with the strict boundary-aligned validator.
pub fn lock_on(cipher: &[u8], sboxes: &[[u8; 256]]) -> Option<LockOn> {
    lock_on_with(cipher, sboxes, decodes_cleanly)
}

fn try_sbox(cipher: &[u8], sbox: [u8; 256], fixed_i: Option<u8>, valid: impl Fn(&[u8]) -> bool) -> Option<LockOn> {
    let n = cipher.len();
    let i_range: Vec<u8> = match fixed_i {
        Some(i) => vec![i],
        None => (0..=255).collect(),
    };
    for &i in &i_range {
        for j in 0u16..=255 {
            let mut trial = Rc4::from_state(sbox, i, j as u8);
            // Rewind to where this stream would have started.
            trial.rewind(n);
            if !trial.could_be_fresh() {
                continue;
            }
            // Candidate fresh state — verify it decrypts the ciphertext.
            let mut probe = trial.clone();
            let mut plain = cipher.to_vec();
            probe.apply(&mut plain);
            if valid(&plain) {
                return Some(LockOn { fresh: trial });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{Packet, Value};

    // End-to-end mirror of the real scenario: a fresh RC4 encrypts a real packet
    // stream; we only keep the *advanced* S-box (as memory would hold it) plus
    // the ciphertext, and must recover the fresh keystream and decrypt.
    #[test]
    fn recovers_fresh_state_from_advanced_sbox() {
        let key = b"an-example-negotiated-rc4-key-42";

        // The client's first encrypted packet(s): plausible Habbo packets.
        let mut stream = Vec::new();
        stream.extend(Packet::from_values(4000, &[Value::Str("WIN63".into()), Value::Int(6)]).to_wire());
        stream.extend(Packet::from_values(1003, &[Value::Str("machineid".into())]).to_wire());

        // Encrypt from a fresh state; capture the ciphertext and the now-advanced
        // state (what a memory scan would later find).
        let mut live = Rc4::new(key);
        assert!(live.could_be_fresh());
        let mut cipher = stream.clone();
        live.apply(&mut cipher);
        let (advanced_sbox, _i, _j) = live.state();

        // Lock on using only the advanced S-box + ciphertext.
        let lock = lock_on(&cipher, &[advanced_sbox]).expect("should lock on");

        // The recovered fresh state must decrypt the ciphertext back to `stream`.
        let mut dec = cipher.clone();
        lock.fresh.clone().apply(&mut dec);
        assert_eq!(dec, stream);
        assert!(lock.fresh.could_be_fresh());
    }

    #[test]
    fn locks_on_mid_packet_capture() {
        // Live case: the captured ciphertext ends in the middle of a packet.
        let key = b"mid-stream-capture-key";
        let mut stream = Vec::new();
        stream.extend(Packet::from_values(4000, &[Value::Str("WIN63".into())]).to_wire());
        stream.extend(Packet::from_values(1003, &[Value::Str("machineid-fingerprint".into())]).to_wire());
        // Truncate 5 bytes into the second packet.
        let cut = stream.len() - 5;
        let partial = &stream[..cut];

        let mut live = Rc4::new(key);
        let mut cipher = partial.to_vec();
        live.apply(&mut cipher);
        let (advanced, _, _) = live.state();

        let lock = lock_on_with(&cipher, &[advanced], plausible_prefix).expect("lock on mid-packet");
        let mut dec = cipher.clone();
        lock.fresh.clone().apply(&mut dec);
        assert_eq!(dec, partial);
    }

    #[test]
    fn rejects_wrong_sbox() {
        let mut cipher = Packet::from_values(4000, &[Value::Str("hi".into())]).to_wire();
        Rc4::new(b"real-key").apply(&mut cipher);
        // A fresh, unrelated S-box should not validate.
        let (wrong, _, _) = Rc4::new(b"totally-different").state();
        assert!(lock_on(&cipher, &[wrong]).is_none());
    }
}
