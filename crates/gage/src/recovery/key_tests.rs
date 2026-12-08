//! The recovery keypair.

use age::secrecy::ExposeSecret;
use zeroize::Zeroize;

use super::*;
use crate::crypto::{KeyKind, agekey};

#[test]
fn new_recovery_key_returns_a_valid_recipient() {
    let key = new_recovery_key(KeyKind::Classic).unwrap();
    agekey::validate_recipient(&key.pubkey).unwrap();
    assert!(key.pubkey.starts_with("age1"));
}

#[test]
fn new_recovery_key_secret_parses_back_to_the_same_pubkey() {
    let key = new_recovery_key(KeyKind::Classic).unwrap();
    assert!(key.secret.starts_with("AGE-SECRET-KEY-1"));
    let parsed: age::x25519::Identity = key.secret.parse().unwrap();
    assert_eq!(parsed.to_public().to_string(), key.pubkey);
}

#[test]
fn new_recovery_key_is_different_each_call() {
    let (a, b) = (
        new_recovery_key(KeyKind::Classic).unwrap(),
        new_recovery_key(KeyKind::Classic).unwrap(),
    );
    assert_ne!(a.pubkey, b.pubkey);
    assert_ne!(a.secret.as_str(), b.secret.as_str());
}

#[test]
fn zeroing_recovery_secret_leaves_pubkey_intact() {
    let mut key = new_recovery_key(KeyKind::Classic).unwrap();
    let pubkey = key.pubkey.clone();
    key.secret.zeroize();
    assert!(key.secret.is_empty());
    assert_eq!(key.pubkey, pubkey);
}

#[test]
fn recovery_key_debug_redacts_the_secret() {
    let key = new_recovery_key(KeyKind::Classic).unwrap();
    let shown = format!("{key:?}");
    assert!(!shown.contains(key.secret.as_str()));
    assert!(!shown.contains("AGE-SECRET-KEY"));
    assert!(shown.contains(&key.pubkey));
    // Keep the import honest: the secret is what age itself would print.
    let parsed: age::x25519::Identity = key.secret.parse().unwrap();
    assert_eq!(parsed.to_string().expose_secret(), key.secret.as_str());
}

#[test]
fn a_post_quantum_recovery_key_is_a_short_line_and_a_pq_recipient() {
    let key = new_recovery_key(KeyKind::PostQuantum).unwrap();
    assert!(key.secret.starts_with("AGE-SECRET-KEY-PQ-1"));
    // A 32-byte seed: the paper copy and the re-type check barely change.
    assert!(
        (70..=80).contains(&key.secret.len()),
        "{} characters",
        key.secret.len()
    );
    agekey::validate_recipient_for(&key.pubkey, KeyKind::PostQuantum).unwrap();
    let parsed: age::pq::Identity = key.secret.parse().unwrap();
    assert_eq!(parsed.to_public().to_string(), key.pubkey);
    assert!(!format!("{key:?}").contains(key.secret.as_str()));
}

#[test]
fn a_classic_recovery_key_is_classic() {
    let key = new_recovery_key(KeyKind::Classic).unwrap();
    agekey::validate_recipient_for(&key.pubkey, KeyKind::Classic).unwrap();
}

#[test]
fn the_recovery_label_is_the_documented_one() {
    assert_eq!(RECOVERY_DEVICE_LABEL, "recovery-paper-key");
}
