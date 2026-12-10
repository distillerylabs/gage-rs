//! Keys and ciphertext: age keys, encryption, the in-memory identity, page
//! locking and value generation.

#[cfg(any(test, feature = "test-support"))]
pub mod agekey;
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) mod agekey;
pub mod crypt;
pub mod generate;
pub mod identity;
mod keykind;
#[cfg(any(test, feature = "test-support"))]
pub mod locker;
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) mod locker;
pub(crate) mod memlock;
#[cfg(any(test, feature = "test-support"))]
pub mod pq;
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) mod pq;
pub mod vaultkey;
#[cfg(any(test, feature = "test-support"))]
pub mod x25519;
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) mod x25519;

#[cfg(test)]
pub(crate) use keykind::CLASSIC_SECRET_KEY_PREFIX;
pub use keykind::KeyKind;
pub(crate) use keykind::PQ_RECIPIENT_HRP;
