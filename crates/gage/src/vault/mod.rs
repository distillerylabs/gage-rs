//! One vault's on-disk state: config, recipients, entries. It stays a
//! stateless, identity-agnostic operator over ciphertext in both
//! invocation modes; `Session`, not `Vault`, owns any "how long does this
//! stay unlocked" bookkeeping. See "Library architecture" in the design doc.
//!
//! It creates vaults, resolves registered ones, and implements
//! [`Vault::unlock`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::crypto::crypt;
use crate::crypto::identity::{Identity, PageLock, Unlocked};
use crate::crypto::locker::{Locker, MemLocker};
use crate::crypto::vaultkey::{self, VaultKey};
use crate::crypto::{KeyKind, agekey};
use crate::devicename;
use crate::error::{ErrorKind, HasKind, Remedy};
use crate::prompter::{Prompter, Warning};
use crate::recovery::{ReservedLabel, check_device_label_free};
use crate::storage::atomicfile;
use crate::storage::config::{self, VaultEntry};
use crate::storage::identityfile;
use crate::storage::paths;
use crate::storage::vaultconfig::{self, UnlockMethod, VaultId, VaultType};
use crate::storage::xdgpaths::Dirs;
use crate::sync::gitrepo;
use crate::sync::remoteauth;
use crate::sync::remotesync::{PullObserver, SyncerSeam};
use crate::trust::recipient::exists;

pub use crate::storage::identityfile::UnlockError;

pub mod backup;
mod bulk;
mod identities;
mod import;
pub use backup::{Backup, BackupError, OpenedBackup, RestoreError, RestoreResult};
pub use identities::{IdentityAddError, ListIdentitiesError, LocalIdentity};
pub use import::{IMPORT_COMMIT_MESSAGE, ImportError, ImportResult};
mod lifecycle;
pub use lifecycle::{
    CloneError, CloneSpec, Cloned, InitError, InitRollbackError, InitSpec, Initialized,
};
mod removal;
pub use removal::{CloneRemoval, KeptClone, LocalOnly, RemoveError, RemoveOptions, Removed};

#[cfg(test)]
pub(crate) mod backup_tests;
#[cfg(test)]
pub(crate) mod import_tests;
#[cfg(test)]
pub(crate) mod keykind_tests;
#[cfg(test)]
pub(crate) mod lifecycle_tests;
#[cfg(test)]
pub(crate) mod reencrypt_tests;
#[cfg(test)]
pub(crate) mod removal_tests;
#[cfg(test)]
pub(crate) mod sync_index_tests;
#[cfg(test)]
pub(crate) mod twodevice_tests;
#[cfg(test)]
pub(crate) mod unlock_tests;

/// Where a registered vault's working tree is taken to be (ADR-0084).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Layout {
    /// The path the registration records. The CLI's: the person chose
    /// where the vault lives, and nothing moves it.
    #[default]
    Recorded,
    /// `$GAGE_DATA/vaults/<name>`, whatever the registration records. For a
    /// frontend that places every vault there itself and whose roots can
    /// move, such as an iOS app, whose container path changes across
    /// updates and restores.
    Managed,
}

impl Layout {
    /// `entry`, with its path where this layout places the vault
    /// registered as `name`. A name that isn't one plain path component
    /// was never placed by a `Managed` frontend, and keeps its recorded
    /// path rather than becoming one.
    pub fn resolve(self, dirs: &Dirs, name: &str, entry: &VaultEntry) -> VaultEntry {
        match self {
            Layout::Managed if check_name(name).is_ok() => VaultEntry {
                path: paths::vaults_dir(dirs).join(name),
                ..entry.clone()
            },
            _ => entry.clone(),
        }
    }
}

/// The message of the one commit [`Vault::create`] makes.
pub const INIT_COMMIT_MESSAGE: &str = "gage: initialize vault";

/// `.gitignore`: the standard OS cruft, nothing gage-specific, since
/// nothing gage writes into a vault's working tree is meant to stay
/// uncommitted ("On-disk layout").
const GITIGNORE: &str = ".DS_Store\nThumbs.db\n";

/// `.gitattributes`: any divergence in either recipient-defining file, or
/// in the MAC key sealed to them, is a real conflict, rather than git
/// silently line-merging a recipient list neither device wrote ("On-disk
/// layout", ADR-0021, ADR-0065).
const GITATTRIBUTES: &str =
    ".age-recipients -merge\n.gage/config.toml -merge\n.gage/vault-key.age -merge\n";

#[derive(Debug, Clone)]
pub struct Vault {
    /// The name this device registered the vault under: a label for
    /// humans, never a path component.
    pub name: String,
    pub path: PathBuf,
    /// The vault's committed `[vault].id`, which keys every piece of
    /// per-vault local state (see `paths`).
    pub id: VaultId,
    /// This device's config, data and state roots: where its registration
    /// of the vault (device name, unlock method) and its identity file for
    /// it live. Local state, so it travels with the `Vault` value rather
    /// than being read from the process.
    dirs: Dirs,
    locker: LockerSeam,
    /// The network half of sync; the real git-backed one unless a test
    /// injected another (see `remotesync`).
    pub(crate) syncer: SyncerSeam,
    /// Who to tell that a pull or merge moved the working tree: a
    /// session's index. See `remotesync`.
    pub(crate) pulled: PullObserver,
    /// This crate's test hooks and counters. Absent from any other build
    /// (ADR-0056).
    #[cfg(test)]
    seams: TestSeams,
}

/// The test-only hooks and counters a `Vault` carries, in one place so a
/// shipped build has none of them. Production code reaches them through
/// the `Vault` methods below, whose non-test bodies are empty.
///
/// The hooks are crash seams: a test panics from one to interrupt a write
/// with no cleanup beyond `Drop`s, which is what a killed process leaves,
/// or probes the vault lock from it. Nothing on those paths may catch an
/// unwind: that would turn the simulated crash into ordinary cleanup, and
/// the crash tests would quietly start proving something else.
#[cfg(test)]
#[derive(Clone, Default)]
struct TestSeams {
    /// Entries decrypted: what the index tests count to prove "one pass,
    /// not two". It observes the one real decrypt path.
    decrypts: Arc<std::sync::atomic::AtomicUsize>,
    /// Enrollment open attempts, one per scrypt run against a sealed
    /// request: what proves "rejected before any decryption".
    enrollment_decrypts: Arc<std::sync::atomic::AtomicUsize>,
    /// After each entry a re-encryption writes, with how many so far.
    after_reencrypted_entry: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    /// After each path a recipient write deletes, with how many so far:
    /// the seam for dying between the deletions and the commit.
    after_deleted_path: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    /// After a move's destination commit and push, before the source
    /// loses the entry.
    after_dest_committed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Right after enroll's catch-up pull, with the write lock still
    /// held: the pull and the commit must be one locked sequence, and a
    /// probe during the fetch alone can't tell that from a pull that took
    /// and released a lock of its own.
    after_enroll_pull: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[cfg(test)]
impl std::fmt::Debug for TestSeams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestSeams")
    }
}

/// The page-locking seam: `None` is the real [`MemLocker`], so nothing
/// outside a test ever sets it.
#[derive(Clone, Default)]
struct LockerSeam(Option<Arc<dyn Locker>>);

impl LockerSeam {
    fn get(&self) -> Arc<dyn Locker> {
        self.0.clone().unwrap_or_else(|| Arc::new(MemLocker))
    }

    /// Whether this is the real locker, not an injected one.
    #[cfg(test)]
    fn is_default(&self) -> bool {
        self.0.is_none()
    }
}

impl std::fmt::Debug for LockerSeam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "injected"
        } else {
            "memlock"
        })
    }
}

/// A public key that is registered under a label chosen by the caller
/// rather than a positional `recipient-<n>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelledRecipient {
    pub device: String,
    pub pubkey: String,
}

/// Everything [`Vault::create`] needs: no identity and no crypto, only a
/// name, an id, a place, and the recipients' public keys as strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSpec {
    /// Recorded as `[vault].name`; it need not match `path`'s last
    /// component.
    pub name: String,
    /// The vault's id, recorded as `[vault].id` and never changed.
    ///
    /// Handed in rather than minted here on purpose: `gage init` has to
    /// know the id before this call (unlock files this device's identity
    /// under it first), and a `create` that minted its own would leave the
    /// vault carrying one id and the identity filed under another, with
    /// nothing visibly wrong (ADR-0006).
    pub id: VaultId,
    /// The target directory: absent, or an empty directory. `create` never
    /// writes into anything else.
    pub path: PathBuf,
    pub vault_type: VaultType,
    /// One of [`UnlockMethod::SUPPORTED`]: a default for devices joining,
    /// not a constraint on any of them ("Decryption methods are
    /// per-device").
    pub method: UnlockMethod,
    /// Labels the first recipient as this device's own.
    pub device: String,
    /// Public keys in file order; at least one. The first is labelled
    /// `device`; each later one `recipient-<n>` by its position, since a
    /// bare key from the command line carries no real device name. Repeats
    /// are written as given.
    ///
    /// The first key's kind is the vault's, and decides its
    /// `format_version`: classic is 3, post-quantum is 4 (ADR-0087). Every
    /// other key, the extras' included, must be of that kind.
    pub recipients: Vec<String>,
    /// Recipients that arrive with a label of their own (the recovery key
    /// is the one caller today): written right after the device's key and
    /// before the generic `recipients`, in both recipient files, in the one
    /// initial commit. Collisions that involve one are refused; collisions
    /// among `recipients` alone stay legal (see [`Vault::create`]).
    pub extra_recipients: Vec<LabelledRecipient>,
    /// An optional `origin` URL; `None` starts the vault local-only.
    pub remote: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CreateError {
    #[error("vault name is required")]
    EmptyName,
    #[error("unknown method {0:?}; accepted: {accepted}", accepted = UnlockMethod::names(", "))]
    UnknownMethod(String),
    #[error("device name {0:?} is invalid")]
    InvalidDeviceName(String),
    #[error("a vault needs at least one recipient; the first must be this device's own public key")]
    NoRecipients,
    #[error(transparent)]
    InvalidRecipient(#[from] agekey::Error),
    /// Well-formed, but not a key this build can encrypt to (a plugin
    /// recipient): the vault's MAC key is sealed to every recipient at
    /// creation, so each must be one (ADR-0065).
    #[error(transparent)]
    UnencryptableRecipient(crypt::Error),
    /// Boxed, like `InitError`'s members, only to keep the error small.
    #[error(transparent)]
    VaultKey(Box<vaultkey::Error>),
    /// A labelled extra collides with another recipient: the key, or the
    /// label, is already taken. Mirrors `RecipientError::RecipientExists`.
    #[error("this vault already lists that recipient: {}", exists(.device, .pubkey))]
    RecipientExists {
        device: String,
        /// The key, when the key is what collided; `None` for a label.
        pubkey: Option<String>,
    },
    #[error(transparent)]
    ReservedDeviceLabel(#[from] ReservedLabel),
    #[error("target path is required")]
    EmptyPath,
    #[error("{} already exists and is not a directory", .0.display())]
    TargetNotADirectory(PathBuf),
    #[error("{} already exists and is not empty", .0.display())]
    TargetNotEmpty(PathBuf),
    #[error("inspecting {}: {source}", path.display())]
    Inspect {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("creating {}: {source}", path.display())]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Config(#[from] vaultconfig::Error),
    #[error(transparent)]
    Recipients(#[from] crate::trust::recipient::RecipientsFileError),
    #[error("writing {}: {source}", path.display())]
    WriteFile {
        path: PathBuf,
        source: atomicfile::Error,
    },
    #[error(transparent)]
    Git(#[from] gitrepo::Error),
    /// The requested remote can't be used (ADR-0074).
    #[error(transparent)]
    Remote(#[from] remoteauth::Error),
}

impl From<vaultkey::Error> for CreateError {
    fn from(e: vaultkey::Error) -> CreateError {
        CreateError::VaultKey(Box::new(e))
    }
}

impl HasKind for CreateError {
    fn kind(&self) -> ErrorKind {
        use CreateError::*;
        match self {
            EmptyName
            | UnknownMethod(_)
            | InvalidDeviceName(_)
            | NoRecipients
            | InvalidRecipient(_)
            | UnencryptableRecipient(_)
            | EmptyPath
            | ReservedDeviceLabel(_) => ErrorKind::Usage,
            TargetNotADirectory(_) | TargetNotEmpty(_) | RecipientExists { .. } => {
                ErrorKind::Conflict
            }
            Inspect { .. }
            | CreateDir { .. }
            | Config(_)
            | Recipients(_)
            | WriteFile { .. }
            | Git(_) => ErrorKind::Internal,
            VaultKey(e) => e.kind(),
            Remote(e) => e.kind(),
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            CreateError::InvalidRecipient(e) => e.remedy(),
            _ => None,
        }
    }
}

/// Why a registration couldn't be resolved to the vault it names.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ResolveError {
    /// The registration and the vault at its path carry different ids.
    #[error(
        "the registration for {name:?} points at a different vault than the one at {} (registered id {}, vault id {vault_id})",
        path.display(),
        registered_id.as_ref().map_or("none recorded", VaultId::as_str)
    )]
    Mismatch {
        name: String,
        path: PathBuf,
        registered_id: Option<VaultId>,
        vault_id: VaultId,
    },
    /// The registration records no id and the vault's own config can't be
    /// read, so nothing names the vault's local state. Refused here rather
    /// than carried as an empty id to whichever path builder it reaches.
    #[error(
        "the registration for {name:?} records no vault id, and the vault at {} can't be read for one",
        path.display()
    )]
    NoVaultId { name: String, path: PathBuf },
    /// The vault's config is readable but unusable: a version this build
    /// doesn't speak, or an id it won't build a path from.
    #[error(transparent)]
    Config(vaultconfig::Error),
}

impl HasKind for ResolveError {
    fn kind(&self) -> ErrorKind {
        match self {
            ResolveError::Mismatch { .. } => ErrorKind::Conflict,
            // Exit code 5, as when an empty id used to fail at the path
            // builder: the vault can't be used on this device as registered.
            ResolveError::NoVaultId { .. } => ErrorKind::LockedOrAuth,
            ResolveError::Config(e) => e.kind(),
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            ResolveError::Mismatch { name, .. } | ResolveError::NoVaultId { name, .. } => {
                Some(Remedy::ReRegister { name: name.clone() })
            }
            ResolveError::Config(e) => e.remedy(),
        }
    }
}

/// What `vault info` reports, read from the vault itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// The committed id, not the registration's copy.
    pub id: VaultId,
    pub vault_type: VaultType,
    pub method: UnlockMethod,
    pub recipients: usize,
    /// The committed `format_version`: 3 for a vault of classic keys, 4
    /// for post-quantum ones (ADR-0087).
    pub format_version: i64,
    /// Present for a git vault only: remote and clean/dirty state mean
    /// nothing to another vault type ("Git-specific commands").
    pub git: Option<GitInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitInfo {
    pub remote: Option<String>,
    pub clean: bool,
}

/// A git vault's remote, as a frontend may show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInfo {
    /// The URL without credentials (ADR-0074).
    pub url: String,
    /// The host a token for this remote is stored under, `None` if it is
    /// never offered one: a local path, an SSH remote, cleartext `http://`
    /// (ADR-0075), or a URL that doesn't parse.
    pub token_host: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum InfoError {
    #[error(transparent)]
    Config(#[from] vaultconfig::Error),
    #[error(transparent)]
    Git(#[from] gitrepo::Error),
}

impl HasKind for InfoError {
    fn kind(&self) -> ErrorKind {
        match self {
            InfoError::Config(e) => e.kind(),
            InfoError::Git(e) => e.kind(),
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            InfoError::Config(e) => e.remedy(),
            InfoError::Git(e) => e.remedy(),
        }
    }
}

impl Vault {
    /// Lays out a brand-new vault: the directory, `.gage/config.toml`,
    /// `.age-recipients`, `.gage/vault-key.age` (a fresh MAC key sealed to
    /// every recipient), `.gitignore`, `.gitattributes`, an empty
    /// `entries/`, a git repository and one commit of all of it, plus
    /// `origin` if a remote is given. No encryption and no identity: the
    /// vault it returns is created, not unlocked.
    ///
    /// Every field is validated here, before anything is touched, rather
    /// than trusted to a frontend: a GUI may call this directly.
    pub fn create(dirs: &Dirs, spec: &CreateSpec) -> Result<Vault, CreateError> {
        validate(spec)?;
        let seal_to = seal_recipients(spec)?;
        require_empty_or_absent(&spec.path)?;
        let key = write_skeleton(spec, &seal_to)?;
        gitrepo::init_and_commit(&spec.path, INIT_COMMIT_MESSAGE)?;
        if let Some(remote) = &spec.remote {
            gitrepo::set_remote(&spec.path, remote)?;
        }
        let vault = Vault::new(spec.name.clone(), spec.path.clone(), spec.id.clone(), dirs);
        // This device minted the key, so nothing is taken on faith. Failing
        // here only leaves the first read to adopt it (ADR-0067).
        let _ = vault.record_key(&key);
        Ok(vault)
    }

    /// A vault value with the real seams: the one place a `Vault` is
    /// built, so no constructor can forget one.
    fn new(name: String, path: PathBuf, id: VaultId, dirs: &Dirs) -> Vault {
        Vault {
            name,
            path,
            id,
            dirs: dirs.clone(),
            locker: LockerSeam::default(),
            syncer: SyncerSeam::default(),
            pulled: PullObserver::default(),
            #[cfg(test)]
            seams: TestSeams::default(),
        }
    }

    /// The vault a registration names, checked against the vault at its
    /// path. The one resolver every command that reads a vault goes
    /// through, so none can skip the check.
    ///
    /// The id comes from the registration, because that copy exists for
    /// when the vault's files are gone (`vault remove`). Wherever the
    /// vault's own config is readable the two are compared, and a
    /// mismatch is refused rather than either side silently winning: a
    /// vault re-created at the same path, a registration repointed by
    /// hand or a restored backup would otherwise look this device's
    /// identity up under one vault's id and read another's recipients.
    ///
    /// A vault whose config can't be read at all is not a mismatch (it is
    /// the case the registration's copy covers), but a config that reads
    /// and is unusable (wrong `format_version`, invalid id) is reported as
    /// itself: "re-create this vault" is better advice than a failure
    /// several steps later. With neither a readable config nor an id in
    /// the registration there is no id at all, and that is refused too.
    pub fn from_registration(
        dirs: &Dirs,
        name: &str,
        entry: &VaultEntry,
    ) -> Result<Vault, ResolveError> {
        match vaultconfig::load(&config_path(&entry.path)) {
            Ok(file) if entry.id.as_ref() != Some(&file.vault.id) => {
                return Err(ResolveError::Mismatch {
                    name: name.to_string(),
                    path: entry.path.clone(),
                    registered_id: entry.id.clone(),
                    vault_id: file.vault.id,
                });
            }
            Err(
                e @ (vaultconfig::Error::UnsupportedFormatVersion { .. }
                | vaultconfig::Error::InvalidVaultId { .. }),
            ) => return Err(ResolveError::Config(e)),
            // Matching, or unreadable (or failing a check the caller's own
            // read of the file reports): the registration's id stands.
            _ => {}
        }
        let id = entry.id.clone().ok_or_else(|| ResolveError::NoVaultId {
            name: name.to_string(),
            path: entry.path.clone(),
        })?;
        Ok(Vault::new(name.to_string(), entry.path.clone(), id, dirs))
    }

    /// Reads the vault's committed config (validated) and, for a git
    /// vault, its remote and working-tree state.
    pub fn info(&self) -> Result<Info, InfoError> {
        let file = vaultconfig::load(&self.config_path())?;
        let git = match file.vault.vault_type {
            VaultType::Git => Some(GitInfo {
                remote: self.remote()?.map(|remote| remote.url),
                clean: gitrepo::is_clean(&self.path)?,
            }),
        };
        Ok(Info {
            id: file.vault.id,
            vault_type: file.vault.vault_type,
            method: file.method.default,
            recipients: file.recipients.len(),
            format_version: file.vault.format_version,
            git,
        })
    }

    /// The kind of key this vault holds, from its committed
    /// `format_version` (ADR-0087), read on every call: nothing caches it,
    /// so a write that reloads the config under the lock sees the same
    /// answer the file gives.
    pub fn key_kind(&self) -> Result<KeyKind, vaultconfig::Error> {
        Ok(vaultconfig::load(&self.config_path())?.key_kind())
    }

    /// The vault's remote, read from its repository on every call so it
    /// follows a `git set-remote` made elsewhere; `None` if it has none.
    /// Nothing about a stored token is read.
    pub fn remote(&self) -> Result<Option<RemoteInfo>, gitrepo::Error> {
        Ok(gitrepo::remote_url(&self.path)?.map(|url| RemoteInfo {
            token_host: remoteauth::token_host(&url)
                .ok()
                .filter(|host| !host.is_empty()),
            url: remoteauth::redacted(&url),
        }))
    }

    /// Proves this device can decrypt the vault, asking `prompter` for
    /// whatever its method needs, and returns the unlocked identity. The
    /// only producer of an [`Identity`]; dropping it wipes the key.
    ///
    /// Retries re-enter through the prompter: each attempt is a fresh
    /// request with the next `attempt` number, and the loop ends when the
    /// prompter stops answering, so how many tries a human gets is the
    /// frontend's decision. Only a wrong passphrase retries; re-asking can't
    /// fix a corrupt or missing file.
    ///
    /// The key is page-locked once. If the platform refuses, the prompter
    /// is warned once and the unlock proceeds: a container that won't allow
    /// `mlock` must not make gage unusable ("Session model").
    pub fn unlock(&self, prompter: &dyn Prompter) -> Result<Identity, UnlockError> {
        // The automatic catch-up, before anything is read. This is the one
        // point both invocation modes pass through (a one-shot command's
        // implicit unlock and a session's), so "every unlock fetches" holds
        // for all of them. It never fails the unlock.
        self.sync_on_unlock(prompter);

        let (device, method) = self.local_identity_record()?;
        // After the registration (a vault this device has no identity for
        // says that first) and before the passphrase: there is nothing to
        // unlock into (ADR-0085).
        if self.tree_missing() {
            return Err(UnlockError::VaultMissing {
                vault: self.name.clone(),
                path: self.path.clone(),
            });
        }
        // Before the passphrase: a vault whose format changed under this
        // device is never unlocked into (ADR-0087).
        self.check_format_version()
            .map_err(UnlockError::FormatVersionChanged)?;
        if let UnlockMethod::Other(method) = method {
            return Err(UnlockError::UnsupportedMethod {
                vault: self.name.clone(),
                method,
            });
        }
        let path = paths::identity_file_path(&self.dirs, &self.id, &device)?;
        let wrapped = identityfile::load_private(&path)?
            .ok_or_else(|| UnlockError::NoIdentityFile(path.clone()))?;
        let key = identityfile::open(&self.name, &device, &wrapped, prompter)?;
        // A key of the other kind can't read this vault however it is
        // retried: say so, rather than let the first read fail as "not a
        // recipient" (ADR-0087). A config that doesn't load is left to the
        // step that needs it, which reports it as itself.
        if let Ok(file) = vaultconfig::load(&self.config_path())
            && file.key_kind() != key.kind()
        {
            return Err(UnlockError::KeyKindMismatch {
                device,
                expected: file.key_kind(),
                found: key.kind(),
            });
        }

        // One lock attempt per unlock, so "warn once" is structural rather
        // than a counter that could drift.
        let Unlocked {
            identity,
            page_lock,
        } = Identity::from_key(&device, key, self.locker.get());
        if let PageLock::Failed(e) = page_lock {
            warn_page_lock_failed(prompter, &device, &e);
        }
        // The opportunistic trust check, and the first-use bootstrap with it.
        // Here because this is the hook both modes share (a one-shot
        // command's implicit unlock, a session's `use`); after
        // sync_on_unlock, so it sees the list that was just pulled; and on
        // the success path only, since a wrong passphrase is not a review
        // and must never bootstrap an approval. It never asks and never
        // regenerates: the blocking check before the next encrypt does.
        self.warn_recipient_trust(prompter);
        Ok(identity)
    }

    /// This device's name and unlock method for this vault, from its own
    /// registration in global config.
    ///
    /// The method comes from here, never from the vault's committed
    /// `[method].default`: that is a default for devices joining, not a
    /// constraint on any of them (ADR-0011), and keeping it local is
    /// what makes a second method additive. It also keeps the committed
    /// config from advertising which recipient is the softest target.
    fn local_identity_record(&self) -> Result<(String, UnlockMethod), UnlockError> {
        let global = match config::load(&paths::global_config_file(&self.dirs)) {
            Ok(global) => global,
            Err(config::Error::NotFound { .. }) => {
                return Err(UnlockError::NoLocalIdentity(
                    "no vault is registered on this machine".into(),
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let entry = global.vaults.get(&self.name).ok_or_else(|| {
            UnlockError::NoLocalIdentity(format!(
                "{:?} is not registered on this machine",
                self.name
            ))
        })?;
        if entry.device.is_empty() || entry.method.as_str().is_empty() {
            return Err(UnlockError::NoLocalIdentity(format!(
                "the registration of {:?} records no device/method for this machine",
                self.name
            )));
        }
        Ok((entry.device.clone(), entry.method.clone()))
    }

    /// A vault value for unlock tests that need no vault on disk.
    #[cfg(test)]
    pub(crate) fn for_tests(dirs: &Dirs, name: &str, id: &VaultId) -> Vault {
        Vault::new(
            name.to_string(),
            dirs.data.join("vaults").join(name),
            id.clone(),
            dirs,
        )
    }

    /// The same vault, page-locking through `locker` instead of the real
    /// one. Tests only (this crate's, and gage-cli's through the
    /// `test-support` feature): the real one runs everywhere else.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_locker(mut self, locker: Arc<dyn Locker>) -> Vault {
        self.locker = LockerSeam(Some(locker));
        self
    }

    /// The same vault, calling `hook` after each entry a re-encryption
    /// writes.
    #[cfg(test)]
    pub(crate) fn with_reencrypt_hook(
        mut self,
        hook: impl Fn(usize) + Send + Sync + 'static,
    ) -> Vault {
        self.seams.after_reencrypted_entry = Some(Arc::new(hook));
        self
    }

    /// The same vault, calling `hook` after each path a recipient write
    /// deletes.
    #[cfg(test)]
    pub(crate) fn with_delete_hook(
        mut self,
        hook: impl Fn(usize) + Send + Sync + 'static,
    ) -> Vault {
        self.seams.after_deleted_path = Some(Arc::new(hook));
        self
    }

    /// The same vault, calling `hook` after a move's destination commit.
    #[cfg(test)]
    pub(crate) fn with_move_hook(mut self, hook: impl Fn() + Send + Sync + 'static) -> Vault {
        self.seams.after_dest_committed = Some(Arc::new(hook));
        self
    }

    /// The same vault, calling `hook` right after enroll's pull.
    #[cfg(test)]
    pub(crate) fn with_enroll_hook(mut self, hook: impl Fn() + Send + Sync + 'static) -> Vault {
        self.seams.after_enroll_pull = Some(Arc::new(hook));
        self
    }

    /// The locker this vault's unlocks use, which its session index's
    /// arena locks through too.
    pub(crate) fn locker(&self) -> Arc<dyn Locker> {
        self.locker.get()
    }

    /// Entries this vault and its clones have decrypted so far.
    #[cfg(test)]
    pub(crate) fn decrypt_count(&self) -> usize {
        self.seams
            .decrypts
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Enrollment open attempts this vault and its clones have made.
    #[cfg(test)]
    pub(crate) fn enrollment_decrypt_count(&self) -> usize {
        self.seams
            .enrollment_decrypts
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    // --- the test seams, as production calls them -------------------------
    //
    // Each is a no-op outside this crate's tests (ADR-0056).

    /// One entry decrypted.
    pub(crate) fn count_decrypt(&self) {
        #[cfg(test)]
        self.seams
            .decrypts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// One enrollment open attempt.
    pub(crate) fn count_enrollment_decrypt(&self) {
        #[cfg(test)]
        self.seams
            .enrollment_decrypts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// A re-encryption has written `done` entries.
    pub(crate) fn after_reencrypted_entry(&self, done: usize) {
        #[cfg(test)]
        if let Some(hook) = &self.seams.after_reencrypted_entry {
            hook(done);
        }
        let _ = done;
    }

    /// A recipient write has deleted `done` paths.
    pub(crate) fn after_deleted_path(&self, done: usize) {
        #[cfg(test)]
        if let Some(hook) = &self.seams.after_deleted_path {
            hook(done);
        }
        let _ = done;
    }

    /// A move's destination is committed and pushed; the source still
    /// holds the entry.
    pub(crate) fn after_dest_committed(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.seams.after_dest_committed {
            hook();
        }
    }

    /// Enroll's catch-up pull is done, and the write lock still held.
    pub(crate) fn after_enroll_pull(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.seams.after_enroll_pull {
            hook();
        }
    }

    /// This vault's write lock file, keyed by its id (so two registrations
    /// of one repository contend on one lock).
    pub(crate) fn lock_file_path(&self) -> PathBuf {
        paths::lock_file_path(&self.dirs, &self.id)
    }

    /// This device's roots, as this vault value carries them.
    pub(crate) fn dirs(&self) -> &Dirs {
        &self.dirs
    }

    /// Where this vault's committed config lives.
    pub(crate) fn config_path(&self) -> PathBuf {
        config_path(&self.path)
    }

    /// Whether the vault's working tree is gone: no `.gage/config.toml`,
    /// which every vault has from its first commit. A config that is there
    /// but unreadable is not missing; whatever reads it reports that.
    /// Resolving a registration doesn't check this (removing a deleted
    /// clone has to work); unlocking and listing do (ADR-0085).
    pub(crate) fn tree_missing(&self) -> bool {
        matches!(
            std::fs::symlink_metadata(self.config_path()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        )
    }
}

/// Why a vault name couldn't be inferred, or can't be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("a remote URL is required")]
    UrlRequired,
    #[error("cannot infer a vault name from {0:?}")]
    CannotInfer(String),
    #[error("{0:?} cannot be used as a vault name")]
    NotOnePathComponent(String),
}

impl HasKind for NameError {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Usage
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            NameError::UrlRequired => None,
            NameError::CannotInfer(_) => Some(Remedy::PassName { plain: false }),
            NameError::NotOnePathComponent(_) => Some(Remedy::PassName { plain: true }),
        }
    }
}

/// Infers a vault's local name from its remote URL: the last path segment
/// minus `.git`, for every spelling a remote arrives in
/// (`https://host/user/repo.git`, `git@host:user/repo.git`, a local path,
/// a Windows path). An inference, not a gate: the result still has to pass
/// [`check_name`].
pub fn name_from_url(url: &str) -> Result<String, NameError> {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(NameError::UrlRequired);
    }
    // Both separators: a Windows path and a URL can both arrive here.
    let mut path = trimmed.replace('\\', "/");
    // An scp-style remote's path starts after the colon; a URL's colon is
    // followed by "//", and a drive letter's by a separator.
    if let Some((_, after)) = path.split_once(':')
        && !after.starts_with("//")
    {
        path = after.to_string();
    }
    let base = last_segment(&path);
    let base = base.strip_suffix(".git").unwrap_or(base);
    if base.is_empty() || base == "." || base == "/" {
        return Err(NameError::CannotInfer(url.to_string()));
    }
    Ok(base.to_string())
}

/// The one warning a failed page lock gets, from `unlock` and from the
/// recovery identity alike: the key works, but may reach swap. A
/// container that won't allow `mlock` must not make gage unusable
/// ("Session model").
pub(crate) fn warn_page_lock_failed(prompter: &dyn Prompter, device: &str, e: &std::io::Error) {
    prompter.warn(&Warning::from(format!(
        "could not lock {device}'s key material into memory ({e}); continuing without it, \
         so this key may be written to swap. Raise the locked-memory limit (ulimit -l) to remove this warning."
    )));
}

/// The last slash-separated element, "." for an empty path and "/" for one
/// that is all slashes.
fn last_segment(path: &str) -> &str {
    if path.is_empty() {
        return ".";
    }
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return "/";
    }
    path.rsplit('/').next().unwrap_or(path)
}

/// Refuses a vault name that wouldn't stay one ordinary path component
/// under the vaults directory. A cloned vault's name can be inferred from
/// its URL, which makes it attacker-influenced input on its way to
/// becoming a directory: a security boundary, like a device name.
pub fn check_name(name: &str) -> Result<(), NameError> {
    let refuse = || Err(NameError::NotOnePathComponent(name.to_string()));
    if name.is_empty() || name.contains(['/', '\\', '\0']) {
        return refuse();
    }
    // Whatever this platform's path rules make of it (".", "..", a Windows
    // drive prefix such as "C:") must be exactly one plain component.
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(c)), None) if c == name => Ok(()),
        _ => refuse(),
    }
}

fn config_path(vault: &Path) -> PathBuf {
    vault.join(".gage").join("config.toml")
}

impl CreateSpec {
    /// Everything [`Vault::create`] checks without touching the disk,
    /// except that the recipient list is non-empty. What `init` checks
    /// before it generates (and asks a passphrase for) this device's key,
    /// which leads that list: a failure knowable from the flags must not
    /// cost a human two blind passphrase entries first.
    ///
    /// `kind` is the kind of key the device's key will be, and so the
    /// vault's: every key given must be of it.
    pub fn validate_without_device_key(&self, kind: KeyKind) -> Result<(), CreateError> {
        validate_fields(self, false, kind)
    }

    /// The kind of key the vault will hold: its first recipient's, this
    /// device's own key, which decides the `format_version` written
    /// (ADR-0087). A spec with no recipients is refused before this
    /// matters.
    fn key_kind(&self) -> KeyKind {
        self.recipients
            .first()
            .and_then(|key| KeyKind::of_recipient(key))
            .unwrap_or(vaultconfig::CREATE_KEY_KIND)
    }
}

/// Checked in order: name, method, device, recipients, path. Nothing on
/// disk is consulted. The id and type are typed, so already valid.
///
/// The vault's kind is its device key's, so that key is checked for shape
/// first, and every other key against its kind.
fn validate(spec: &CreateSpec) -> Result<(), CreateError> {
    if let Some(device_key) = spec.recipients.first() {
        agekey::validate_recipient(device_key)?;
    }
    validate_fields(spec, true, spec.key_kind())
}

fn validate_fields(
    spec: &CreateSpec,
    require_recipients: bool,
    kind: KeyKind,
) -> Result<(), CreateError> {
    if spec.name.is_empty() {
        return Err(CreateError::EmptyName);
    }
    if !spec.method.is_supported() {
        return Err(CreateError::UnknownMethod(spec.method.to_string()));
    }
    if !devicename::valid(&spec.device) {
        return Err(CreateError::InvalidDeviceName(spec.device.clone()));
    }
    // Unconditionally, even with no recovery key: `rotate` can add one
    // later, and the label has to be free by then.
    check_device_label_free(&spec.device)?;
    if require_recipients && spec.recipients.is_empty() {
        return Err(CreateError::NoRecipients);
    }
    for key in &spec.recipients {
        agekey::validate_recipient_for(key, kind)?;
    }
    validate_extras(spec, require_recipients, kind)?;
    if spec.path.as_os_str().is_empty() {
        return Err(CreateError::EmptyPath);
    }
    if let Some(remote) = &spec.remote {
        remoteauth::check_new_remote(remote)?;
    }
    Ok(())
}

/// Checks the labelled extras: well-formed, and not colliding with each
/// other, the device, or the generic recipients.
///
/// Scoped to the extras on purpose: with none, a repeated `--recipient`
/// stays legal, and with some, only collisions that *involve* an
/// extra are refused. Checked against all of `recipients`.
///
/// `has_device_key` is whether `recipients[0]` is the device's key, which
/// is true inside `create` and false in `init`'s earlier check, where the
/// list is the `--recipient` flags only. It decides which labels the
/// generic keys are about to get, and so lets the key-equals-device check
/// happen in `create` for free while every label collision is still found
/// before the passphrase prompt.
fn validate_extras(
    spec: &CreateSpec,
    has_device_key: bool,
    kind: KeyKind,
) -> Result<(), CreateError> {
    // The label `write_skeleton` gives `recipients[i]`.
    let label_of = |i: usize| {
        if has_device_key && i == 0 {
            spec.device.clone()
        } else if has_device_key {
            format!("recipient-{}", i + 1)
        } else {
            // The device's key will be prepended.
            format!("recipient-{}", i + 2)
        }
    };
    for (i, extra) in spec.extra_recipients.iter().enumerate() {
        if !devicename::valid(&extra.device) {
            return Err(CreateError::InvalidDeviceName(extra.device.clone()));
        }
        agekey::validate_recipient_for(&extra.pubkey, kind)?;

        let holder = spec
            .recipients
            .iter()
            .position(|k| *k == extra.pubkey)
            .map(label_of)
            .or_else(|| {
                spec.extra_recipients[..i]
                    .iter()
                    .find(|e| e.pubkey == extra.pubkey)
                    .map(|e| e.device.clone())
            });
        if let Some(device) = holder {
            return Err(CreateError::RecipientExists {
                device,
                pubkey: Some(extra.pubkey.clone()),
            });
        }
        let label_taken = extra.device == spec.device
            || (0..spec.recipients.len()).any(|j| label_of(j) == extra.device)
            || spec.extra_recipients[..i]
                .iter()
                .any(|e| e.device == extra.device);
        if label_taken {
            return Err(CreateError::RecipientExists {
                device: extra.device.clone(),
                pubkey: None,
            });
        }
    }
    Ok(())
}

/// Refuses a target that exists and is a non-empty directory or not a
/// directory at all. Reads only; runs before any write.
fn require_empty_or_absent(path: &Path) -> Result<(), CreateError> {
    let inspect = |source| CreateError::Inspect {
        path: path.to_path_buf(),
        source,
    };
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(inspect(e)),
    };
    if !meta.is_dir() {
        return Err(CreateError::TargetNotADirectory(path.to_path_buf()));
    }
    if std::fs::read_dir(path).map_err(inspect)?.next().is_some() {
        return Err(CreateError::TargetNotEmpty(path.to_path_buf()));
    }
    Ok(())
}

/// Every recipient `create` writes, ready to seal the MAC key to, or the
/// first this build can't encrypt to.
fn seal_recipients(spec: &CreateSpec) -> Result<Vec<crypt::Recipient>, CreateError> {
    spec.recipients
        .iter()
        .chain(spec.extra_recipients.iter().map(|e| &e.pubkey))
        .map(|k| crypt::Recipient::parse(k).map_err(CreateError::UnencryptableRecipient))
        .collect()
}

/// Writes every file `create` promises; the git plumbing is separate, so
/// what's on disk and how it's versioned stay easy to reason about apart.
fn write_skeleton(
    spec: &CreateSpec,
    seal_to: &[crypt::Recipient],
) -> Result<VaultKey, CreateError> {
    // entries/ holds ciphertext, but its listing still leaks how many
    // secrets exist and when each changed, so 0700 like the identities
    // directory, where the rest of the committed config gets 0750. It is
    // created first, and the vault directory with it, so a vault created
    // from nothing is 0700 too.
    make_dir(&spec.path.join("entries"), 0o700)?;
    make_dir(&spec.path.join(".gage"), 0o750)?;

    // The device's key, then the labelled extras, then the generic keys.
    // `recipient-<n>` still counts from the position in `recipients`, so an
    // extra doesn't shift the numbering.
    let labelled = |device: String, pubkey: &String| vaultconfig::Recipient {
        device,
        pubkey: pubkey.clone(),
    };
    let (device_key, generic) = spec.recipients.split_at(spec.recipients.len().min(1));
    let mut recipients: Vec<vaultconfig::Recipient> = device_key
        .iter()
        .map(|key| labelled(spec.device.clone(), key))
        .collect();
    recipients.extend(
        spec.extra_recipients
            .iter()
            .map(|e| labelled(e.device.clone(), &e.pubkey)),
    );
    recipients.extend(
        generic
            .iter()
            .enumerate()
            .map(|(i, key)| labelled(format!("recipient-{}", i + 2), key)),
    );
    let pubkeys: Vec<String> = recipients.iter().map(|r| r.pubkey.clone()).collect();
    let file = vaultconfig::File {
        vault: vaultconfig::VaultMeta {
            name: spec.name.clone(),
            id: spec.id.clone(),
            vault_type: spec.vault_type,
            format_version: vaultconfig::format_version_for(spec.key_kind()),
            created: utc_date_today(),
        },
        method: vaultconfig::Method {
            default: spec.method.clone(),
            ..Default::default()
        },
        recipients,
    };
    vaultconfig::save(&config_path(&spec.path), &file)?;
    crate::trust::recipient::save(&spec.path.join(".age-recipients"), &pubkeys)?;
    let key = VaultKey::generate();
    key.save(&spec.path, seal_to)?;
    for (name, content) in [(".gitignore", GITIGNORE), (".gitattributes", GITATTRIBUTES)] {
        let path = spec.path.join(name);
        atomicfile::write(&path, content.as_bytes(), 0o644)
            .map_err(|source| CreateError::WriteFile { path, source })?;
    }
    Ok(key)
}

/// Creates `path` and any missing parents with `mode` (Unix), then sets
/// `path`'s own mode explicitly so the umask can't loosen or tighten it.
fn make_dir(path: &Path, mode: u32) -> Result<(), CreateError> {
    let fail = |source| CreateError::CreateDir {
        path: path.to_path_buf(),
        source,
    };
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(mode);
        builder.create(path).map_err(fail)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(fail)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        builder.create(path).map_err(fail)
    }
}

/// Today's date in UTC, `YYYY-MM-DD`: the RFC 3339 timestamp's date part.
fn utc_date_today() -> String {
    jiff::Timestamp::now().strftime("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Local roots nothing in these tests reads: creating and resolving a
    /// vault touch only the vault's own directory.
    fn test_dirs() -> Dirs {
        Dirs {
            config: "/nonexistent/config/gage".into(),
            data: "/nonexistent/data/gage".into(),
            state: "/nonexistent/state/gage".into(),
        }
    }

    const RECIPIENT_1: &str = "age1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0savhh7m";
    const RECIPIENT_2: &str = "age1g6ltwxkauxtfhedctepamjta92w5cteyxe0zuxju4twpaleleamsjjgs30";
    /// Well-formed, legal in `.age-recipients`, and not something this
    /// build can encrypt to.
    const PLUGIN_RECIPIENT: &str =
        "age1yubikey1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0s9hkmc0";

    /// A valid spec targeting a not-yet-existing directory inside `root`.
    fn valid_spec(root: &tempfile::TempDir, name: &str) -> CreateSpec {
        CreateSpec {
            name: name.into(),
            id: vaultconfig::VaultId::new(),
            path: root.path().join(name),
            vault_type: crate::storage::vaultconfig::VaultType::Git,
            method: crate::storage::vaultconfig::UnlockMethod::Passphrase,
            device: "laptop-1".into(),
            recipients: vec![RECIPIENT_1.into()],
            extra_recipients: Vec::new(),
            remote: None,
        }
    }

    fn created(spec: &CreateSpec) -> vaultconfig::File {
        Vault::create(&test_dirs(), spec).unwrap();
        vaultconfig::load(&config_path(&spec.path)).unwrap()
    }

    /// Every rejection fails "before creating any files": an exit code
    /// alone can't tell a clean rejection from one that bailed out halfway
    /// through writing a vault.
    fn assert_nothing_created(spec: &CreateSpec) {
        assert!(
            !spec.path.exists(),
            "create touched {} despite rejecting the spec",
            spec.path.display()
        );
    }

    fn assert_rejected(spec: &CreateSpec, code: ErrorKind) -> CreateError {
        let err = Vault::create(&test_dirs(), spec).unwrap_err();
        assert_eq!(err.kind(), code, "{err}");
        assert_nothing_created(spec);
        err
    }

    /// The paths in HEAD's tree, so a test asserts what was committed
    /// rather than what merely exists on disk.
    fn committed_files(dir: &Path) -> Vec<String> {
        let repo = git2::Repository::open(dir).unwrap();
        let tree = repo.head().unwrap().peel_to_tree().unwrap();
        let mut files = Vec::new();
        tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
            if entry.kind() == Some(git2::ObjectType::Blob) {
                files.push(format!("{root}{}", entry.name().unwrap()));
            }
            git2::TreeWalkResult::Ok
        })
        .unwrap();
        files.sort();
        files
    }

    /// `vault` names what it should, and uses the real locker and syncer.
    /// `Vault` has no `PartialEq` (ADR-0056), so each field that makes
    /// it this vault is compared on its own.
    fn assert_is_plain_vault(vault: &Vault, name: &str, path: &Path, id: &VaultId) {
        assert_eq!(vault.name, name);
        assert_eq!(vault.path, path);
        assert_eq!(&vault.id, id);
        assert_eq!(vault.dirs, test_dirs());
        assert!(vault.locker.is_default(), "an injected locker");
        assert!(vault.syncer.is_default(), "an injected syncer");
    }

    #[test]
    fn create_writes_full_skeleton() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");

        let vault = Vault::create(&test_dirs(), &spec).unwrap();

        assert_is_plain_vault(&vault, "myvault", &spec.path, &spec.id);
        for rel in [
            ".gage/config.toml",
            ".age-recipients",
            "entries",
            ".gitignore",
            ".gitattributes",
            ".git",
        ] {
            assert!(spec.path.join(rel).exists(), "{rel} missing");
        }
        assert!(spec.path.join("entries").is_dir());
        assert_eq!(gitrepo::commit_count(&spec.path).unwrap(), 1);
        assert!(gitrepo::is_clean(&spec.path).unwrap());
    }

    // Entries/ is absent: git can't
    // track an empty directory, so a new vault commits five files.
    #[test]
    fn create_commits_the_skeleton_files() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        Vault::create(&test_dirs(), &spec).unwrap();
        assert_eq!(
            committed_files(&spec.path),
            [
                ".age-recipients",
                ".gage/config.toml",
                ".gage/vault-key.age",
                ".gitattributes",
                ".gitignore"
            ]
        );
    }

    // The plan's git defaults, through create.
    #[test]
    fn create_commits_as_gage_on_main() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        Vault::create(&test_dirs(), &spec).unwrap();
        let repo = git2::Repository::open(&spec.path).unwrap();
        let head = repo.head().unwrap();
        assert_eq!(head.name().unwrap(), "refs/heads/main");
        let commit = head.peel_to_commit().unwrap();
        assert_eq!(commit.message().unwrap(), INIT_COMMIT_MESSAGE);
        assert_eq!(commit.author().name().unwrap(), "gage");
        assert_eq!(commit.author().email().unwrap(), "gage@localhost");
    }

    #[test]
    fn create_gitattributes_marks_recipient_files_unmergeable() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        Vault::create(&test_dirs(), &spec).unwrap();
        let content = std::fs::read_to_string(spec.path.join(".gitattributes")).unwrap();
        for want in [".age-recipients -merge", ".gage/config.toml -merge"] {
            assert!(content.contains(want), "{content:?}");
        }
        // And git itself reads them that way.
        let repo = git2::Repository::open(&spec.path).unwrap();
        for file in [".age-recipients", ".gage/config.toml"] {
            let value = repo
                .get_attr(
                    Path::new(file),
                    "merge",
                    git2::AttrCheckFlags::FILE_THEN_INDEX,
                )
                .unwrap();
            assert_eq!(
                git2::AttrValue::from_string(value),
                git2::AttrValue::False,
                "{file}"
            );
        }
    }

    #[test]
    fn create_gitignore_has_only_os_cruft() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        Vault::create(&test_dirs(), &spec).unwrap();
        let content = std::fs::read_to_string(spec.path.join(".gitignore")).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines, [".DS_Store", "Thumbs.db"]);
    }

    #[test]
    fn create_vault_config_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.recipients = vec![RECIPIENT_1.into(), RECIPIENT_2.into()];

        let file = created(&spec);

        assert_eq!(file.vault.name, "myvault");
        assert_eq!(file.vault.vault_type, "git");
        // Classic keys make a v3 vault (ADR-0087).
        assert_eq!(file.vault.format_version, 3);
        assert_eq!(file.method.default, "passphrase");
        assert_eq!(file.method.plugin, None);
        assert_eq!(
            file.recipients,
            [
                vaultconfig::Recipient {
                    device: "laptop-1".into(),
                    pubkey: RECIPIENT_1.into(),
                },
                vaultconfig::Recipient {
                    device: "recipient-2".into(),
                    pubkey: RECIPIENT_2.into(),
                },
            ]
        );
    }

    // The plan's decision: `created` is today's UTC date, YYYY-MM-DD.
    #[test]
    fn create_records_the_utc_creation_date() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        let before = jiff::Timestamp::now().to_string();
        let created = created(&spec).vault.created;
        let after = jiff::Timestamp::now().to_string();
        assert_eq!(created.len(), 10, "{created:?}");
        assert!(
            created == before[..10] || created == after[..10],
            "{created} not in [{before}, {after}]"
        );
    }

    #[test]
    fn create_recipients_match_age_recipients_file() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.recipients = vec![RECIPIENT_1.into(), RECIPIENT_2.into()];

        let file = created(&spec);

        let keys = crate::trust::recipient::load(&spec.path.join(".age-recipients")).unwrap();
        let config_keys: Vec<String> = file.recipients.into_iter().map(|r| r.pubkey).collect();
        assert_eq!(keys, config_keys);
    }

    // Repeats are legal and
    // written as given; each later one is labelled by its position.
    #[test]
    fn create_repeated_recipients_all_written() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.recipients = vec![RECIPIENT_1.into(), RECIPIENT_2.into(), RECIPIENT_1.into()];

        let file = created(&spec);

        let keys = crate::trust::recipient::load(&spec.path.join(".age-recipients")).unwrap();
        assert_eq!(keys, [RECIPIENT_1, RECIPIENT_2, RECIPIENT_1]);
        let labels: Vec<&str> = file.recipients.iter().map(|r| r.device.as_str()).collect();
        assert_eq!(labels, ["laptop-1", "recipient-2", "recipient-3"]);
    }

    #[test]
    fn create_records_the_id_it_was_handed_rather_than_minting_one() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");

        let vault = Vault::create(&test_dirs(), &spec).unwrap();

        let file = vaultconfig::load(&vault.config_path()).unwrap();
        assert_eq!(file.vault.id, spec.id);
        assert_eq!(vault.id, spec.id);
        assert_eq!(file.vault.format_version, 3);
    }

    // Init mints the key: create leaves a vault-key.age that every initial
    // recipient, labelled extras included, opens to the same key.
    #[test]
    fn create_seals_a_fresh_vault_key_to_every_initial_recipient() {
        let root = tempfile::tempdir().unwrap();
        let keys: Vec<_> = (0..3).map(|_| crate::crypto::x25519::generate()).collect();
        let public = |i: usize| keys[i].to_public().to_string();
        let mut spec = valid_spec(&root, "myvault");
        spec.recipients = vec![public(0), public(1)];
        spec.extra_recipients = vec![LabelledRecipient {
            device: "recovery-paper-key".into(),
            pubkey: public(2),
        }];
        Vault::create(&test_dirs(), &spec).unwrap();

        let sealed = std::fs::read(spec.path.join(vaultkey::VAULT_KEY_FILE)).unwrap();
        let tags: Vec<_> = keys
            .iter()
            .map(|k| {
                VaultKey::open(&sealed, &Identity::for_tests(k))
                    .unwrap()
                    .entry_tag(uuid::Uuid::nil(), b"probe")
            })
            .collect();
        assert!(tags.windows(2).all(|w| w[0] == w[1]), "one key for all");
        let stranger = Identity::for_tests(&crate::crypto::x25519::generate());
        assert!(VaultKey::open(&sealed, &stranger).is_err());

        // A second vault gets a key of its own.
        let mut other = valid_spec(&root, "other");
        other.recipients = vec![public(0)];
        Vault::create(&test_dirs(), &other).unwrap();
        let sealed = std::fs::read(other.path.join(vaultkey::VAULT_KEY_FILE)).unwrap();
        let theirs = VaultKey::open(&sealed, &Identity::for_tests(&keys[0])).unwrap();
        assert_ne!(theirs.entry_tag(uuid::Uuid::nil(), b"probe"), tags[0]);
    }

    // The key is sealed to every recipient, so each must be one this build
    // can encrypt to; refused before anything is written.
    #[test]
    fn create_refuses_a_recipient_it_cannot_seal_the_key_to() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.recipients = vec![RECIPIENT_1.into(), PLUGIN_RECIPIENT.into()];
        let err = Vault::create(&test_dirs(), &spec).unwrap_err();
        assert!(
            matches!(
                err,
                CreateError::UnencryptableRecipient(crypt::Error::InvalidRecipient { .. })
            ),
            "{err:?}"
        );
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(!spec.path.exists(), "nothing written");
    }

    // The first check, ahead of every
    // other field.
    #[test]
    fn create_rejects_empty_name() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.name = String::new();
        let err = assert_rejected(&spec, ErrorKind::Usage);
        assert!(matches!(err, CreateError::EmptyName), "{err:?}");
    }

    #[test]
    fn create_rejects_empty_path() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.path = PathBuf::new();
        let err = Vault::create(&test_dirs(), &spec).unwrap_err();
        assert!(matches!(err, CreateError::EmptyPath), "{err:?}");
        assert_eq!(err.kind(), ErrorKind::Usage);
    }

    // An unknown type can't reach create: `VaultType` has no variant for
    // one, and its parse is what refuses it (vaultconfig::kind's tests).
    #[test]
    fn create_accepts_explicit_git_type() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.vault_type = VaultType::Git;
        Vault::create(&test_dirs(), &spec).unwrap();
    }

    // The future-work methods the
    // design doc names fail like any other unknown value.
    #[test]
    fn create_rejects_unknown_method() {
        let root = tempfile::tempdir().unwrap();
        for method in [
            "ssh",
            "yubikey",
            "age-key",
            "secure-enclave",
            "plugin:foo",
            "bogus",
        ] {
            let mut spec = valid_spec(&root, "myvault");
            spec.method = method.into();
            let err = assert_rejected(&spec, ErrorKind::Usage);
            assert!(err.to_string().contains("passphrase"), "{method}: {err}");
        }
    }

    #[test]
    fn create_accepts_explicit_passphrase_method() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.method = "passphrase".into();
        Vault::create(&test_dirs(), &spec).unwrap();
    }

    #[test]
    fn create_requires_at_least_one_recipient() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.recipients.clear();
        let err = assert_rejected(&spec, ErrorKind::Usage);
        assert!(err.to_string().contains("recipient"), "{err}");
    }

    // Every key is checked, not
    // only the first.
    #[test]
    fn create_rejects_malformed_recipient() {
        let root = tempfile::tempdir().unwrap();
        for keys in [
            vec!["not-a-valid-key"],
            vec![RECIPIENT_1, "not-a-valid-key"],
        ] {
            let mut spec = valid_spec(&root, "myvault");
            spec.recipients = keys.into_iter().map(String::from).collect();
            let err = assert_rejected(&spec, ErrorKind::Usage);
            assert!(matches!(err, CreateError::InvalidRecipient(_)), "{err:?}");
        }
    }

    #[test]
    fn create_rejects_invalid_device_name() {
        let root = tempfile::tempdir().unwrap();
        for bad in [
            "../../../etc/x",
            "/etc/passwd",
            r"..\..\windows\x",
            "UpperCase",
            "",
        ] {
            let mut spec = valid_spec(&root, "myvault");
            spec.device = bad.into();
            let err = assert_rejected(&spec, ErrorKind::Usage);
            assert!(matches!(err, CreateError::InvalidDeviceName(_)), "{bad:?}");
        }
    }

    // The recipient-label half of a device name landing in both places; the
    // identity-path half is tested with unlock.
    #[test]
    fn create_device_name_lands_in_recipient() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.device = "custom-device".into();
        assert_eq!(created(&spec).recipients[0].device, "custom-device");
    }

    #[test]
    fn create_into_non_empty_directory_fails_without_touching_files() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        std::fs::create_dir(&spec.path).unwrap();
        std::fs::write(spec.path.join("keep.txt"), "do not touch").unwrap();

        let err = Vault::create(&test_dirs(), &spec).unwrap_err();

        assert!(matches!(err, CreateError::TargetNotEmpty(_)), "{err:?}");
        assert_eq!(err.kind(), ErrorKind::Conflict);
        let names: Vec<_> = std::fs::read_dir(&spec.path)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["keep.txt"]);
        assert_eq!(
            std::fs::read_to_string(spec.path.join("keep.txt")).unwrap(),
            "do not touch"
        );
    }

    // An existing, empty directory is a valid target.
    #[test]
    fn create_into_an_empty_directory_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        std::fs::create_dir(&spec.path).unwrap();
        Vault::create(&test_dirs(), &spec).unwrap();
        assert_eq!(gitrepo::commit_count(&spec.path).unwrap(), 1);
    }

    #[test]
    fn create_rejects_a_target_that_is_a_regular_file() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.path = root.path().join("not-a-directory");
        std::fs::write(&spec.path, "i am a file").unwrap();

        let err = Vault::create(&test_dirs(), &spec).unwrap_err();

        assert!(
            matches!(err, CreateError::TargetNotADirectory(_)),
            "{err:?}"
        );
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(std::fs::read_to_string(&spec.path).unwrap(), "i am a file");
    }

    // The remote needn't exist:
    // setting origin contacts nothing.
    #[test]
    fn create_with_remote_sets_origin() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        let remote = "/does/not/need/to/exist/for/set-remote.git";
        spec.remote = Some(remote.into());
        Vault::create(&test_dirs(), &spec).unwrap();
        assert_eq!(
            gitrepo::remote_url(&spec.path).unwrap().as_deref(),
            Some(remote)
        );
    }

    #[test]
    fn create_without_remote_leaves_vault_remoteless() {
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        Vault::create(&test_dirs(), &spec).unwrap();
        assert_eq!(gitrepo::remote_url(&spec.path).unwrap(), None);
    }

    // The plan's file modes. entries/ is 0700 because its listing leaks
    // how many secrets exist and when each was touched; the committed
    // config is public to every recipient.
    #[cfg(unix)]
    #[test]
    fn create_sets_the_skeletons_modes() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let spec = valid_spec(&root, "myvault");
        Vault::create(&test_dirs(), &spec).unwrap();
        let mode = |rel: &str| {
            std::fs::metadata(spec.path.join(rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("entries"), 0o700);
        assert_eq!(mode(".gage"), 0o750);
        for file in [
            ".gage/config.toml",
            ".age-recipients",
            ".gitignore",
            ".gitattributes",
        ] {
            assert_eq!(mode(file), 0o644, "{file}");
        }
    }

    /// A created vault and the registration `gage init` would write for
    /// it.
    fn registered(root: &tempfile::TempDir) -> (CreateSpec, VaultEntry) {
        let spec = valid_spec(root, "personal");
        Vault::create(&test_dirs(), &spec).unwrap();
        let entry = VaultEntry {
            path: spec.path.clone(),
            id: Some(spec.id.clone()),
            vault_type: crate::storage::vaultconfig::VaultType::Git,
            device: spec.device.clone(),
            method: crate::storage::vaultconfig::UnlockMethod::Passphrase,
            ..Default::default()
        };
        (spec, entry)
    }

    /// Replaces the first line of the vault's committed config that starts
    /// with `prefix`, as any git-writer can.
    fn rewrite_config_line(spec: &CreateSpec, prefix: &str, replacement: &str) {
        let path = config_path(&spec.path);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut done = false;
        let lines: Vec<String> = text
            .lines()
            .map(|l| {
                if !done && l.trim_start().starts_with(prefix) {
                    done = true;
                    replacement.to_string()
                } else {
                    l.to_string()
                }
            })
            .collect();
        assert!(done, "no line starting with {prefix:?} in:\n{text}");
        std::fs::write(&path, lines.join("\n")).unwrap();
    }

    #[test]
    fn from_registration_resolves_a_matching_vault() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        let vault = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap();
        assert_is_plain_vault(&vault, "personal", &spec.path, &spec.id);
    }

    // (library half; the CLI half is in gage-cli).
    #[test]
    fn from_registration_refuses_a_mismatched_id() {
        let root = tempfile::tempdir().unwrap();
        let (spec, mut entry) = registered(&root);
        let stranger = vaultconfig::VaultId::new();
        entry.id = Some(stranger.clone());

        let err = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Conflict);
        let msg = err.to_string();
        for want in ["different vault", stranger.as_str(), spec.id.as_str()] {
            assert!(msg.contains(want), "{want:?} missing from {msg}");
        }
        assert!(
            matches!(err.remedy(), Some(Remedy::ReRegister { .. })),
            "{msg}"
        );
    }

    // A registration with no id at all is a mismatch too, and says so.
    #[test]
    fn from_registration_refuses_a_registration_without_an_id() {
        let root = tempfile::tempdir().unwrap();
        let (_, mut entry) = registered(&root);
        entry.id = None;
        let err = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap_err();
        assert!(matches!(err, ResolveError::Mismatch { .. }), "{err:?}");
        assert!(err.to_string().contains("none recorded"), "{err}");
    }

    // Decision 4 of D3a: with no id in the registration and no config to
    // read one from, nothing names the vault's local state, so there is no
    // Vault to return. Exit code 5, as the empty id it replaces had.
    #[test]
    fn from_registration_refuses_when_no_id_is_known_at_all() {
        let root = tempfile::tempdir().unwrap();
        let (spec, mut entry) = registered(&root);
        entry.id = None;
        std::fs::remove_dir_all(&spec.path).unwrap();

        let err = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap_err();

        assert!(
            matches!(&err, ResolveError::NoVaultId { name, .. } if name == "personal"),
            "{err:?}"
        );
        assert_eq!(err.kind(), ErrorKind::LockedOrAuth);
        assert!(err.to_string().contains("records no vault id"), "{err}");
    }

    // With the vault's files gone, the registration's id stands.
    #[test]
    fn from_registration_falls_back_to_the_registrations_id_when_unreadable() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        std::fs::remove_dir_all(&spec.path).unwrap();
        let vault = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap();
        assert_eq!(Some(vault.id), entry.id);
    }

    #[test]
    fn from_registration_reports_an_unsupported_version_as_itself() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        rewrite_config_line(&spec, "format_version", "format_version = 1");
        let err = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap_err();
        assert!(
            matches!(
                err,
                ResolveError::Config(vaultconfig::Error::UnsupportedFormatVersion { .. })
            ),
            "{err:?}"
        );
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert!(err.to_string().contains("re-create"), "{err}");
    }

    #[test]
    fn from_registration_reports_an_invalid_committed_id_as_itself() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        rewrite_config_line(&spec, "id =", "id = \"../../etc/x\"");
        let err = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap_err();
        assert!(
            matches!(
                err,
                ResolveError::Config(vaultconfig::Error::InvalidVaultId { .. })
            ),
            "{err:?}"
        );
        assert_eq!(err.kind(), ErrorKind::Conflict);
    }

    #[test]
    fn info_reports_the_vaults_own_fields() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        let vault = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap();
        assert_eq!(
            vault.info().unwrap(),
            Info {
                id: spec.id,
                vault_type: crate::storage::vaultconfig::VaultType::Git,
                method: crate::storage::vaultconfig::UnlockMethod::Passphrase,
                recipients: 1,
                format_version: 3,
                git: Some(GitInfo {
                    remote: None,
                    clean: true,
                }),
            }
        );
    }

    // 3 or 4, to match the vault (ADR-0087).
    #[test]
    fn info_reports_the_format_version() {
        for kind in [KeyKind::Classic, KeyKind::PostQuantum] {
            let root = tempfile::tempdir().unwrap();
            let mut spec = valid_spec(&root, "personal");
            spec.recipients = vec![crate::testsupport::keypair(kind).1];
            let vault = Vault::create(&test_dirs(), &spec).unwrap();
            assert_eq!(
                vault.info().unwrap().format_version,
                vaultconfig::format_version_for(kind)
            );
        }
    }

    #[test]
    fn info_reports_the_remote_and_a_dirty_tree() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        gitrepo::set_remote(&spec.path, "/somewhere.git").unwrap();
        std::fs::write(spec.path.join("entries/stray.age"), "x").unwrap();

        let info = Vault::from_registration(&test_dirs(), "personal", &entry)
            .unwrap()
            .info()
            .unwrap();

        assert_eq!(
            info.git,
            Some(GitInfo {
                remote: Some("/somewhere.git".into()),
                clean: false,
            })
        );
    }

    fn remote_of(root: &tempfile::TempDir, url: Option<&str>) -> Option<RemoteInfo> {
        let (spec, entry) = registered(root);
        if let Some(url) = url {
            // Straight into the repository: a remote stored before ADR-0074
            // refused credentials, which `set_remote` no longer writes.
            git2::Repository::open(&spec.path)
                .unwrap()
                .remote_set_url("origin", url)
                .unwrap();
        }
        Vault::from_registration(&test_dirs(), "personal", &entry)
            .unwrap()
            .remote()
            .unwrap()
    }

    #[test]
    fn remote_is_none_without_one() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(remote_of(&root, None), None);
    }

    #[test]
    fn remote_reports_an_https_url_and_its_token_host() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            remote_of(&root, Some("https://git.example.com:8443/me/v.git")),
            Some(RemoteInfo {
                url: "https://git.example.com:8443/me/v.git".into(),
                token_host: Some("git.example.com".into()),
            })
        );
    }

    #[test]
    fn remote_hides_stored_credentials_and_keeps_the_host() {
        let root = tempfile::tempdir().unwrap();
        let remote = remote_of(
            &root,
            Some("https://gage:tok_secret@git.example.com/me/v.git"),
        )
        .unwrap();
        assert_eq!(remote.url, "https://git.example.com/me/v.git");
        assert_eq!(remote.token_host.as_deref(), Some("git.example.com"));
        assert!(!format!("{remote:?}").contains("tok_secret"), "{remote:?}");
    }

    #[test]
    fn remote_offers_no_token_host_where_no_token_travels() {
        for url in [
            "/somewhere.git",
            "git@github.com:me/v.git",
            "ssh://git@github.com/me/v.git",
            "http://git.example.com/me/v.git",
        ] {
            let root = tempfile::tempdir().unwrap();
            let remote = remote_of(&root, Some(url)).unwrap();
            assert_eq!(remote.url, url);
            assert_eq!(remote.token_host, None, "{url}");
        }
    }

    #[test]
    fn remote_follows_a_change_made_after_opening() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        let vault = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap();
        gitrepo::set_remote(&spec.path, "https://one.example.com/v.git").unwrap();
        assert_eq!(
            vault.remote().unwrap().unwrap().token_host.as_deref(),
            Some("one.example.com")
        );
        gitrepo::set_remote(&spec.path, "https://two.example.com/v.git").unwrap();
        assert_eq!(
            vault.remote().unwrap().unwrap().token_host.as_deref(),
            Some("two.example.com")
        );
    }

    #[test]
    fn info_refuses_a_tampered_device_name() {
        let root = tempfile::tempdir().unwrap();
        let (spec, entry) = registered(&root);
        rewrite_config_line(&spec, "device", "device = '../../../etc/cron.d/x'");
        let vault = Vault::from_registration(&test_dirs(), "personal", &entry).unwrap();
        let err = vault.info().unwrap_err();
        assert!(
            matches!(
                err,
                InfoError::Config(vaultconfig::Error::InvalidDeviceName { .. })
            ),
            "{err:?}"
        );
        assert_eq!(err.kind(), ErrorKind::Conflict);
    }

    // What init checks before generating a key: every field, each key it
    // was handed, and nothing on disk; an empty list is not yet an error.
    #[test]
    fn validate_without_device_key_checks_everything_but_the_lists_length() {
        let root = tempfile::tempdir().unwrap();
        let mut spec = valid_spec(&root, "myvault");
        spec.recipients.clear();
        spec.validate_without_device_key(KeyKind::Classic).unwrap();
        assert!(matches!(
            Vault::create(&test_dirs(), &spec),
            Err(CreateError::NoRecipients)
        ));
        assert_nothing_created(&spec);

        for (mutate, code) in [
            (
                Box::new(|s: &mut CreateSpec| s.method = "ssh".into())
                    as Box<dyn Fn(&mut CreateSpec)>,
                ErrorKind::Usage,
            ),
            (
                Box::new(|s: &mut CreateSpec| s.device = "../x".into()),
                ErrorKind::Usage,
            ),
            (
                Box::new(|s: &mut CreateSpec| s.recipients = vec!["nope".into()]),
                ErrorKind::Usage,
            ),
        ] {
            let mut bad = valid_spec(&root, "myvault");
            mutate(&mut bad);
            assert_eq!(
                bad.validate_without_device_key(KeyKind::Classic)
                    .unwrap_err()
                    .kind(),
                code
            );
        }
        // A non-empty target is a disk check, left to create.
        std::fs::create_dir_all(&spec.path).unwrap();
        std::fs::write(spec.path.join("keep.txt"), "mine").unwrap();
        spec.validate_without_device_key(KeyKind::Classic).unwrap();
    }

    // --- the vault's key kind (ADR-0087) --------------------------------------

    // The device key's kind decides the version written, and every other
    // key, the labelled extras included, must be of it.
    #[test]
    fn create_writes_the_version_of_its_device_keys_kind() {
        for kind in [KeyKind::Classic, KeyKind::PostQuantum] {
            let root = tempfile::tempdir().unwrap();
            let mut spec = valid_spec(&root, "myvault");
            spec.recipients = vec![
                crate::testsupport::keypair(kind).1,
                crate::testsupport::keypair(kind).1,
            ];
            spec.extra_recipients = vec![LabelledRecipient {
                device: crate::recovery::RECOVERY_DEVICE_LABEL.into(),
                pubkey: crate::testsupport::keypair(kind).1,
            }];
            let file = created(&spec);
            assert_eq!(
                file.vault.format_version,
                vaultconfig::format_version_for(kind)
            );
            assert_eq!(file.key_kind(), kind);
        }
    }

    #[test]
    fn create_refuses_a_key_of_the_other_kind_before_creating_anything() {
        for kind in [KeyKind::Classic, KeyKind::PostQuantum] {
            let other = match kind {
                KeyKind::Classic => KeyKind::PostQuantum,
                KeyKind::PostQuantum => KeyKind::Classic,
            };
            let root = tempfile::tempdir().unwrap();
            let mut generic = valid_spec(&root, "myvault");
            generic.recipients = vec![
                crate::testsupport::keypair(kind).1,
                crate::testsupport::keypair(other).1,
            ];
            let mut extra = valid_spec(&root, "myvault");
            extra.recipients = vec![crate::testsupport::keypair(kind).1];
            extra.extra_recipients = vec![LabelledRecipient {
                device: crate::recovery::RECOVERY_DEVICE_LABEL.into(),
                pubkey: crate::testsupport::keypair(other).1,
            }];
            for spec in [generic, extra] {
                let err = Vault::create(&test_dirs(), &spec).unwrap_err();
                assert!(
                    matches!(
                        &err,
                        CreateError::InvalidRecipient(agekey::Error {
                            reason: agekey::Reason::WrongKind { expected, found },
                            ..
                        }) if *expected == kind && *found == other
                    ),
                    "{kind}: {err:?}"
                );
                assert_eq!(err.kind(), ErrorKind::Usage);
                assert_nothing_created(&spec);
                // And init's earlier check, with the kind it will generate.
                let mut flags_only = spec.clone();
                flags_only.recipients.remove(0);
                if !flags_only.recipients.is_empty() || !flags_only.extra_recipients.is_empty() {
                    assert!(flags_only.validate_without_device_key(kind).is_err());
                }
            }
        }
    }

    // --- vault names a clone infers ------------------------------------------

    // The three spellings a remote arrives in all
    // end the same way; the two shapes with no name to infer are refused
    // with different messages.
    #[test]
    fn vault_name_from_url() {
        for (url, want) in [
            ("https://github.com/me/secrets", "secrets"),
            ("https://github.com/me/secrets.git", "secrets"),
            ("https://github.com/me/secrets/", "secrets"),
            ("https://github.com/me/secrets///", "secrets"),
            ("git@github.com:me/secrets.git", "secrets"),
            ("git@github.com:me/secrets", "secrets"),
            ("/srv/vaults/secrets", "secrets"),
            ("/srv/vaults/secrets.git", "secrets"),
            (r"C:\vaults\secrets", "secrets"),
            ("  https://github.com/me/secrets.git  ", "secrets"),
        ] {
            assert_eq!(name_from_url(url).unwrap(), want, "{url:?}");
        }
        for empty in ["", "   ", "/", "///"] {
            let err = name_from_url(empty).unwrap_err();
            assert_eq!(err, NameError::UrlRequired, "{empty:?}");
            assert_eq!(err.kind(), ErrorKind::Usage);
            assert!(err.to_string().contains("required"), "{err}");
        }
        for nameless in ["git@host:", "git@host:/", ".", "./"] {
            let err = name_from_url(nameless).unwrap_err();
            assert!(
                matches!(err, NameError::CannotInfer(_)),
                "{nameless:?}: {err}"
            );
            assert_eq!(err.kind(), ErrorKind::Usage);
            assert_eq!(
                err.remedy(),
                Some(Remedy::PassName { plain: false }),
                "{err}"
            );
        }
    }

    #[test]
    fn vault_name_from_url_handles_every_spelling() {
        for (url, want) in [
            ("https://github.com/me/work-vault.git", "work-vault"),
            ("https://github.com/me/work-vault", "work-vault"),
            ("git@github.com:me/work-vault.git", "work-vault"),
            ("ssh://git@github.com/me/work-vault.git", "work-vault"),
            ("/tmp/somewhere/remote.git", "remote"),
            ("https://github.com/me/work-vault.git/", "work-vault"),
        ] {
            assert_eq!(name_from_url(url).unwrap(), want, "{url:?}");
        }
    }

    // A cloned vault's name can come from the URL, so it is
    // attacker-influenced on its way to becoming a directory.
    #[test]
    fn check_vault_name_refuses_anything_that_is_not_one_path_component() {
        for bad in [
            "", ".", "..", "a/b", r"a\b", "/abs", "a\0b", "a/../b", "name/", "../evil",
        ] {
            let err = check_name(bad).unwrap_err();
            assert_eq!(err, NameError::NotOnePathComponent(bad.into()), "{bad:?}");
            assert_eq!(err.kind(), ErrorKind::Usage);
            assert_eq!(
                err.remedy(),
                Some(Remedy::PassName { plain: true }),
                "{err}"
            );
        }
        #[cfg(windows)]
        for bad in ["C:", r"\\server\share"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        for ok in ["personal", "work-vault", "vault.2", "a_b"] {
            check_name(ok).unwrap_or_else(|e| panic!("{ok:?}: {e}"));
        }
    }

    // Inference is not
    // a gate: ".." has a perfectly good last segment, and only the check
    // refuses it. Clone runs the check on every name.
    #[test]
    fn inferred_names_still_go_through_check_vault_name() {
        for url in ["..", "git@host:..", "/srv/vaults/.."] {
            if let Ok(name) = name_from_url(url) {
                assert!(check_name(&name).is_err(), "{url:?} inferred {name:?}");
            }
        }
    }

    /// A registration made where the roots used to be (ADR-0084).
    fn stale_entry() -> VaultEntry {
        VaultEntry {
            path: "/old-container/data/gage/vaults/personal".into(),
            id: Some(vaultconfig::VaultId::new()),
            device: "phone".into(),
            ..Default::default()
        }
    }

    #[test]
    fn layout_recorded_keeps_the_registered_path() {
        let entry = stale_entry();
        let resolved = Layout::Recorded.resolve(&test_dirs(), "personal", &entry);
        assert_eq!(resolved, entry);
    }

    #[test]
    fn layout_managed_places_the_vault_in_the_vaults_dir_whatever_is_recorded() {
        let entry = stale_entry();
        let resolved = Layout::Managed.resolve(&test_dirs(), "personal", &entry);
        assert_eq!(
            resolved.path,
            paths::vaults_dir(&test_dirs()).join("personal")
        );
        assert_eq!(
            VaultEntry {
                path: entry.path.clone(),
                ..resolved
            },
            entry,
            "only the path changes"
        );
    }

    // No name the bindings could have registered fails the check, and a
    // name that does never becomes a path component.
    #[test]
    fn layout_managed_keeps_the_recorded_path_for_a_name_that_is_not_one_component() {
        let entry = stale_entry();
        for name in ["", "..", "a/b", "../personal"] {
            let resolved = Layout::Managed.resolve(&test_dirs(), name, &entry);
            assert_eq!(resolved, entry, "{name:?}");
        }
    }
}
