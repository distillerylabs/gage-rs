//! Validates the shape of an age public key, an `age1...` Bech32 string
//! (BIP-173), without any cryptographic operation, so a malformed
//! `--recipient` fails at the boundary rather than as a confusing encrypt
//! failure later.
//!
//! Shape-only is deliberate, and weaker than parsing a key gage is about
//! to encrypt to: it accepts every recipient `.age-recipients` may legally
//! hold, including plugin recipients (`age1yubikey1...`) this build can't
//! encrypt to itself, so a vault shared with a device that uses one still
//! round-trips its config. That is also why this is not the `age` crate's
//! X25519 parser (ADR-0022).

use crate::crypto::{KeyKind, PQ_RECIPIENT_HRP};
use crate::error::{ErrorKind, HasKind};

/// Bech32's 32-character data alphabet.
const CHARSET: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";

/// Bech32's own string-length cap (BIP-173).
const MAX_LENGTH: usize = 90;

/// The exact length of a post-quantum (`age1pq1…`) recipient: a 1,216-byte
/// X-Wing public key, far past Bech32's own cap, which age lifts for it.
/// Exact rather than a ceiling, because every such key is this long.
/// `pq_recipient_length_is_a_real_keys` derives it from a generated key.
const PQ_RECIPIENT_LENGTH: usize = 1959;

/// What every age secret key (identity) starts with, classic
/// (`AGE-SECRET-KEY-1…`) or post-quantum (`AGE-SECRET-KEY-PQ-1…`), in
/// either case. A real one is valid Bech32 whose hrp starts with `age`, so
/// the shape check alone would pass it.
const SECRET_KEY_MARKER: &[u8] = b"age-secret-key-";

/// The polymod target for standard Bech32 (Bech32m's differs); age
/// recipients use standard Bech32.
const CHECKSUM_CONST: u32 = 1;

/// Why a string is not a well-formed age recipient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    WrongLength,
    MixedCase,
    /// No `1` separating the human-readable part from the data, or too
    /// little data after it to hold a checksum.
    NoSeparator,
    /// The human-readable part doesn't start with `age`.
    NotAge(String),
    NonPrintableHrp,
    NotInCharset(char),
    Checksum,
    /// A secret key (identity), pasted where its public key belongs.
    /// Refused before any other check, and the error that carries it
    /// withholds the input (#275).
    IsSecretKey,
    /// Well-formed, but not the kind of key the caller needs.
    WrongKind {
        expected: KeyKind,
        found: KeyKind,
    },
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reason::WrongLength => f.write_str("wrong length"),
            Reason::MixedCase => f.write_str("mixed case"),
            Reason::NoSeparator => f.write_str("missing separator or data too short"),
            Reason::NotAge(hrp) => {
                write!(f, "human-readable part {hrp:?} does not start with \"age\"")
            }
            Reason::NonPrintableHrp => {
                f.write_str("human-readable part contains non-printable characters")
            }
            Reason::NotInCharset(c) => write!(f, "character {c:?} is not in the Bech32 charset"),
            Reason::Checksum => f.write_str("checksum mismatch"),
            Reason::IsSecretKey => {
                f.write_str("it is a secret key; give its public key (age1…) instead")
            }
            Reason::WrongKind { expected, found } => {
                write!(f, "a {found} key where a {expected} one is required")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{} is not a valid age recipient: {reason}", shown(.recipient))]
pub struct Error {
    /// The string refused, or `None` when it is withheld: a secret key is
    /// never kept, so no frontend can echo it ([`Reason::IsSecretKey`]).
    pub recipient: Option<String>,
    pub reason: Reason,
}

fn shown(recipient: &Option<String>) -> String {
    match recipient {
        Some(s) => format!("{:?}", abbreviated(s)),
        None => "that key".to_string(),
    }
}

/// `s` as an error shows it: whole up to Bech32's own length, and beyond
/// that its start and end around an ellipsis, so a post-quantum key (1,959
/// characters) or a pasted blob doesn't flood the message. The `{:?}` it is
/// shown through still escapes whatever it keeps.
pub(crate) fn abbreviated(s: &str) -> String {
    let count = s.chars().count();
    if count <= MAX_LENGTH {
        return s.to_string();
    }
    let head: String = s.chars().take(24).collect();
    let tail: String = s.chars().skip(count - 12).collect();
    format!("{head}…{tail}")
}

impl HasKind for Error {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Usage
    }

    fn remedy(&self) -> Option<crate::error::Remedy> {
        match self.reason {
            Reason::WrongKind { expected, found } => {
                Some(crate::error::Remedy::WrongKeyKind { expected, found })
            }
            _ => None,
        }
    }
}

/// Whether `s` is a well-formed age recipient: valid Bech32 (charset,
/// single case, checksum) whose human-readable part starts with `age`.
/// That covers a plain X25519 recipient (hrp `age`) and a plugin one (hrp
/// `age1yubikey`: by Bech32's own rule the split is at the *last* `1`).
pub fn validate_recipient(s: &str) -> Result<(), Error> {
    check(s).map_err(|reason| Error {
        recipient: (reason != Reason::IsSecretKey).then(|| s.to_string()),
        reason,
    })
}

/// Whether `s` carries an age secret key anywhere, in either case: a
/// paste that is padded, quoted, truncated or glued to a flag still holds
/// one, and is the likeliest to fail some other check that would show it.
/// No recipient contains the marker: Bech32 data has no `-`.
pub(crate) fn contains_secret_key(s: &str) -> bool {
    s.as_bytes()
        .windows(SECRET_KEY_MARKER.len())
        .any(|w| w.eq_ignore_ascii_case(SECRET_KEY_MARKER))
}

/// [`validate_recipient`], and then that the key is of `kind`.
/// The one check a caller that knows which kind its vault holds goes
/// through: shape first, so a malformed string is reported as malformed.
pub fn validate_recipient_for(s: &str, kind: KeyKind) -> Result<(), Error> {
    validate_recipient(s)?;
    let found = KeyKind::of_recipient(s).expect("a valid recipient's hrp starts with age");
    if found != kind {
        return Err(Error {
            recipient: Some(s.to_string()),
            reason: Reason::WrongKind {
                expected: kind,
                found,
            },
        });
    }
    Ok(())
}

fn check(s: &str) -> Result<(), Reason> {
    // First, so no other reason, each of which shows the input, can be
    // the one a secret key is refused for.
    if contains_secret_key(s) {
        return Err(Reason::IsSecretKey);
    }
    // The longest legal string bounds the work before anything else is
    // looked at; the per-hrp cap follows once the hrp is known.
    if s.len() < 8 || s.len() > PQ_RECIPIENT_LENGTH {
        return Err(Reason::WrongLength);
    }
    let lower = s.to_lowercase();
    if lower != s && s.to_uppercase() != s {
        return Err(Reason::MixedCase);
    }
    let sep = match lower.rfind('1') {
        Some(i) if i >= 1 && i + 7 <= lower.len() => i,
        _ => return Err(Reason::NoSeparator),
    };
    let (hrp, data) = (&lower[..sep], &lower[sep + 1..]);
    if !hrp.starts_with("age") {
        return Err(Reason::NotAge(hrp.to_string()));
    }
    let length_ok = if hrp == PQ_RECIPIENT_HRP {
        s.len() == PQ_RECIPIENT_LENGTH
    } else {
        s.len() <= MAX_LENGTH
    };
    if !length_ok {
        return Err(Reason::WrongLength);
    }
    if !is_printable_ascii(hrp) {
        return Err(Reason::NonPrintableHrp);
    }
    let mut values = hrp_expand(hrp);
    for c in data.chars() {
        let value = CHARSET.find(c).ok_or(Reason::NotInCharset(c))?;
        // CHARSET is 32 ASCII characters, so a byte index is a value.
        values.push(value as u32);
    }
    if polymod(&values) != CHECKSUM_CONST {
        return Err(Reason::Checksum);
    }
    Ok(())
}

fn is_printable_ascii(s: &str) -> bool {
    s.chars().all(|c| ('!'..='~').contains(&c))
}

fn polymod(values: &[u32]) -> u32 {
    const GENERATOR: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
    let mut chk: u32 = 1;
    for v in values {
        let top = chk >> 25;
        chk = ((chk & 0x1ffffff) << 5) ^ v;
        for (i, g) in GENERATOR.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= g;
            }
        }
    }
    chk
}

/// The human-readable part as polymod input: each character's high bits,
/// a zero, then each character's low bits (BIP-173). Only called on a
/// part [`is_printable_ascii`] accepted.
fn hrp_expand(hrp: &str) -> Vec<u32> {
    let bytes = hrp.bytes().map(u32::from);
    bytes
        .clone()
        .map(|b| b >> 5)
        .chain(std::iter::once(0))
        .chain(bytes.map(|b| b & 31))
        .collect()
}

#[cfg(test)]
mod tests {
    // A post-quantum key in an error is shortened; a classic one is whole.
    #[test]
    fn an_error_abbreviates_only_a_long_key() {
        let pq = crate::crypto::pq::generate().to_public().to_string();
        let err = validate_recipient_for(&pq, KeyKind::Classic).unwrap_err();
        let msg = err.to_string();
        assert!(msg.len() < 200, "{msg}");
        assert!(
            msg.contains(&pq[..24]) && msg.contains(&pq[pq.len() - 12..]),
            "{msg}"
        );
        assert_eq!(err.recipient, Some(pq), "the field keeps it whole");

        let classic = crate::crypto::x25519::generate().to_public().to_string();
        let msg = validate_recipient_for(&classic, KeyKind::PostQuantum)
            .unwrap_err()
            .to_string();
        assert!(msg.contains(&classic), "{msg}");
    }

    use super::*;

    // Real, checksum-valid Bech32 strings from an independent encoder: the plain X25519 hrp and a plugin-style nested hrp, the
    // two shapes validate_recipient has to accept.
    const VALID_X25519: &str = "age1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0savhh7m";
    const VALID_PLUGIN: &str =
        "age1yubikey1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0s9hkmc0";

    fn reason(s: &str) -> Reason {
        validate_recipient(s).unwrap_err().reason
    }

    #[test]
    fn validate_recipient_accepts() {
        for s in [VALID_X25519, VALID_PLUGIN] {
            assert_eq!(validate_recipient(s), Ok(()), "{s}");
        }
        // Single case either way is legal Bech32.
        assert_eq!(validate_recipient(&VALID_X25519.to_uppercase()), Ok(()));
    }

    #[test]
    fn validate_recipient_rejects_bad_checksum() {
        let mutated = format!("{}x", &VALID_X25519[..VALID_X25519.len() - 1]);
        assert_ne!(mutated, VALID_X25519);
        assert_eq!(reason(&mutated), Reason::Checksum);
    }

    #[test]
    fn validate_recipient_rejects_malformed() {
        for (s, want) in [
            ("", Reason::WrongLength),
            ("not-an-age-key", Reason::NoSeparator),
            ("age1", Reason::WrongLength),
            ("age1bad checksum here!!", Reason::NotInCharset('b')),
            (
                "AGE1QQQSYQCYQ5RQWZQFPG9SCRGWPUGPZYSNZS23V9CCRYDPK8QARC0SAVHh7m",
                Reason::MixedCase,
            ),
            (
                "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBogus",
                Reason::MixedCase,
            ),
            (
                "bitcoin1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0savhh7m",
                Reason::NotAge("bitcoin".into()),
            ),
        ] {
            assert_eq!(reason(s), want, "{s:?}");
        }
    }

    // The plan's cases: an identity is not a recipient, and too long is
    // refused before anything else is looked at.
    #[test]
    fn validate_recipient_rejects_an_identity_and_an_overlong_string() {
        let identity =
            "AGE-SECRET-KEY-1QQQSYQCYQ5RQWZQFPG9SCRGWPUGPZYSNZS23V9CCRYDPK8QARC0SQEXAMPLE";
        assert_eq!(reason(identity), Reason::IsSecretKey);
        let long = format!("age1{}", "q".repeat(MAX_LENGTH));
        assert_eq!(reason(&long), Reason::WrongLength);
    }

    /// A real secret key of each kind, as its owner would paste it.
    fn real_secret_keys() -> Vec<String> {
        use age::secrecy::ExposeSecret;
        vec![
            crate::crypto::x25519::generate()
                .to_string()
                .expose_secret()
                .to_string(),
            crate::crypto::pq::generate()
                .to_string()
                .expose_secret()
                .to_string(),
        ]
    }

    /// Whether `shown` carries any of `key`'s Bech32 data: the part after
    /// the last `1`, which is the secret. A 12-character run is far past
    /// anything a coincidence in an error message could produce.
    fn leaks(shown: &str, key: &str) -> bool {
        let data = &key[key.rfind('1').unwrap() + 1..];
        let shown = shown.to_uppercase();
        data.as_bytes()
            .windows(12)
            .any(|w| shown.contains(std::str::from_utf8(w).unwrap()))
    }

    // A real secret key is valid Bech32 whose hrp starts with "age", so
    // shape alone would pass it, and then call it a classic recipient
    // (#275). It is refused as a secret key, for either vault kind, and
    // neither the error's Display nor its Debug carries it.
    #[test]
    fn a_real_secret_key_is_refused_as_one_and_never_shown() {
        for key in real_secret_keys() {
            assert!(key.starts_with("AGE-SECRET-KEY-"), "generated a secret key");
            let mut errors = vec![validate_recipient(&key).unwrap_err()];
            for kind in [KeyKind::Classic, KeyKind::PostQuantum] {
                errors.push(validate_recipient_for(&key, kind).unwrap_err());
            }
            for err in errors {
                assert_eq!(err.reason, Reason::IsSecretKey);
                assert_eq!(err.recipient, None, "the error doesn't keep it");
                assert_eq!(err.kind(), ErrorKind::Usage);
                assert!(err.remedy().is_none(), "not a wrong-kind remedy");
                let (shown, debug) = (err.to_string(), format!("{err:?}"));
                assert!(shown.contains("secret key"), "{shown}");
                assert!(!leaks(&shown, &key), "Display leaks the key: {shown}");
                assert!(!leaks(&debug, &key), "Debug leaks the key: {debug}");
            }
        }
    }

    // However it is mangled on the way in (lower case, padded, quoted,
    // truncated, glued to a flag, past any length cap), a string carrying
    // a secret key is still refused as one, and still never shown: those
    // are the pastes most likely to fail some other check first.
    #[test]
    fn a_mangled_secret_key_is_still_refused_and_never_shown() {
        for key in real_secret_keys() {
            for pasted in [
                key.to_lowercase(),
                format!(" {key}\n"),
                format!("\"{key}\""),
                key[..key.len() - 5].to_string(),
                format!("--recipient={key}"),
                format!("{key}{}", "Q".repeat(PQ_RECIPIENT_LENGTH)),
            ] {
                let err = validate_recipient(&pasted).unwrap_err();
                assert_eq!(err.reason, Reason::IsSecretKey, "{:?}", err.reason);
                assert_eq!(err.recipient, None);
                assert!(!leaks(&err.to_string(), &key), "{err}");
                assert!(!leaks(&format!("{err:?}"), &key), "{err:?}");
            }
        }
    }

    // The post-quantum cap is exact, and derived from a real key rather
    // than worked out by hand.
    #[test]
    fn pq_recipient_length_is_a_real_keys() {
        let spelling = crate::crypto::pq::generate().to_public().to_string();
        assert_eq!(spelling.len(), PQ_RECIPIENT_LENGTH);
    }

    #[test]
    fn validate_recipient_accepts_a_post_quantum_recipient() {
        let spelling = crate::crypto::pq::generate().to_public().to_string();
        assert_eq!(validate_recipient(&spelling), Ok(()));
        assert_eq!(validate_recipient(&spelling.to_uppercase()), Ok(()));
    }

    #[test]
    fn validate_recipient_refuses_a_truncated_or_overlong_post_quantum_recipient() {
        let spelling = crate::crypto::pq::generate().to_public().to_string();
        let truncated = &spelling[..spelling.len() - 1];
        let overlong = format!("{spelling}q");
        let way_overlong = format!("{spelling}{}", "q".repeat(500));
        for s in [truncated, &overlong, &way_overlong] {
            assert_eq!(reason(s), Reason::WrongLength, "{} chars", s.len());
        }
    }

    // Raising the cap for one HRP must not raise it for the others.
    #[test]
    fn a_classic_or_plugin_recipient_keeps_the_bech32_cap() {
        let classic = format!("age1{}", "q".repeat(MAX_LENGTH - 3));
        let plugin = format!("age1yubikey1{}", "q".repeat(MAX_LENGTH - 11));
        for s in [classic, plugin] {
            assert_eq!(s.len(), MAX_LENGTH + 1);
            assert_eq!(reason(&s), Reason::WrongLength, "{s}");
        }
    }

    #[test]
    fn validate_recipient_for_accepts_the_matching_kind() {
        let pq = crate::crypto::pq::generate().to_public().to_string();
        assert_eq!(
            validate_recipient_for(VALID_X25519, KeyKind::Classic),
            Ok(())
        );
        assert_eq!(validate_recipient_for(&pq, KeyKind::PostQuantum), Ok(()));
        // A plugin recipient is classic, as before.
        assert_eq!(
            validate_recipient_for(VALID_PLUGIN, KeyKind::Classic),
            Ok(())
        );
    }

    #[test]
    fn validate_recipient_for_refuses_the_other_kind() {
        let pq = crate::crypto::pq::generate().to_public().to_string();
        for (s, expected, found) in [
            (VALID_X25519, KeyKind::PostQuantum, KeyKind::Classic),
            (VALID_PLUGIN, KeyKind::PostQuantum, KeyKind::Classic),
            (pq.as_str(), KeyKind::Classic, KeyKind::PostQuantum),
        ] {
            let err = validate_recipient_for(s, expected).unwrap_err();
            assert_eq!(err.reason, Reason::WrongKind { expected, found }, "{s}");
            assert_eq!(err.kind(), ErrorKind::Usage);
            assert!(err.to_string().contains(&format!("{found} key")), "{err}");
        }
    }

    // A malformed string is reported as malformed, whichever kind was
    // asked for: shape comes before kind.
    #[test]
    fn validate_recipient_for_reports_shape_before_kind() {
        let err = validate_recipient_for("not-an-age-key", KeyKind::PostQuantum).unwrap_err();
        assert_eq!(err.reason, Reason::NoSeparator);
    }

    // A space has no
    // case, so it clears the mixed-case check and reaches this one.
    #[test]
    fn validate_recipient_rejects_non_printable_hrp() {
        let err = validate_recipient("age 1qqqqqqqqqq").unwrap_err();
        assert_eq!(err.reason, Reason::NonPrintableHrp);
        assert!(err.to_string().contains("non-printable"), "{err}");
    }

    #[test]
    fn is_printable_ascii_boundaries() {
        for (c, want) in [(' ', false), ('!', true), ('~', true), ('\u{7f}', false)] {
            assert_eq!(is_printable_ascii(&c.to_string()), want, "{c:?}");
        }
    }

    #[test]
    fn errors_are_usage_and_name_the_input() {
        let err = validate_recipient("not-a-valid-key").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(err.to_string().contains("\"not-a-valid-key\""), "{err}");
    }
}
