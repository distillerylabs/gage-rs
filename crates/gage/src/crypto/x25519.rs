//! The one place gage names age's classic X25519 key types: the keys of
//! classic (format v3) vaults. Post-quantum keys are [`crate::crypto::pq`]'s.
//!
//! age 0.13 deprecates `age::x25519::Recipient` and
//! `age::x25519::Identity::generate` in favour of its post-quantum `age::pq`
//! types. gage's format (v3) is X25519: device keys, the recovery key and
//! every `.age-recipients` line. Moving off it is a format change, so gage
//! stays on X25519 for now and allows the deprecation here, and only here
//! (ADR-0086). Everything else goes through this module, so a later move to
//! `age::pq` starts from one list of call sites.

/// age's X25519 recipient (public key).
#[allow(deprecated)]
pub type Recipient = age::x25519::Recipient;

/// Generates a new X25519 identity from the OS CSPRNG.
#[allow(deprecated)]
pub fn generate() -> age::x25519::Identity {
    age::x25519::Identity::generate()
}
