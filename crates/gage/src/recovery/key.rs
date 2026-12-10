//! The recovery keypair. No I/O: generating one touches neither disk nor
//! vault.

use age::secrecy::ExposeSecret;
use zeroize::Zeroizing;

use super::RecoveryError;
use crate::crypto::KeyKind;
use crate::crypto::identity::KeyLine;
use crate::vault::Vault;

/// A freshly generated recovery keypair. `secret` is the one thing a
/// frontend must show the human once; the library never persists it.
pub struct RecoveryKey {
    /// The `age1...` (or `age1pq1...`) recipient to register.
    pub pubkey: String,
    /// The `AGE-SECRET-KEY-1...` (or `AGE-SECRET-KEY-PQ-1...`) line, zeroed
    /// on drop (ADR-0027).
    pub secret: Zeroizing<String>,
}

// Hand-written so a stray `{:?}` can never print the secret.
impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecoveryKey")
            .field("pubkey", &self.pubkey)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// Generates a new recovery keypair of `kind`: the kind of the vault it
/// will be registered in.
pub fn new_recovery_key(kind: KeyKind) -> Result<RecoveryKey, RecoveryError> {
    // Each SecretString is dropped (and zeroed) at the end of its arm; only
    // the Zeroizing copy outlives it.
    let (secret, pubkey) = match kind {
        KeyKind::Classic => {
            let identity = crate::crypto::x25519::generate();
            (
                Zeroizing::new(identity.to_string().expose_secret().to_string()),
                identity.to_public().to_string(),
            )
        }
        KeyKind::PostQuantum => {
            let identity = crate::crypto::pq::generate();
            (
                Zeroizing::new(identity.to_string().expose_secret().to_string()),
                identity.to_public().to_string(),
            )
        }
    };
    Ok(RecoveryKey { pubkey, secret })
}

impl Vault {
    /// Checks a pasted recovery secret against this vault's recipients and
    /// returns the label it is registered under.
    ///
    /// It reads only the plaintext recipient list: no unlock, no decryption,
    /// no lock. A device's key is accepted too and returns that device's
    /// label; whether that is what the human meant is the caller's call.
    ///
    /// Surrounding whitespace is trimmed, as a paste leaves it. This neither
    /// retains nor zeroes `secret`: wiping the caller's buffer is the
    /// caller's job, unlike `recover_device`, which takes ownership of the
    /// secret it uses.
    pub fn verify_recovery_key(&self, secret: &str) -> Result<String, RecoveryError> {
        // Either kind, by its prefix. The parse error is dropped, not
        // wrapped: it can quote the input.
        let key = KeyLine::parse(secret.trim().as_bytes())
            .map_err(|_| RecoveryError::MalformedRecoveryKey)?;
        let pubkey = key.recipient().to_string();
        drop(key);
        self.recipients()?
            .into_iter()
            .find(|r| r.pubkey == pubkey)
            .map(|r| r.device)
            .ok_or_else(|| RecoveryError::NotARecipient {
                pubkey,
                vault: self.name.clone(),
            })
    }
}
