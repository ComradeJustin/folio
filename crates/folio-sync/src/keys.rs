//! A vault's key, and what is made from it.
//!
//! One secret of 32 bytes is made on the first device and reaches the others
//! in the pairing code. It never reaches the relay. Everything else is
//! derived from it with HKDF-SHA256, each thing under a label of its own, so
//! that knowing one of them says nothing of the others or of the key:
//!
//! - the **room**: the name the relay knows the vault by;
//! - the **token**: what a device shows the relay to be let into the room.
//!   The relay keeps a hash of it, never the token;
//! - the **content key**: what everything a device sends is sealed with,
//!   XChaCha20-Poly1305 under a nonce drawn afresh from the system each
//!   time;
//! - a **blob's name**: what the relay knows a file by, made from the hash
//!   of the file, so that the relay cannot tell which file it is holding
//!   even if it has a copy of the same file from somewhere else.
//!
//! What is sealed is bound to the room and to the kind of thing it is: a
//! file served in place of a change to a note, or one room's entry in
//! another's log, does not open.

use chacha20poly1305::{
    Key, XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};

use crate::{Error, Result};

pub const KEY_LEN: usize = 32;
pub const ROOM_LEN: usize = 16;
pub const TOKEN_LEN: usize = 32;
pub const BLOB_LEN: usize = 32;
const NONCE_LEN: usize = 24;
/// What the cipher adds to what it seals: the tag that says it is whole.
const TAG_LEN: usize = 16;

/// The salt of the derivation, and the start of every label in it. A change
/// to how anything is derived or sealed changes this.
const DOMAIN: &[u8] = b"folio-sync v1";

/// How much longer something is sealed than plain.
pub const SEAL_OVERHEAD: usize = NONCE_LEN + TAG_LEN;

/// Bytes from the operating system's source of randomness.
pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).map_err(|e| Error::Random(e.to_string()))?;
    Ok(bytes)
}

/// A vault's one secret.
#[derive(Clone, PartialEq, Eq)]
pub struct VaultKey([u8; KEY_LEN]);

impl VaultKey {
    /// A new key, for a vault that is to be synced for the first time.
    pub fn generate() -> Result<VaultKey> {
        Ok(VaultKey(random()?))
    }

    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> VaultKey {
        VaultKey(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// The key as it is kept in `sync.json`.
    pub fn to_hex(&self) -> String {
        folio_core::to_hex(&self.0)
    }

    pub fn from_hex(text: &str) -> Option<VaultKey> {
        let bytes = folio_core::from_hex(text)?;
        Some(VaultKey(bytes.try_into().ok()?))
    }
}

/// A key is never printed by accident: not in a log, not in a panic.
impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultKey(..)")
    }
}

/// What a sealed thing is, which is part of what it is sealed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An entry in the room's log: a change to a note, to where the notes
    /// are, or to which files they link to.
    Entry = 1,
    /// A file a note links to.
    Blob = 2,
    /// What a device says of itself on the network it is on, to be found
    /// by the vault's other devices there.
    Near = 3,
}

/// Everything a device needs to speak to the relay and to read what other
/// devices sent, made from the vault's key.
#[derive(Clone)]
pub struct Keys {
    room: [u8; ROOM_LEN],
    token: [u8; TOKEN_LEN],
    cipher: XChaCha20Poly1305,
    derive: Hkdf<Sha256>,
}

impl Keys {
    pub fn derive(key: &VaultKey) -> Keys {
        let derive = Hkdf::<Sha256>::new(Some(DOMAIN), key.as_bytes());
        let mut room = [0u8; ROOM_LEN];
        let mut token = [0u8; TOKEN_LEN];
        let mut content = [0u8; KEY_LEN];
        expand(&derive, &[b" room"], &mut room);
        expand(&derive, &[b" token"], &mut token);
        expand(&derive, &[b" content"], &mut content);
        Keys {
            room,
            token,
            cipher: XChaCha20Poly1305::new(Key::from_slice(&content)),
            derive,
        }
    }

    /// The name the relay knows the vault by.
    pub fn room(&self) -> &[u8; ROOM_LEN] {
        &self.room
    }

    /// What is shown to the relay to be let into the room.
    pub fn token(&self) -> &[u8; TOKEN_LEN] {
        &self.token
    }

    /// What the relay knows a file by, given the hash of the file.
    pub fn blob_name(&self, hash: &[u8; 32]) -> [u8; BLOB_LEN] {
        let mut name = [0u8; BLOB_LEN];
        expand(&self.derive, &[b" blob", hash], &mut name);
        name
    }

    /// Seal something for the other devices of the vault. `bound` is
    /// whatever else the thing must be found with to open: a blob's name,
    /// for a blob.
    pub fn seal(&self, kind: Kind, bound: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
        let nonce: [u8; NONCE_LEN] = random()?;
        let payload = Payload {
            msg: plain,
            aad: &self.bound_to(kind, bound),
        };
        let sealed = self
            .cipher
            .encrypt(XNonce::from_slice(&nonce), payload)
            .map_err(|_| Error::Sealed)?;
        let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    /// Open what another device sealed. It opens only if it is whole, was
    /// sealed with this vault's key, and is the kind of thing, found with
    /// the thing, that it was sealed as.
    pub fn open(&self, kind: Kind, bound: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < SEAL_OVERHEAD {
            return Err(Error::Sealed);
        }
        let (nonce, sealed) = sealed.split_at(NONCE_LEN);
        let payload = Payload {
            msg: sealed,
            aad: &self.bound_to(kind, bound),
        };
        self.cipher
            .decrypt(XNonce::from_slice(nonce), payload)
            .map_err(|_| Error::Sealed)
    }

    /// What is sealed along with a thing without being part of it: this
    /// room, the kind of thing, and what it must be found with.
    fn bound_to(&self, kind: Kind, bound: &[u8]) -> Vec<u8> {
        let mut data = Vec::with_capacity(DOMAIN.len() + ROOM_LEN + 1 + bound.len());
        data.extend_from_slice(DOMAIN);
        data.extend_from_slice(&self.room);
        data.push(kind as u8);
        data.extend_from_slice(bound);
        data
    }
}

/// One thing derived from the key, under the label made of `parts` after
/// the domain.
fn expand(derive: &Hkdf<Sha256>, parts: &[&[u8]], out: &mut [u8]) {
    let mut info: Vec<&[u8]> = vec![DOMAIN];
    info.extend_from_slice(parts);
    derive
        .expand_multi_info(&info, out)
        .expect("what is asked for is far shorter than HKDF can give");
}

/// What the relay keeps of a room's token, to know it again by.
pub fn token_check(token: &[u8]) -> [u8; 32] {
    Sha256::digest(token).into()
}

/// Whether two hashes are the same, taking as long to say so whichever
/// byte they first differ in.
pub fn same_bytes(one: &[u8], other: &[u8]) -> bool {
    one.len() == other.len()
        && one
            .iter()
            .zip(other)
            .fold(0u8, |differing, (a, b)| differing | (a ^ b))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        folio_core::to_hex(bytes)
    }

    fn counting() -> VaultKey {
        let mut key = [0u8; KEY_LEN];
        for (at, byte) in key.iter_mut().enumerate() {
            *byte = at as u8;
        }
        VaultKey::from_bytes(key)
    }

    /// The expected values were worked out apart from this code, with
    /// HKDF written out from RFC 5869 over Python's HMAC-SHA256 (and that
    /// checked against the RFC's own first test case).
    #[test]
    fn what_is_derived_from_a_key_is_what_hkdf_gives_for_it() {
        let keys = Keys::derive(&counting());
        assert_eq!(hex(keys.room()), "ee6e3e0b491809097d89c5b00359733a");
        assert_eq!(
            hex(keys.token()),
            "477ddb568f81ccadaf03a2b96bc4a510a2816ba2ec5b417b2387cc558e9c0c3d"
        );
        assert_eq!(
            hex(&keys.blob_name(&[0xab; 32])),
            "3541932d07c507f4c6762431b9c871becc7a6d7b6d75e42873b6bad68ebb34a5"
        );
        assert_eq!(
            hex(&token_check(keys.token())),
            "547454950f03bcf9b18603e3ac2869f2f0227cdca7ba9bdf6d98ecaad59e3cd0"
        );

        let keys = Keys::derive(&VaultKey::from_bytes([0xff; KEY_LEN]));
        assert_eq!(hex(keys.room()), "c7374c8751ebe7f7a3f8f0d7127d1385");
        assert_eq!(
            hex(keys.token()),
            "ecfc8916a95446574195e31c18d4f29f6a63e050fb789ab2e8b42bc56bd772e0"
        );
        assert_eq!(
            hex(&keys.blob_name(&[0xab; 32])),
            "f470056a13b1637a97929364d418d56fda5f1d6feca0832b8287a5def1d7cd24"
        );
    }

    /// The content key is never handed out, so it is checked by what it
    /// does: something sealed here with the derived key opens with the
    /// cipher keyed by the value worked out apart from this code.
    #[test]
    fn the_content_key_is_the_one_hkdf_gives() {
        let expected = folio_core::from_hex(
            "b3b2cc4699257ce87f43893a85fc44c7e2a4d5131a1eb63660b489d13fee9bac",
        )
        .unwrap();
        let keys = Keys::derive(&counting());
        let sealed = keys.seal(Kind::Entry, b"", b"a line of a note").unwrap();

        let cipher = XChaCha20Poly1305::new(Key::from_slice(&expected));
        let (nonce, body) = sealed.split_at(NONCE_LEN);
        let mut aad = b"folio-sync v1".to_vec();
        aad.extend_from_slice(keys.room());
        aad.push(1);
        let payload = Payload {
            msg: body,
            aad: &aad,
        };
        let plain = cipher.decrypt(XNonce::from_slice(nonce), payload).unwrap();
        assert_eq!(plain, b"a line of a note");
    }

    #[test]
    fn what_is_sealed_opens_again_and_is_never_sealed_the_same_twice() {
        let keys = Keys::derive(&VaultKey::generate().unwrap());
        let plain = b"- buy oat milk\n";
        let one = keys.seal(Kind::Entry, b"", plain).unwrap();
        let two = keys.seal(Kind::Entry, b"", plain).unwrap();
        assert_eq!(one.len(), plain.len() + SEAL_OVERHEAD);
        assert_ne!(one, two, "a nonce is drawn afresh each time");
        assert_eq!(keys.open(Kind::Entry, b"", &one).unwrap(), plain);
        assert_eq!(keys.open(Kind::Entry, b"", &two).unwrap(), plain);
        // Nothing of what was sealed can be read in it.
        assert!(!one.windows(8).any(|window| window == &plain[..8]));
        // Nothing at all is something to seal, too.
        let empty = keys.seal(Kind::Blob, b"name", b"").unwrap();
        assert_eq!(keys.open(Kind::Blob, b"name", &empty).unwrap(), b"");
    }

    #[test]
    fn tampering_is_caught() {
        let keys = Keys::derive(&VaultKey::generate().unwrap());
        let sealed = keys.seal(Kind::Entry, b"", b"the text of a note").unwrap();

        // Any one bit, anywhere: in the nonce, the text or the tag.
        for at in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[at] ^= 0x01;
            assert!(
                keys.open(Kind::Entry, b"", &changed).is_err(),
                "a change to byte {at} went unnoticed"
            );
        }
        // Cut short, or with something added.
        assert!(
            keys.open(Kind::Entry, b"", &sealed[..sealed.len() - 1])
                .is_err()
        );
        assert!(keys.open(Kind::Entry, b"", &sealed[..10]).is_err());
        assert!(keys.open(Kind::Entry, b"", &[]).is_err());
        let mut longer = sealed.clone();
        longer.push(0);
        assert!(keys.open(Kind::Entry, b"", &longer).is_err());
    }

    #[test]
    fn a_thing_opens_only_as_what_it_was_sealed_as_and_where() {
        let keys = Keys::derive(&VaultKey::generate().unwrap());
        let others = Keys::derive(&VaultKey::generate().unwrap());
        let name = keys.blob_name(&[7; 32]);
        let sealed = keys.seal(Kind::Blob, &name, b"a picture").unwrap();

        assert_eq!(keys.open(Kind::Blob, &name, &sealed).unwrap(), b"a picture");
        // Not as an entry of the log, not under another blob's name, and
        // not with another vault's key.
        assert!(keys.open(Kind::Entry, &name, &sealed).is_err());
        assert!(keys.open(Kind::Entry, b"", &sealed).is_err());
        let other_name = keys.blob_name(&[8; 32]);
        assert!(keys.open(Kind::Blob, &other_name, &sealed).is_err());
        assert!(others.open(Kind::Blob, &name, &sealed).is_err());
    }

    /// Two vaults' rooms differ, and a room is part of what is sealed: so
    /// even one content key used in two rooms would not open across them.
    #[test]
    fn the_room_is_part_of_what_is_sealed() {
        let keys = Keys::derive(&counting());
        let mut elsewhere = keys.clone();
        elsewhere.room[0] ^= 1;
        let sealed = keys.seal(Kind::Entry, b"", b"text").unwrap();
        assert!(elsewhere.open(Kind::Entry, b"", &sealed).is_err());
    }

    #[test]
    fn a_key_is_kept_as_hex_and_never_shown_by_accident() {
        let key = counting();
        assert_eq!(VaultKey::from_hex(&key.to_hex()), Some(key.clone()));
        assert_eq!(VaultKey::from_hex("00ff"), None);
        assert_eq!(VaultKey::from_hex("not hex"), None);
        assert_eq!(format!("{key:?}"), "VaultKey(..)");
    }

    #[test]
    fn hashes_are_compared_whole() {
        assert!(same_bytes(&[1, 2, 3], &[1, 2, 3]));
        assert!(!same_bytes(&[1, 2, 3], &[1, 2, 4]));
        assert!(!same_bytes(&[1, 2, 3], &[1, 2]));
    }
}
