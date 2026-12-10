//! A vault's unlocked private key on this device.
//!
//! `Identity` is a parameter, never internal state: `Vault::unlock` is the
//! only thing that produces one, and every CRUD method takes it explicitly,
//! so `Vault` stays stateless and identity-agnostic.
//!
//! Memory layout (ADR-0023): the key is held as its
//! `AGE-SECRET-KEY-1…` (classic) or `AGE-SECRET-KEY-PQ-1…` (post-quantum)
//! line in a `LockedBuf`, a page-aligned allocation no other data shares,
//! page-locked if the platform allows. The key age decrypts with is parsed
//! from that line per operation and dropped straight after. `Drop` wipes the line, then
//! releases the page lock if one was taken, then frees the pages: there is
//! no separate close to forget, and nothing can use an `Identity` after it
//! is dropped, which the compiler checks:
//!
//! ```compile_fail,E0382
//! # fn f(vault: &gage::vault::Vault, p: &dyn gage::prompter::Prompter) {
//! let id = vault.unlock(p).unwrap();
//! drop(id);
//! let _ = gage::crypto::crypt::decrypt(b"", &id); // error: use of moved value
//! # }
//! ```
//!
//! Nor can two copies of one key exist to be dropped separately (`Identity` is
//! not `Clone`):
//!
//! ```compile_fail,E0599
//! # fn f(vault: &gage::vault::Vault, p: &dyn gage::prompter::Prompter) {
//! let id = vault.unlock(p).unwrap();
//! let copy = id.clone(); // error: `Identity` is not `Clone`
//! # }
//! ```
//!
//! Stable rustdoc doesn't check the error codes named above, so what pins
//! each failure to its named cause is this: the same code minus the
//! offending line compiles.
//!
//! ```no_run
//! # fn f(vault: &gage::vault::Vault, p: &dyn gage::prompter::Prompter) {
//! let id = vault.unlock(p).unwrap();
//! let _ = gage::crypto::crypt::decrypt(b"", &id);
//! drop(id);
//! # }
//! ```
//!
//! Recorded gaps: age's Bech32 decoding makes
//! transient copies of the key while parsing it, which are neither locked
//! nor (all) wiped. And the parsed key itself lives on the ordinary,
//! unlocked heap for the length of one operation: X25519's `StaticSecret`,
//! or, for a post-quantum key, the ML-KEM-768 and X25519 secrets age
//! expands from the 32-byte seed. The line this type owns end to end is.

use std::io;
use std::sync::Arc;

use zeroize::Zeroize;

use crate::crypto::KeyKind;
use crate::crypto::locker::Locker;
use crate::crypto::memlock::LockedBuf;

/// An unlocked identity. It can't be constructed outside the library.
pub struct Identity {
    device: String,
    recipient: String,
    kind: KeyKind,
    secret: LockedBuf,
    locker: Arc<dyn Locker>,
    page_locked: bool,
}

/// A key line that is not an age private key of either kind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(crate) struct InvalidKey(pub &'static str);

/// One validated private key line of either kind, copied into its own
/// pages, and the public key it derives: what an identity file yields once
/// opened.
pub(crate) struct KeyLine {
    secret: LockedBuf,
    recipient: String,
    kind: KeyKind,
}

impl KeyLine {
    /// Copies `line` into a `LockedBuf` and checks it parses as the kind
    /// its prefix names. The copy comes first, so the caller can wipe the
    /// buffer `line` lives in straight after, whatever the result.
    pub(crate) fn parse(line: &[u8]) -> Result<KeyLine, InvalidKey> {
        let secret = LockedBuf::copy_from(line);
        let kind = KeyKind::of_secret_line(secret.as_slice())
            .ok_or(InvalidKey("not an age secret key"))?;
        let recipient = match kind {
            KeyKind::Classic => parse_classic(&secret)?.to_public().to_string(),
            KeyKind::PostQuantum => parse_pq(&secret)?.to_public().to_string(),
        };
        Ok(KeyLine {
            secret,
            recipient,
            kind,
        })
    }

    pub(crate) fn recipient(&self) -> &str {
        &self.recipient
    }

    pub(crate) fn kind(&self) -> KeyKind {
        self.kind
    }
}

/// How the one page-lock attempt on a new identity's key went.
pub(crate) enum PageLock {
    Locked,
    Failed(io::Error),
}

/// A new [`Identity`] and how its page lock went. A lock failure comes
/// alongside a usable identity rather than instead of one: what to do about
/// it (warn and proceed) is the caller's decision.
pub(crate) struct Unlocked {
    pub identity: Identity,
    pub page_lock: PageLock,
}

impl Identity {
    /// Takes ownership of a validated key line and tries once to page-lock
    /// it.
    pub(crate) fn from_key(device: &str, key: KeyLine, locker: Arc<dyn Locker>) -> Unlocked {
        let KeyLine {
            secret,
            recipient,
            kind,
        } = key;
        let (page_lock, page_locked) = match locker.lock(secret.as_slice()) {
            Ok(()) => (PageLock::Locked, true),
            Err(e) => (PageLock::Failed(e), false),
        };
        let identity = Identity {
            device: device.to_string(),
            recipient,
            kind,
            secret,
            locker,
            page_locked,
        };
        Unlocked {
            identity,
            page_lock,
        }
    }

    /// The device name this identity was unlocked as, within its vault.
    pub fn device(&self) -> &str {
        &self.device
    }

    /// The public key matching this identity's private key: the `age1…`
    /// string in `.age-recipients` and `.gage/config.toml`.
    pub fn recipient(&self) -> &str {
        &self.recipient
    }

    /// Which kind of key this is: the kind of every recipient of the vault
    /// it unlocks.
    pub fn kind(&self) -> KeyKind {
        self.kind
    }

    /// Whether the key material is actually pinned in memory. False is a
    /// supported state, not a failure: see `Vault::unlock`'s
    /// warn-and-proceed path.
    pub fn page_locked(&self) -> bool {
        self.page_locked
    }

    /// The key age decrypts with, of whichever kind this is, parsed afresh
    /// for one operation (ADR-0023): drop it as soon as that is done.
    pub(crate) fn decryptor(&self) -> Box<dyn age::Identity> {
        const VALIDATED: &str = "validated when the Identity was built";
        match self.kind {
            KeyKind::Classic => Box::new(parse_classic(&self.secret).expect(VALIDATED)),
            KeyKind::PostQuantum => Box::new(parse_pq(&self.secret).expect(VALIDATED)),
        }
    }

    /// An identity over a bare key (classic, or a
    /// [`TestKey`](crate::testsupport::TestKey) of either kind), unlocked
    /// and never page-locked, for tests that have no vault or file to
    /// unlock from.
    #[cfg(test)]
    pub(crate) fn for_tests(key: &impl KeyLineForTests) -> Identity {
        Identity::from_line_for_tests(&key.test_secret_line())
    }

    /// A fresh identity of `kind`, built as [`Identity::for_tests`] builds
    /// one.
    #[cfg(test)]
    pub(crate) fn generate_for_tests(kind: KeyKind) -> Identity {
        use age::secrecy::ExposeSecret;
        match kind {
            KeyKind::Classic => Identity::from_line_for_tests(
                crate::crypto::x25519::generate()
                    .to_string()
                    .expose_secret(),
            ),
            KeyKind::PostQuantum => Identity::from_line_for_tests(
                crate::crypto::pq::generate().to_string().expose_secret(),
            ),
        }
    }

    /// An identity over a private key line of either kind, built as
    /// [`Identity::for_tests`] builds one.
    #[cfg(test)]
    pub(crate) fn from_line_for_tests(line: &str) -> Identity {
        let KeyLine {
            secret,
            recipient,
            kind,
        } = KeyLine::parse(line.as_bytes()).expect("a test key line parses");
        Identity {
            device: "test-device".into(),
            recipient,
            kind,
            secret,
            locker: Arc::new(crate::crypto::locker::MemLocker),
            page_locked: false,
        }
    }
}

fn utf8(secret: &LockedBuf) -> Result<&str, InvalidKey> {
    std::str::from_utf8(secret.as_slice()).map_err(|_| InvalidKey("not UTF-8"))
}

fn parse_classic(secret: &LockedBuf) -> Result<age::x25519::Identity, InvalidKey> {
    utf8(secret)?.parse().map_err(InvalidKey)
}

fn parse_pq(secret: &LockedBuf) -> Result<age::pq::Identity, InvalidKey> {
    utf8(secret)?.parse().map_err(InvalidKey)
}

impl Drop for Identity {
    /// Wipe, then unlock, then free (the `LockedBuf` frees its pages when
    /// it drops after this). Zeroing comes first and happens regardless:
    /// leaving key material in memory because an unlock failed would be
    /// worse than the failure. Only a lock that took is released, since
    /// unlocking a page that was never locked is an error on some
    /// platforms. A failed unlock has nowhere to be reported from a
    /// destructor and changes nothing about what the process should do.
    fn drop(&mut self) {
        self.secret.as_mut_slice().zeroize();
        if self.page_locked {
            let _ = self.locker.unlock(self.secret.as_slice());
            self.page_locked = false;
        }
    }
}

// Never print the key, not even in a test failure.
impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("device", &self.device)
            .field("recipient", &self.recipient)
            .field("kind", &self.kind)
            .field("page_locked", &self.page_locked)
            .finish_non_exhaustive()
    }
}

/// A key a test can build an [`Identity`] over.
#[cfg(test)]
pub(crate) trait KeyLineForTests {
    fn test_secret_line(&self) -> zeroize::Zeroizing<String>;
}

#[cfg(test)]
impl KeyLineForTests for age::x25519::Identity {
    fn test_secret_line(&self) -> zeroize::Zeroizing<String> {
        use age::secrecy::ExposeSecret;
        zeroize::Zeroizing::new(self.to_string().expose_secret().to_string())
    }
}

#[cfg(test)]
impl KeyLineForTests for crate::testsupport::TestKey {
    fn test_secret_line(&self) -> zeroize::Zeroizing<String> {
        zeroize::Zeroizing::new(self.secret_line().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KeyKind;
    use age::secrecy::ExposeSecret;

    struct Refuses;

    impl Locker for Refuses {
        fn lock(&self, _: &[u8]) -> io::Result<()> {
            Err(io::Error::other("no mlock here"))
        }
        fn unlock(&self, _: &[u8]) -> io::Result<()> {
            panic!("a lock that never took must not be released");
        }
    }

    fn key_line() -> KeyLine {
        let key = crate::crypto::x25519::generate();
        KeyLine::parse(key.to_string().expose_secret().as_bytes()).unwrap()
    }

    fn line(kind: KeyKind) -> String {
        match kind {
            KeyKind::Classic => crate::crypto::x25519::generate()
                .to_string()
                .expose_secret()
                .to_string(),
            KeyKind::PostQuantum => crate::crypto::pq::generate()
                .to_string()
                .expose_secret()
                .to_string(),
        }
    }

    const KINDS: [KeyKind; 2] = [KeyKind::Classic, KeyKind::PostQuantum];

    /// Records every buffer it is asked to lock and unlock, as they were at
    /// the time, and always succeeds.
    #[derive(Default)]
    struct Records {
        locked: std::sync::Mutex<Vec<Vec<u8>>>,
        unlocked: std::sync::Mutex<Vec<Vec<u8>>>,
    }

    impl Locker for Records {
        fn lock(&self, buf: &[u8]) -> io::Result<()> {
            self.locked.lock().unwrap().push(buf.to_vec());
            Ok(())
        }
        fn unlock(&self, buf: &[u8]) -> io::Result<()> {
            self.unlocked.lock().unwrap().push(buf.to_vec());
            Ok(())
        }
    }

    #[test]
    fn key_line_parse_accepts_a_post_quantum_line_and_derives_its_recipient() {
        let key = crate::crypto::pq::generate();
        let parsed = KeyLine::parse(key.to_string().expose_secret().as_bytes()).unwrap();
        assert_eq!(parsed.recipient(), key.to_public().to_string());
        assert!(parsed.recipient().starts_with("age1pq1"));
        assert_eq!(parsed.kind(), KeyKind::PostQuantum);
    }

    #[test]
    fn key_line_parse_classifies_a_classic_line() {
        let key = crate::crypto::x25519::generate();
        let parsed = KeyLine::parse(key.to_string().expose_secret().as_bytes()).unwrap();
        assert_eq!(parsed.recipient(), key.to_public().to_string());
        assert_eq!(parsed.kind(), KeyKind::Classic);
    }

    // A line with the right prefix and the wrong body is refused, for
    // each kind, as is one with neither prefix.
    #[test]
    fn key_line_parse_refuses_a_bad_line() {
        for bad in [
            "AGE-SECRET-KEY-1NOTBECH32",
            "AGE-SECRET-KEY-PQ-1NOTBECH32",
            "AGE-PLUGIN-YUBIKEY-1QQQQ",
            "",
        ] {
            assert!(KeyLine::parse(bad.as_bytes()).is_err(), "{bad:?}");
        }
        // A classic key's body under the post-quantum prefix: the wrong
        // length for a seed, and a checksum over the wrong hrp.
        let classic = line(KeyKind::Classic);
        let relabelled = classic.replacen("AGE-SECRET-KEY-1", "AGE-SECRET-KEY-PQ-1", 1);
        assert!(KeyLine::parse(relabelled.as_bytes()).is_err());
    }

    #[test]
    fn decryptor_decrypts_for_both_kinds() {
        for kind in KINDS {
            let id = Identity::generate_for_tests(kind);
            let to = crate::crypto::crypt::Recipient::parse(id.recipient()).unwrap();
            let ct = crate::crypto::crypt::encrypt(b"for one kind", &[to]).unwrap();
            let pt = crate::crypto::crypt::decrypt_with(&ct, id.decryptor().as_ref()).unwrap();
            assert_eq!(pt, b"for one kind", "{kind}");
        }
    }

    #[test]
    fn generate_for_tests_builds_both_kinds() {
        for kind in KINDS {
            let id = Identity::generate_for_tests(kind);
            assert_eq!(id.kind(), kind);
            assert_eq!(
                crate::crypto::KeyKind::of_recipient(id.recipient()),
                Some(kind)
            );
            assert!(!id.page_locked());
        }
    }

    #[test]
    fn debug_never_prints_the_key_for_either_kind() {
        for kind in KINDS {
            let secret = line(kind);
            let u = Identity::from_key(
                "d",
                KeyLine::parse(secret.as_bytes()).unwrap(),
                Arc::new(Records::default()),
            );
            let shown = format!("{:?}", u.identity);
            assert!(!shown.contains(&secret), "{kind}: {shown}");
            assert!(!shown.contains("AGE-SECRET-KEY"), "{kind}: {shown}");
            assert!(shown.contains(u.identity.recipient()), "{kind}");
        }
    }

    // The key is wiped before its page lock comes off, whichever kind it is:
    // the locker's unlock sees the range it locked, all zeros.
    #[test]
    fn drop_zeroes_the_key_for_either_kind() {
        for kind in KINDS {
            let secret = line(kind);
            let records = Arc::new(Records::default());
            let u = Identity::from_key(
                "d",
                KeyLine::parse(secret.as_bytes()).unwrap(),
                records.clone(),
            );
            assert!(u.identity.page_locked());
            drop(u);
            let locked = records.locked.lock().unwrap().clone();
            let unlocked = records.unlocked.lock().unwrap().clone();
            assert_eq!(locked, vec![secret.as_bytes().to_vec()], "{kind}");
            assert_eq!(unlocked.len(), 1, "{kind}");
            assert_eq!(unlocked[0].len(), secret.len(), "{kind}");
            assert!(unlocked[0].iter().all(|&b| b == 0), "{kind}: not wiped");
        }
    }

    #[test]
    fn new_reports_a_taken_lock() {
        let u = Identity::from_key("d", key_line(), Arc::new(crate::crypto::locker::MemLocker));
        match u.page_lock {
            // Hosts that refuse mlock fail here; the identity is still usable.
            PageLock::Locked => assert!(u.identity.page_locked()),
            PageLock::Failed(_) => assert!(!u.identity.page_locked()),
        }
    }

    #[test]
    fn new_reports_a_refused_lock_with_a_usable_identity() {
        let u = Identity::from_key("d", key_line(), Arc::new(Refuses));
        assert!(matches!(&u.page_lock, PageLock::Failed(e) if e.to_string() == "no mlock here"));
        assert!(!u.identity.page_locked());
        assert_eq!(u.identity.device(), "d");
        // Dropping it must not call `unlock`.
    }
}
