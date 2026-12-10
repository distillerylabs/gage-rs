//! `vault import`: every entry of a v3 vault copied into a v4 vault in one
//! commit, the migration path from classic keys to post-quantum ones
//! (ADR-0087). It is the bulk, provenance-keeping cousin of `cp`
//! (`entry::movecopy`).
//!
//! The order is the safety:
//!
//! 1. Both vaults' versions and ids are checked before any lock.
//! 2. Both locks are taken in vault-id order (ADR-0047). Only the
//!    destination's working tree is reset: the source is read, never
//!    written, and a reset would discard files in it.
//! 3. The destination must have no entries, and its recipient list must be
//!    one this device has reviewed. Both are checked under the lock and
//!    before the first byte is written.
//! 4. Each entry is read from the source and written to the destination,
//!    then everything is committed at once. Any failure before that commit
//!    lands resets the destination to the `HEAD` it had, so nothing is
//!    half-imported.
//! 5. The push is the ordinary post-write push: a failure warns and the
//!    commit stands.

use uuid::Uuid;

use crate::crypto::KeyKind;
use crate::crypto::identity::Identity;
use crate::entry::{self, LockError, WRITE_LOCK_TIMEOUT, new_id};
use crate::error::{ErrorKind, HasKind, Remedy};
use crate::prompter::Prompter;
use crate::storage::vaultconfig;
use crate::sync::gitrepo;
use crate::trust::trustcache::TrustError;
use crate::vault::Vault;

/// The message of the one commit an import makes (format v4, §2.8).
pub const IMPORT_COMMIT_MESSAGE: &str = "gage: vault import";

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportResult {
    /// Each imported entry, as (its id in the source, its fresh id in the
    /// destination), in the source's id order.
    pub imported: Vec<(Uuid, Uuid)>,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ImportError {
    /// The source holds post-quantum keys already: import exists only to
    /// move a classic (v3) vault to post-quantum keys.
    #[error("{name:?} is not a classic-key (format 3) vault; import copies from format 3 only")]
    NotClassicSource { name: String },
    /// The destination doesn't hold post-quantum keys.
    #[error("{name:?} is not a post-quantum (format 4) vault; import copies into format 4 only")]
    NotPostQuantumDest { name: String },
    /// Source and destination are one vault, whatever names they were
    /// registered under.
    #[error("the source and destination are the same vault")]
    SameVault,
    /// The destination already holds entries. Import is all of one vault
    /// into an empty one, never a merge.
    #[error(
        "the destination already holds {entries} {}; import only into an empty vault",
        if *entries == 1 { "entry" } else { "entries" }
    )]
    DestNotEmpty { entries: usize },
    /// One source entry couldn't be read, so nothing was imported.
    #[error("reading source entry {id}: {source}")]
    UnreadableSourceEntry {
        id: Uuid,
        #[source]
        source: entry::Error,
    },
    #[error(transparent)]
    Config(#[from] vaultconfig::Error),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Git(#[from] gitrepo::Error),
    /// The destination's recipient list is one this device never reviewed,
    /// and the change wasn't confirmed.
    #[error(transparent)]
    Trust(#[from] TrustError),
    #[error(transparent)]
    Entry(#[from] entry::Error),
}

impl HasKind for ImportError {
    fn kind(&self) -> ErrorKind {
        match self {
            ImportError::NotClassicSource { .. }
            | ImportError::NotPostQuantumDest { .. }
            | ImportError::SameVault => ErrorKind::Usage,
            ImportError::DestNotEmpty { .. } => ErrorKind::Conflict,
            ImportError::UnreadableSourceEntry { source, .. } => source.kind(),
            ImportError::Config(e) => e.kind(),
            ImportError::Lock(e) => e.kind(),
            ImportError::Git(e) => e.kind(),
            ImportError::Trust(e) => e.kind(),
            ImportError::Entry(e) => e.kind(),
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            ImportError::UnreadableSourceEntry { source, .. } => source.remedy(),
            ImportError::Config(e) => e.remedy(),
            ImportError::Lock(e) => e.remedy(),
            ImportError::Git(e) => e.remedy(),
            ImportError::Trust(e) => e.remedy(),
            ImportError::Entry(e) => e.remedy(),
            _ => None,
        }
    }
}

impl Vault {
    /// The refusals [`Vault::import_from`] makes before taking any lock:
    /// the same vault twice, a source that isn't v3, a destination that
    /// isn't v4. Public so a frontend can run them before asking for any
    /// passphrase; `import_from` runs them again either way.
    ///
    /// Each is a refusal no wait can change, and the same vault twice
    /// would wait out the lock timeout on itself.
    pub fn check_import_from(&self, source: &Vault) -> Result<(), ImportError> {
        if self.id == source.id {
            return Err(ImportError::SameVault);
        }
        if source.key_kind()? != KeyKind::Classic {
            return Err(ImportError::NotClassicSource {
                name: source.name.clone(),
            });
        }
        if self.key_kind()? != KeyKind::PostQuantum {
            return Err(ImportError::NotPostQuantumDest {
                name: self.name.clone(),
            });
        }
        Ok(())
    }

    /// Copies every entry of `source`, a v3 vault, into this vault, an
    /// empty v4 one, in one commit, then pushes it.
    ///
    /// Each entry keeps its title, description, value, fields, `created`,
    /// `updated` and `updated_by`. It gets a fresh id and is stamped with
    /// this vault's MAC key. History doesn't carry over. `source` is left
    /// as it was, and nothing is pushed to its remote.
    ///
    /// `source_identity` reads the source. `identity` is this device's
    /// identity in this vault, which stamps each entry (ADR-0065).
    pub fn import_from(
        &self,
        source: &Vault,
        source_identity: &Identity,
        identity: &Identity,
        prompter: &dyn Prompter,
    ) -> Result<ImportResult, ImportError> {
        self.check_import_from(source)?;
        Vault::with_two_locks(source, self, WRITE_LOCK_TIMEOUT, || {
            self.reset_dirty_work_tree(prompter)?;
            let entries = self.entry_ids()?.len();
            if entries > 0 {
                return Err(ImportError::DestNotEmpty { entries });
            }
            // Under the lock and before the first byte: a no leaves
            // nothing to undo.
            self.confirm_recipient_trust(prompter)?;
            let ids = source.entry_ids()?;
            if ids.is_empty() {
                return Ok(ImportResult::default());
            }
            let written = self.write_imported(source, &ids, source_identity, identity);
            let committed = written.and_then(|r| {
                Ok(gitrepo::commit_all(&self.path, IMPORT_COMMIT_MESSAGE).map(|_| r)?)
            });
            match committed {
                Ok(r) => {
                    self.push_after_write(prompter);
                    Ok(r)
                }
                Err(e) => {
                    // Back to the HEAD it had, untracked entry files
                    // included. If even that fails, the next write's own
                    // reset finds what is left and says so; the error
                    // worth reporting is still the one that stopped this.
                    let _ = gitrepo::reset_hard(&self.path);
                    Err(e)
                }
            }
        })
    }

    /// Reads each of `ids` from `source` and writes it here under a fresh
    /// id, one at a time, so only one entry's plaintext is held at once.
    /// The recipient list and the MAC key are read once, after the trust
    /// check, for every entry.
    fn write_imported(
        &self,
        source: &Vault,
        ids: &[Uuid],
        source_identity: &Identity,
        identity: &Identity,
    ) -> Result<ImportResult, ImportError> {
        let to = self.encrypt_recipients()?;
        let key = self.vault_key(identity)?;
        let mut reader = source.entry_reader(source_identity);
        let mut imported = Vec::with_capacity(ids.len());
        for &id in ids {
            let e = reader
                .read(id)
                .map_err(|source| ImportError::UnreadableSourceEntry { id, source })?;
            let dest_id = new_id();
            self.write_entry_to(dest_id, &e, &to, &key)?;
            imported.push((id, dest_id));
        }
        Ok(ImportResult { imported })
    }
}
