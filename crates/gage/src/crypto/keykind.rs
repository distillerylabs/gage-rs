//! Which family of age key something is: classic X25519 (format v3) or
//! hybrid post-quantum (format v4). A file can't mix them, so neither can a
//! vault.

/// The family of an age key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyKind {
    /// X25519: `age1…` recipients, `AGE-SECRET-KEY-1…` identities. Plugin
    /// recipients (`age1yubikey1…`) count as classic too.
    Classic,
    /// ML-KEM-768 + X25519: `age1pq1…` recipients,
    /// `AGE-SECRET-KEY-PQ-1…` identities.
    PostQuantum,
}

/// The Bech32 human-readable part of a post-quantum identity, with its
/// separator: how its key line is recognised.
pub(crate) const PQ_SECRET_KEY_PREFIX: &str = "AGE-SECRET-KEY-PQ-1";

/// The same for a classic identity.
pub(crate) const CLASSIC_SECRET_KEY_PREFIX: &str = "AGE-SECRET-KEY-1";

/// A post-quantum recipient's human-readable part.
pub(crate) const PQ_RECIPIENT_HRP: &str = "age1pq";

impl KeyKind {
    /// The kind of a private key line, by its prefix alone; `None` if it is
    /// neither. It doesn't parse the key.
    pub fn of_secret_line(line: &[u8]) -> Option<KeyKind> {
        // Post-quantum first, so the check doesn't hinge on the two
        // prefixes happening to differ before the classic one ends.
        if line.starts_with(PQ_SECRET_KEY_PREFIX.as_bytes()) {
            Some(KeyKind::PostQuantum)
        } else if line.starts_with(CLASSIC_SECRET_KEY_PREFIX.as_bytes()) {
            Some(KeyKind::Classic)
        } else {
            None
        }
    }

    /// The kind of a recipient, by its human-readable part alone (either
    /// case); `None` if that doesn't start with `age`. It doesn't validate
    /// the key: `agekey` does.
    pub fn of_recipient(s: &str) -> Option<KeyKind> {
        // Bech32 splits at the last `1`: the data alphabet has none.
        let hrp = &s[..s.rfind('1')?];
        if hrp.eq_ignore_ascii_case(PQ_RECIPIENT_HRP) {
            Some(KeyKind::PostQuantum)
        } else if hrp.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("age")) {
            Some(KeyKind::Classic)
        } else {
            None
        }
    }
}

impl std::fmt::Display for KeyKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            KeyKind::Classic => "classic",
            KeyKind::PostQuantum => "post-quantum",
        })
    }
}

#[cfg(test)]
mod tests {
    use age::secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn of_secret_line_classifies_real_keys() {
        let classic = crate::crypto::x25519::generate().to_string();
        let pq = crate::crypto::pq::generate().to_string();
        assert_eq!(
            KeyKind::of_secret_line(classic.expose_secret().as_bytes()),
            Some(KeyKind::Classic)
        );
        assert_eq!(
            KeyKind::of_secret_line(pq.expose_secret().as_bytes()),
            Some(KeyKind::PostQuantum)
        );
    }

    #[test]
    fn of_secret_line_refuses_what_is_not_a_key_line() {
        for line in [
            &b""[..],
            b"# public key: age1...",
            b"AGE-SECRET-KEY-",
            b"AGE-SECRET-KEY-PQ-",
            b"age-secret-key-1qqqq",
            b"AGE-PLUGIN-YUBIKEY-1QQQQ",
        ] {
            assert_eq!(KeyKind::of_secret_line(line), None, "{line:?}");
        }
    }

    #[test]
    fn of_recipient_classifies_by_hrp() {
        let classic = crate::crypto::x25519::generate().to_public().to_string();
        let pq = crate::crypto::pq::generate().to_public().to_string();
        for (s, want) in [
            (classic.as_str(), Some(KeyKind::Classic)),
            (&classic.to_uppercase(), Some(KeyKind::Classic)),
            (pq.as_str(), Some(KeyKind::PostQuantum)),
            (&pq.to_uppercase(), Some(KeyKind::PostQuantum)),
            (
                "age1yubikey1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0s9hkmc0",
                Some(KeyKind::Classic),
            ),
            ("bitcoin1qqqqqqq", None),
            ("not-a-key", None),
            ("", None),
        ] {
            assert_eq!(KeyKind::of_recipient(s), want, "{s}");
        }
    }

    #[test]
    fn display_names_the_kind() {
        assert_eq!(KeyKind::Classic.to_string(), "classic");
        assert_eq!(KeyKind::PostQuantum.to_string(), "post-quantum");
    }
}
