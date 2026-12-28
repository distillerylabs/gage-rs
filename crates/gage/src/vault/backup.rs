//! `vault backup` and `vault restore`: a vault's entries in one file that
//! a passphrase opens, and an empty vault filled from such a file. The file
//! is specified in `doc/format/backup-v1.md`; why it is its own format is
//! ADR-0089.
//!
//! The library never touches the file itself: [`Vault::backup`] returns its
//! bytes and [`open`] takes them. The passphrase is an argument, as the
//! enrollment code is (ADR-0038), so asking for it, and how often, is the
//! frontend's.
//!
//! The plaintext holds every secret in a vault at once. Its buffers are
//! wiped when dropped, and no error here quotes any of it.

use uuid::Uuid;
use zeroize::Zeroizing;

use crate::crypto::crypt;
use crate::crypto::identity::Identity;
use crate::entry::auth::AUTH_KEY;
use crate::entry::{self, Entry, Extra, LockError, Timestamp, WRITE_LOCK_TIMEOUT, new_id, yaml};
use crate::error::{ErrorKind, HasKind, Remedy};
use crate::prompter::Prompter;
use crate::storage::identityfile::is_wrong_passphrase;
use crate::sync::gitrepo;
use crate::trust::trustcache::TrustError;
use crate::vault::Vault;

/// The version of the backup file this build writes, and the newest it
/// reads. It is the file's own, unrelated to a vault's `format_version`.
pub const BACKUP_VERSION: u64 = 1;

const VERSION_KEY: &str = "gage_backup";
const CREATED_KEY: &str = "created";
const VAULT_KEY: &str = "vault";
const ENTRIES_KEY: &str = "entries";

/// How every binary age file begins, whatever its version.
const AGE_MAGIC: &[u8] = b"age-encryption.org/";

/// A finished backup, for the frontend to write to a file.
pub struct Backup {
    /// The whole file, encrypted.
    pub bytes: Vec<u8>,
    /// How many entries it holds.
    pub entries: usize,
}

impl std::fmt::Debug for Backup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backup")
            .field("entries", &self.entries)
            .finish_non_exhaustive()
    }
}

/// A backup that has been decrypted and checked: what [`Vault::restore`]
/// writes from.
pub struct OpenedBackup {
    pub(super) header: Header,
    pub(super) entries: Vec<Entry>,
}

impl OpenedBackup {
    /// When the backup was made.
    pub fn created(&self) -> Timestamp {
        self.header.created
    }

    /// What the vault was called on the device that made the backup. For
    /// showing to a person; nothing is decided by it.
    pub fn vault_name(&self) -> &str {
        &self.header.vault
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }
}

/// The header and no entry, not even a title.
impl std::fmt::Debug for OpenedBackup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenedBackup")
            .field("header", &self.header)
            .finish_non_exhaustive()
    }
}

/// The stream's first document, without the version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) created: Timestamp,
    pub(super) vault: String,
    pub(super) entries: u64,
}

/// What a restore did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RestoreResult {
    /// The fresh id of each restored entry, in the file's order.
    pub restored: Vec<Uuid>,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BackupError {
    #[error("an empty passphrase can't protect a backup")]
    EmptyPassphrase,
    /// Almost certainly the wrong vault, so it isn't a backup of nothing.
    #[error("{name:?} has no entries to back up")]
    EmptyVault { name: String },
    /// One entry couldn't be read or written out, so there is no backup.
    #[error("entry {id} can't be backed up: {source}")]
    UnreadableEntry {
        id: Uuid,
        #[source]
        source: entry::Error,
    },
    /// The finished plaintext didn't read back as what went into it.
    #[error("refusing to make a backup that doesn't read back as the vault's entries: {reason}")]
    Unfaithful { reason: String },
    #[error(transparent)]
    Lock(#[from] LockError),
    /// The vault's entries couldn't be listed.
    #[error(transparent)]
    Entry(#[from] entry::Error),
    #[error("encrypting the backup: {0}")]
    Encrypt(#[source] crypt::Error),
}

impl HasKind for BackupError {
    fn kind(&self) -> ErrorKind {
        match self {
            BackupError::EmptyPassphrase | BackupError::EmptyVault { .. } => ErrorKind::Usage,
            BackupError::Unfaithful { .. } => ErrorKind::Internal,
            BackupError::UnreadableEntry { source, .. } => source.kind(),
            BackupError::Lock(e) => e.kind(),
            BackupError::Entry(e) => e.kind(),
            BackupError::Encrypt(e) => e.kind(),
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            BackupError::EmptyPassphrase
            | BackupError::EmptyVault { .. }
            | BackupError::Unfaithful { .. } => None,
            BackupError::UnreadableEntry { source, .. } => source.remedy(),
            BackupError::Lock(e) => e.remedy(),
            BackupError::Entry(e) => e.remedy(),
            BackupError::Encrypt(e) => e.remedy(),
        }
    }
}

/// Why a backup couldn't be opened, or its entries restored. Only
/// [`RestoreError::WrongPassphrase`] and [`RestoreError::EmptyPassphrase`]
/// are worth asking for a passphrase again.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RestoreError {
    #[error("an empty passphrase is not accepted")]
    EmptyPassphrase,
    /// Also what damage to the one header line that holds the wrapped key
    /// looks like: the two can't be told apart (ADR-0022).
    #[error("wrong passphrase")]
    WrongPassphrase,
    /// The file is something else: not an age file, one no passphrase
    /// opens, or one that opened and holds no backup.
    #[error("not a vault backup: {0}")]
    NotABackup(&'static str),
    /// A backup that isn't whole. The reason never quotes what the file
    /// holds.
    #[error("the backup is damaged: {0}")]
    Damaged(String),
    #[error(
        "the backup is version {version}, newer than this build reads (version {BACKUP_VERSION})"
    )]
    NewerVersion { version: u64 },
    /// The file asks for more key derivation than gage will do on a file's
    /// say-so. Refused before any is done.
    #[error("the backup claims scrypt work factor {claimed}, over the limit of {max}")]
    TooMuchWork { claimed: u8, max: u8 },
    /// A restore fills an empty vault; it never merges into one.
    #[error(
        "the vault already holds {entries} {}; restore only into an empty vault",
        if *entries == 1 { "entry" } else { "entries" }
    )]
    NotEmpty { entries: usize },
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Git(#[from] gitrepo::Error),
    /// The vault's recipient list is one this device never reviewed, and
    /// the change wasn't confirmed.
    #[error(transparent)]
    Trust(#[from] TrustError),
    #[error(transparent)]
    Entry(#[from] entry::Error),
}

impl HasKind for RestoreError {
    fn kind(&self) -> ErrorKind {
        match self {
            RestoreError::EmptyPassphrase | RestoreError::WrongPassphrase => {
                ErrorKind::LockedOrAuth
            }
            RestoreError::NotABackup(_) => ErrorKind::Usage,
            RestoreError::Damaged(_)
            | RestoreError::NewerVersion { .. }
            | RestoreError::TooMuchWork { .. }
            | RestoreError::NotEmpty { .. } => ErrorKind::Conflict,
            RestoreError::Lock(e) => e.kind(),
            RestoreError::Git(e) => e.kind(),
            RestoreError::Trust(e) => e.kind(),
            RestoreError::Entry(e) => e.kind(),
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            RestoreError::EmptyPassphrase
            | RestoreError::WrongPassphrase
            | RestoreError::NotABackup(_)
            | RestoreError::Damaged(_)
            | RestoreError::NewerVersion { .. }
            | RestoreError::TooMuchWork { .. }
            | RestoreError::NotEmpty { .. } => None,
            RestoreError::Lock(e) => e.remedy(),
            RestoreError::Git(e) => e.remedy(),
            RestoreError::Trust(e) => e.remedy(),
            RestoreError::Entry(e) => e.remedy(),
        }
    }
}

impl Vault {
    /// Every current entry of this vault as one file that `passphrase`
    /// opens. History, recipients, keys and the remote are left out.
    ///
    /// The vault is only read. The write lock is held while its entries
    /// are, so a re-encryption can't change them halfway, but the working
    /// tree isn't reset. One entry that can't be read fails the backup.
    ///
    /// `identity` reads the entries; nothing in the file depends on it.
    pub fn backup(&self, identity: &Identity, passphrase: &str) -> Result<Backup, BackupError> {
        if passphrase.is_empty() {
            return Err(BackupError::EmptyPassphrase);
        }
        let entries = self.with_write_lock(WRITE_LOCK_TIMEOUT, || {
            let mut reader = self.entry_reader(identity);
            self.entry_ids()?
                .into_iter()
                .map(|id| match reader.read(id) {
                    Ok(e) => Ok((id, e)),
                    Err(source) => Err(BackupError::UnreadableEntry { id, source }),
                })
                .collect::<Result<Vec<_>, BackupError>>()
        })?;
        if entries.is_empty() {
            return Err(BackupError::EmptyVault {
                name: self.name.clone(),
            });
        }
        let header = Header {
            created: Timestamp::now(),
            vault: self.name.clone(),
            entries: entries.len() as u64,
        };
        let plaintext = render(&header, &entries)?;
        check(&plaintext, &header, &entries)?;
        let bytes = crypt::encrypt(&plaintext, &[crypt::Recipient::passphrase(passphrase)])
            .map_err(BackupError::Encrypt)?;
        Ok(Backup {
            bytes,
            entries: entries.len(),
        })
    }

    /// Refuses a vault that has entries, so a frontend can say so before it
    /// asks for anything. [`Vault::restore`] checks again under the lock.
    ///
    /// An uncommitted entry file doesn't count. It is what a write that was
    /// killed left behind, a restore included, and `restore` discards it
    /// before it looks.
    pub fn check_restore(&self) -> Result<(), RestoreError> {
        let ids = self.entry_ids()?;
        if ids.is_empty() {
            return Ok(());
        }
        let uncommitted = gitrepo::dirty_paths(&self.path)?;
        let entries = ids
            .iter()
            .filter(|id| {
                let path = format!("{}/{id}{}", entry::ENTRIES_DIR_NAME, entry::ENTRY_FILE_EXT);
                !uncommitted.contains(&path)
            })
            .count();
        match entries {
            0 => Ok(()),
            entries => Err(RestoreError::NotEmpty { entries }),
        }
    }

    /// Writes every entry of `backup` into this vault, which must be empty,
    /// in one commit, then pushes it.
    ///
    /// Each entry keeps everything it had, `created`, `updated` and
    /// `updated_by` included. It gets a fresh id and is stamped with this
    /// vault's MAC key, which `identity` opens (ADR-0065). A failure leaves
    /// the vault as it was, except that a failed push only warns.
    pub fn restore(
        &self,
        backup: &OpenedBackup,
        identity: &Identity,
        prompter: &dyn Prompter,
    ) -> Result<RestoreResult, RestoreError> {
        self.with_write_lock(WRITE_LOCK_TIMEOUT, || {
            let restored = self.fill_empty(
                prompter,
                |entries| RestoreError::NotEmpty { entries },
                || self.write_restored(&backup.entries, identity).map(Some),
            )?;
            Ok(restored.unwrap_or_default())
        })
    }

    fn write_restored(
        &self,
        entries: &[Entry],
        identity: &Identity,
    ) -> Result<RestoreResult, RestoreError> {
        let to = self.encrypt_recipients()?;
        let key = self.vault_key(identity)?;
        let mut restored = Vec::with_capacity(entries.len());
        for e in entries {
            let id = new_id();
            self.write_entry_to(id, e, &to, &key)?;
            restored.push(id);
        }
        Ok(RestoreResult { restored })
    }
}

/// Decrypts a backup file and checks that it is whole. It needs no vault,
/// so a frontend can settle the passphrase before unlocking anything.
pub fn open(bytes: &[u8], passphrase: &str) -> Result<OpenedBackup, RestoreError> {
    if passphrase.is_empty() {
        return Err(RestoreError::EmptyPassphrase);
    }
    if !bytes.starts_with(AGE_MAGIC) {
        return Err(RestoreError::NotABackup("it isn't an age file"));
    }
    let plaintext = crypt::decrypt_with(bytes, &crypt::scrypt_identity(passphrase))
        .map(Zeroizing::new)
        .map_err(|failure| {
            if is_wrong_passphrase(&failure) {
                return RestoreError::WrongPassphrase;
            }
            match failure.cause {
                crypt::Cause::Header(age::DecryptError::NoMatchingKeys) => {
                    RestoreError::NotABackup("it isn't encrypted with a passphrase")
                }
                crypt::Cause::Header(age::DecryptError::ExcessiveWork { required, .. }) => {
                    RestoreError::TooMuchWork {
                        claimed: required,
                        max: crypt::SCRYPT_MAX_WORK_FACTOR,
                    }
                }
                cause => RestoreError::Damaged(cause.to_string()),
            }
        })?;
    let (header, entries) = parse(&plaintext)?;
    Ok(OpenedBackup { header, entries })
}

/// The file's plaintext: the header, then each entry as
/// [`Entry::to_yaml`] writes it.
pub(super) fn render(
    header: &Header,
    entries: &[(Uuid, Entry)],
) -> Result<Zeroizing<Vec<u8>>, BackupError> {
    let head = yaml::mapping(&[
        (VERSION_KEY, Extra::Plain(BACKUP_VERSION.to_string())),
        (CREATED_KEY, Extra::Plain(header.created.to_string())),
        (VAULT_KEY, Extra::Text(header.vault.clone())),
        (ENTRIES_KEY, Extra::Plain(header.entries.to_string())),
    ]);
    let mut docs = Vec::with_capacity(entries.len() + 1);
    docs.push(Zeroizing::new(head.as_bytes().to_vec()));
    for (id, e) in entries {
        docs.push(
            e.to_yaml()
                .map_err(|source| BackupError::UnreadableEntry { id: *id, source })?,
        );
    }
    Ok(yaml::join_documents(&docs))
}

/// Reads `plaintext` the way a restore will and compares everything. Each
/// entry already round-trips alone; this is what proves the file does.
pub(super) fn check(
    plaintext: &[u8],
    header: &Header,
    entries: &[(Uuid, Entry)],
) -> Result<(), BackupError> {
    let unfaithful = |reason| Err(BackupError::Unfaithful { reason });
    let (got_header, got) = match parse(plaintext) {
        Ok(parsed) => parsed,
        Err(e) => return unfaithful(e.to_string()),
    };
    if got_header != *header || got.len() != entries.len() {
        return unfaithful("its header changed".into());
    }
    match got
        .iter()
        .zip(entries)
        .find(|(got, (_, want))| *got != want)
    {
        Some((_, (id, _))) => unfaithful(format!("entry {id} changed")),
        None => Ok(()),
    }
}

/// The header and entries in a decrypted file. Its errors say where the
/// trouble is and never what is there, so a parser's own message, which can
/// quote the text, isn't passed on.
fn parse(plaintext: &[u8]) -> Result<(Header, Vec<Entry>), RestoreError> {
    // Alone first: whatever a newer version puts after its header, or in
    // it, it is reported as newer.
    let header = parse_header(plaintext)?;
    let docs = yaml::documents(plaintext)
        .map_err(|_| RestoreError::Damaged("its contents aren't valid YAML".into()))?;
    let mut entries = Vec::with_capacity(docs.len());
    for (i, doc) in docs.into_iter().enumerate().skip(1) {
        match doc.into_entry() {
            Ok(e) if !e.extra.contains_key(AUTH_KEY) => entries.push(e),
            _ => {
                return Err(RestoreError::Damaged(format!(
                    "number {i} of its entries isn't a valid entry"
                )));
            }
        }
    }
    if entries.len() as u64 != header.entries {
        return Err(RestoreError::Damaged(format!(
            "it holds {} entries and says it holds {}",
            entries.len(),
            header.entries
        )));
    }
    if entries.is_empty() {
        return Err(RestoreError::Damaged("it holds no entries".into()));
    }
    Ok((header, entries))
}

fn parse_header(plaintext: &[u8]) -> Result<Header, RestoreError> {
    let not_a_backup = || RestoreError::NotABackup("it holds something else");
    let bad = |what: &str| RestoreError::Damaged(format!("its header has no valid {what:?}"));

    let first = yaml::first_document(plaintext)
        .ok()
        .flatten()
        .and_then(|doc| doc.into_extra().ok());
    let Some(Extra::Map(pairs)) = first else {
        return Err(not_a_backup());
    };
    let value = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let number = |key: &str| match value(key) {
        Some(Extra::Plain(t)) if t.bytes().all(|b| b.is_ascii_digit()) => t.parse::<u64>().ok(),
        _ => None,
    };
    let text = |key: &str| match value(key) {
        Some(Extra::Plain(t) | Extra::Text(t)) => Some(t),
        _ => None,
    };

    if value(VERSION_KEY).is_none() {
        return Err(not_a_backup());
    }
    match number(VERSION_KEY) {
        Some(BACKUP_VERSION) => {}
        Some(version) if version > BACKUP_VERSION => {
            return Err(RestoreError::NewerVersion { version });
        }
        _ => return Err(bad(VERSION_KEY)),
    }
    Ok(Header {
        created: text(CREATED_KEY)
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| bad(CREATED_KEY))?,
        vault: text(VAULT_KEY).ok_or_else(|| bad(VAULT_KEY))?.clone(),
        entries: number(ENTRIES_KEY).ok_or_else(|| bad(ENTRIES_KEY))?,
    })
}
