//! Filling an empty vault in one commit: what `vault import` and
//! `vault restore` share. Its order is what makes a bulk write safe, so it
//! is written once.

use crate::entry;
use crate::prompter::Prompter;
use crate::sync::gitrepo;
use crate::trust::trustcache::TrustError;
use crate::vault::{IMPORT_COMMIT_MESSAGE, Vault};

impl Vault {
    /// Runs `write`, which adds entry files to this vault, and commits and
    /// pushes what it wrote. The caller holds the write lock.
    ///
    /// 1. The working tree is reset, as every write resets it.
    /// 2. The vault must have no entries, or `not_empty` names the refusal.
    /// 3. The recipient list must be one this device has reviewed. A no
    ///    leaves nothing to undo.
    /// 4. `write` runs, then everything is committed at once. Any failure
    ///    before that commit lands resets the vault to the `HEAD` it had.
    /// 5. The push is the ordinary post-write push: a failure warns and the
    ///    commit stands.
    ///
    /// `write` returns `None` when it had nothing to write, and then
    /// nothing is committed.
    pub(super) fn fill_empty<T, E>(
        &self,
        prompter: &dyn Prompter,
        not_empty: impl FnOnce(usize) -> E,
        write: impl FnOnce() -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E>
    where
        E: From<gitrepo::Error> + From<TrustError> + From<entry::Error>,
    {
        self.reset_dirty_work_tree(prompter)?;
        let entries = self.entry_ids()?.len();
        if entries > 0 {
            return Err(not_empty(entries));
        }
        self.confirm_recipient_trust(prompter)?;
        let committed = write().and_then(|written| {
            if written.is_some() {
                gitrepo::commit_all(&self.path, IMPORT_COMMIT_MESSAGE)?;
            }
            Ok(written)
        });
        match committed {
            Ok(Some(written)) => {
                self.push_after_write(prompter);
                Ok(Some(written))
            }
            Ok(None) => Ok(None),
            Err(e) => {
                // Back to the HEAD it had, untracked entry files included.
                // If even that fails, the next write's own reset finds what
                // is left and says so; the error worth reporting is still
                // the one that stopped this.
                let _ = gitrepo::reset_hard(&self.path);
                Err(e)
            }
        }
    }
}
