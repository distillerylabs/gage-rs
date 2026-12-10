//! The one place gage names age's classic X25519 key types: the keys of
//! classic (format v3) vaults. Post-quantum keys are [`crate::crypto::pq`]'s.
//!
//! age 0.13 deprecates `age::x25519::Recipient` and
//! `age::x25519::Identity::generate` in favour of its post-quantum `age::pq`
//! types. New vaults are post-quantum (format v4), but this build still
//! reads and writes v3 vaults, whose device keys, recovery key and every
//! `.age-recipients` line are X25519 (ADR-0087, which supersedes
//! ADR-0086). So the deprecation is allowed here, and only here, until v3
//! support is dropped.

/// age's X25519 recipient (public key).
#[allow(deprecated)]
pub type Recipient = age::x25519::Recipient;

/// Generates a new X25519 identity from the OS CSPRNG.
#[allow(deprecated)]
pub fn generate() -> age::x25519::Identity {
    age::x25519::Identity::generate()
}
