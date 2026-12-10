//! age's hybrid post-quantum key types (ML-KEM-768 + X25519, `age1pq1…`
//! recipients, `AGE-SECRET-KEY-PQ-1…` identities). The counterpart of
//! [`crate::crypto::x25519`]: the rest of the library names these types
//! through here.

/// age's post-quantum recipient (public key).
pub type Recipient = age::pq::Recipient;

/// Generates a new post-quantum identity from the OS CSPRNG.
pub fn generate() -> age::pq::Identity {
    age::pq::Identity::generate()
}

#[cfg(test)]
mod tests {
    use age::secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn a_generated_identity_round_trips_through_its_string_form() {
        let key = generate();
        let line = key.to_string();
        assert!(line.expose_secret().starts_with("AGE-SECRET-KEY-PQ-1"));
        let parsed: age::pq::Identity = line.expose_secret().parse().unwrap();
        assert_eq!(parsed.to_string().expose_secret(), line.expose_secret());
        assert_eq!(parsed.to_public(), key.to_public());
    }

    #[test]
    fn its_recipient_parses_as_a_post_quantum_recipient() {
        let spelling = generate().to_public().to_string();
        assert!(spelling.starts_with("age1pq1"), "{spelling}");
        let parsed: Recipient = spelling.parse().unwrap();
        assert_eq!(parsed.to_string(), spelling);
    }

    #[test]
    fn the_identity_decrypts_what_was_sealed_to_its_recipient() {
        let key = generate();
        let ct = age::encrypt(&key.to_public(), b"post-quantum").unwrap();
        assert_eq!(age::decrypt(&key, &ct).unwrap(), b"post-quantum");
        let stranger = generate();
        assert!(age::decrypt(&stranger, &ct).is_err());
    }
}
