//! `Vault::verify_recovery_key`.

use super::*;
use crate::crypto::KeyKind;
use crate::error::{ErrorKind, HasKind};
use crate::storage::vaultconfig;
use crate::trust::recipient::recipient_tests::dirs_in;
use crate::vault::{CreateSpec, LabelledRecipient, Vault};

struct Fixture {
    _root: tempfile::TempDir,
    vault: Vault,
    device_secret: String,
    recovery: RecoveryKey,
}

fn fixture() -> Fixture {
    fixture_of(KeyKind::Classic)
}

/// A vault whose device and recovery keys are both of `kind`: a vault
/// can't mix them.
fn fixture_of(kind: KeyKind) -> Fixture {
    use age::secrecy::ExposeSecret;
    let root = tempfile::tempdir().unwrap();
    let (device_secret, device_pubkey) = match kind {
        KeyKind::Classic => {
            let k = crate::crypto::x25519::generate();
            (k.to_string(), k.to_public().to_string())
        }
        KeyKind::PostQuantum => {
            let k = crate::crypto::pq::generate();
            (k.to_string(), k.to_public().to_string())
        }
    };
    let recovery = new_recovery_key(kind).unwrap();
    let vault = Vault::create(
        &dirs_in(root.path()),
        &CreateSpec {
            name: "personal".into(),
            id: vaultconfig::VaultId::new(),
            path: root.path().join("vault"),
            vault_type: crate::storage::vaultconfig::VaultType::Git,
            method: "passphrase".into(),
            device: "laptop-1".into(),
            recipients: vec![device_pubkey],
            extra_recipients: vec![LabelledRecipient {
                device: RECOVERY_DEVICE_LABEL.into(),
                pubkey: recovery.pubkey.clone(),
            }],
            remote: None,
        },
    )
    .unwrap();
    Fixture {
        _root: root,
        vault,
        device_secret: device_secret.expose_secret().to_string(),
        recovery,
    }
}

#[test]
fn verify_recovery_key() {
    let f = fixture();

    // The right key.
    assert_eq!(
        f.vault.verify_recovery_key(&f.recovery.secret).unwrap(),
        RECOVERY_DEVICE_LABEL
    );

    // A device's key returns that device's label: the caller decides
    // whether that is what it wanted.
    assert_eq!(
        f.vault.verify_recovery_key(&f.device_secret).unwrap(),
        "laptop-1"
    );

    // Surrounding whitespace, as a paste leaves it.
    let padded = format!("  \n{}\r\n\t", f.recovery.secret.as_str());
    assert_eq!(
        f.vault.verify_recovery_key(&padded).unwrap(),
        RECOVERY_DEVICE_LABEL
    );

    // A valid stranger.
    let stranger = new_recovery_key(KeyKind::Classic).unwrap();
    let err = f.vault.verify_recovery_key(&stranger.secret).unwrap_err();
    assert!(
        matches!(&err, RecoveryError::NotARecipient { pubkey, vault }
        if *pubkey == stranger.pubkey && vault == "personal")
    );
    assert_eq!(err.kind(), ErrorKind::LockedOrAuth);
    assert!(!err.to_string().contains(stranger.secret.as_str()));

    // Garbage, and a near miss: a real key with its last character cut off.
    let truncated = &f.recovery.secret[..f.recovery.secret.len() - 1];
    for garbage in ["", "hello", "age1notasecret", truncated] {
        let err = f.vault.verify_recovery_key(garbage).unwrap_err();
        assert!(matches!(err, RecoveryError::MalformedRecoveryKey), "{err}");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(
            garbage.is_empty() || !err.to_string().contains(garbage),
            "Display echoed the input: {err}"
        );
    }
}

// A post-quantum recovery key is verified as a classic one is: mapped to
// its label, a device's to the device's, a stranger's refused.
#[test]
fn verify_recovery_key_post_quantum() {
    let f = fixture_of(KeyKind::PostQuantum);
    assert!(f.recovery.secret.starts_with("AGE-SECRET-KEY-PQ-1"));
    assert_eq!(
        f.vault.verify_recovery_key(&f.recovery.secret).unwrap(),
        RECOVERY_DEVICE_LABEL
    );
    assert_eq!(
        f.vault.verify_recovery_key(&f.device_secret).unwrap(),
        "laptop-1"
    );
    let padded = format!("  \n{}\r\n\t", f.recovery.secret.as_str());
    assert_eq!(
        f.vault.verify_recovery_key(&padded).unwrap(),
        RECOVERY_DEVICE_LABEL
    );

    let stranger = new_recovery_key(KeyKind::PostQuantum).unwrap();
    let err = f.vault.verify_recovery_key(&stranger.secret).unwrap_err();
    assert!(
        matches!(&err, RecoveryError::NotARecipient { pubkey, .. } if *pubkey == stranger.pubkey)
    );

    let truncated = &f.recovery.secret[..f.recovery.secret.len() - 1];
    let err = f.vault.verify_recovery_key(truncated).unwrap_err();
    assert!(matches!(err, RecoveryError::MalformedRecoveryKey), "{err}");
}
