//! The pairing code: one string that takes a vault to another device.
//!
//! It carries the vault's key and the relay's address, and four bytes that
//! check them, written in base 32 in groups of five. The code of a vault
//! that has no relay, and is synced only with its devices on the same
//! network, carries no address:
//!
//! ```text
//! 04002-0G30G-2GC1R-81450-P30D1-R7H04-...
//! ```
//!
//! The alphabet is Crockford's: the digits and the letters without I, L, O
//! and U, so that nothing in it is mistaken for something else in it. It is
//! read back without regard to case, with O taken for 0 and I and L for 1,
//! and with whatever spaces, hyphens or line breaks it has picked up on the
//! way. A character that was mistyped as another of the alphabet leaves the
//! check wrong, and the code is refused rather than joined with.
//!
//! Whoever has the code has the vault: it is the key.

use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    keys::{KEY_LEN, VaultKey},
};

/// Which way of writing a code this is: the first byte of every code.
const VERSION: u8 = 1;
const CHECK_LEN: usize = 4;
const GROUP: usize = 5;
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The longest address a code carries, in bytes. A host name is at most 253
/// and a port five more: this is room for either, and keeps a code that is
/// not one from being read as something enormous.
const MAX_RELAY: usize = 300;

/// The code for a vault's key and where its relay is: nowhere, if the vault
/// has none.
pub fn encode(key: &VaultKey, relay: &str) -> String {
    let mut bytes = Vec::with_capacity(1 + KEY_LEN + relay.len() + CHECK_LEN);
    bytes.push(VERSION);
    bytes.extend_from_slice(key.as_bytes());
    bytes.extend_from_slice(relay.as_bytes());
    let check = check(&bytes);
    bytes.extend_from_slice(&check);

    let letters = to_base32(&bytes);
    let groups: Vec<&str> = letters
        .as_bytes()
        .chunks(GROUP)
        .map(|group| std::str::from_utf8(group).expect("the alphabet is ASCII"))
        .collect();
    groups.join("-")
}

/// The key and the relay's address a code carries, if it is a code and was
/// typed as it was given. The address is empty if the vault has no relay.
pub fn decode(code: &str) -> Result<(VaultKey, String)> {
    let bytes = from_base32(code)?;
    if bytes.len() < 1 + KEY_LEN + CHECK_LEN {
        return Err(Error::Code("it is too short"));
    }
    let (said, checked) = bytes.split_at(bytes.len() - CHECK_LEN);
    if check(said) != checked {
        return Err(Error::Code(
            "it does not check out: a character of it was mistyped or left out",
        ));
    }
    if said[0] != VERSION {
        return Err(Error::Code("it was made by a newer folio than this one"));
    }
    let key: [u8; KEY_LEN] = said[1..1 + KEY_LEN].try_into().expect("checked above");
    let relay = &said[1 + KEY_LEN..];
    if relay.len() > MAX_RELAY {
        return Err(Error::Code("the address in it is too long"));
    }
    let relay =
        std::str::from_utf8(relay).map_err(|_| Error::Code("the address in it is not text"))?;
    Ok((VaultKey::from_bytes(key), relay.to_owned()))
}

/// What is added to a code to catch a slip in it.
fn check(bytes: &[u8]) -> [u8; CHECK_LEN] {
    let mut hash = Sha256::new();
    hash.update(b"folio pairing code");
    hash.update(bytes);
    let digest = hash.finalize();
    digest[..CHECK_LEN].try_into().expect("a hash is longer")
}

/// Bytes as letters, five bits to a letter, the first bits first. The last
/// letter is filled out with zero bits.
fn to_base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 8 / 5 + 1);
    let (mut held, mut bits) = (0u32, 0u32);
    for byte in bytes {
        held = (held << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((held >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((held << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// The five bits a character of a code stands for, read forgivingly.
fn value(c: char) -> Option<u32> {
    let c = match c.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        c => c,
    };
    ALPHABET
        .iter()
        .position(|letter| *letter as char == c)
        .map(|at| at as u32)
}

fn from_base32(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let (mut held, mut bits) = (0u32, 0u32);
    for c in text.chars() {
        if c.is_whitespace() || c == '-' {
            continue;
        }
        let Some(five) = value(c) else {
            return Err(Error::Code("there is a character in it that no code has"));
        };
        held = (held << 5) | five;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    // What is left over is the filling of the last letter, which is zeros.
    if held != 0 {
        return Err(Error::Code(
            "it does not check out: a character of it was mistyped or left out",
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> VaultKey {
        let mut bytes = [0u8; KEY_LEN];
        for (at, byte) in bytes.iter_mut().enumerate() {
            *byte = (at * 7 + 3) as u8;
        }
        VaultKey::from_bytes(bytes)
    }

    #[test]
    fn a_code_carries_the_key_and_the_address_there_and_back() {
        // (The last is the code of a vault that has no relay.)
        for relay in [
            "127.0.0.1:7878",
            "relay.example.org:443",
            "[2001:db8::1]:7878",
            "a:1",
            "",
        ] {
            let code = encode(&key(), relay);
            let (back, address) = decode(&code).unwrap();
            assert_eq!(back, key());
            assert_eq!(address, relay);
        }
        // Keys of every shape: all zeros, all ones, and a few from the
        // system.
        let mut keys = vec![
            VaultKey::from_bytes([0; KEY_LEN]),
            VaultKey::from_bytes([0xff; KEY_LEN]),
        ];
        keys.extend((0..8).map(|_| VaultKey::generate().unwrap()));
        for key in keys {
            let (back, address) = decode(&encode(&key, "host:1")).unwrap();
            assert_eq!((back, address.as_str()), (key, "host:1"));
        }
    }

    #[test]
    fn a_code_is_groups_of_five_from_an_alphabet_without_lookalikes() {
        let code = encode(&key(), "relay.example.org:7878");
        let groups: Vec<&str> = code.split('-').collect();
        let (last, full) = groups.split_last().unwrap();
        assert!(full.iter().all(|group| group.len() == 5));
        assert!((1..=5).contains(&last.len()));
        assert!(
            code.chars().all(|c| c == '-'
                || (c.is_ascii_digit() || c.is_ascii_uppercase()) && !"ILOU".contains(c)),
            "{code}"
        );
        // A known code, worked out apart from this code, so that a change
        // to how codes are written is seen.
        assert_eq!(
            encode(&VaultKey::from_bytes([0; KEY_LEN]), "a:1"),
            "04000-00000-00000-00000-00000-00000-00000-00000-00000-00000-000R9-T6797-AH8R"
        );
    }

    #[test]
    fn a_code_survives_being_typed_and_pasted() {
        let code = encode(&key(), "relay.example.org:7878");
        let expected = Some((key(), "relay.example.org:7878".to_owned()));
        let read = |typed: &str| decode(typed).ok();

        assert_eq!(read(&code.to_lowercase()), expected);
        assert_eq!(read(&code.replace('-', " ")), expected);
        assert_eq!(read(&code.replace('-', "")), expected);
        assert_eq!(
            read(&format!("  {}\r\n", code.replace('-', "-\n"))),
            expected
        );
        // What a zero or a one is easily read as.
        let lookalikes = code.replace('0', "o").replace('1', "l");
        assert_eq!(read(&lookalikes), expected);
        assert_eq!(read(&code.replace('1', "I")), expected);
    }

    #[test]
    fn a_mistyped_code_is_caught() {
        let code = encode(&key(), "relay.example.org:7878");
        let letters: Vec<char> = code.chars().collect();

        // Any one character typed as another of the alphabet.
        for at in 0..letters.len() {
            if letters[at] == '-' {
                continue;
            }
            for other in ALPHABET.iter().map(|letter| *letter as char) {
                if other == letters[at] {
                    continue;
                }
                let mut typed = letters.clone();
                typed[at] = other;
                let typed: String = typed.into_iter().collect();
                assert!(decode(&typed).is_err(), "{typed} was taken for a code");
            }
        }
        // A character left out, two changed places, the end cut off.
        for at in 0..letters.len() {
            let mut typed = letters.clone();
            typed.remove(at);
            if letters[at] != '-' {
                let typed: String = typed.into_iter().collect();
                assert!(decode(&typed).is_err(), "{typed} was taken for a code");
            }
        }
        for at in 0..letters.len() - 1 {
            let mut typed = letters.clone();
            typed.swap(at, at + 1);
            let changed =
                letters[at] != letters[at + 1] && letters[at] != '-' && letters[at + 1] != '-';
            if changed {
                let typed: String = typed.into_iter().collect();
                assert!(decode(&typed).is_err(), "{typed} was taken for a code");
            }
        }
        assert!(decode(&code[..code.len() - 6]).is_err());
        // And what is not a code at all.
        assert!(decode("").is_err());
        assert!(decode("hello").is_err());
        assert!(decode("UUUUU-UUUUU").is_err());
        assert!(decode(&"0".repeat(200)).is_err());
    }

    #[test]
    fn a_code_from_a_newer_folio_says_so() {
        // The same as a code is made, with another first byte.
        let mut bytes = vec![2u8];
        bytes.extend_from_slice(key().as_bytes());
        bytes.extend_from_slice(b"host:1");
        let checked = check(&bytes);
        bytes.extend_from_slice(&checked);
        let error = decode(&to_base32(&bytes)).unwrap_err();
        assert!(error.to_string().contains("newer"), "{error}");
    }
}
