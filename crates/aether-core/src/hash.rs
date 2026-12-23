//! Small hashing helpers shared by the version store and the redaction engine.

use sha2::{Digest, Sha256};

/// Lower-case hex SHA-256 of `bytes` (64 ASCII chars).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in digest.iter() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// First 8 ASCII chars of a SHA-256 hex string (used for `<host:…>` / log digests).
pub fn short8(full_hex: &str) -> String {
    full_hex.chars().take(8).collect()
}

/// Hex SHA-256 of a UTF-8 string.
pub fn sha256_hex_str(s: &str) -> String {
    sha256_hex(s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vector() {
        // SHA-256("abc") = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha256_empty_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn short8_takes_prefix() {
        assert_eq!(short8(&sha256_hex(b"abc")), "ba7816bf");
    }
}
