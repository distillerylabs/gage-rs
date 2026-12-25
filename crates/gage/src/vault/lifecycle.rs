//! Creating a vault and joining one, each as one operation that leaves
//! either a registered, usable vault or nothing of its own making
//! (ADR-0061). The order is the point: the identity exists before the
//! vault that lists it, the vault before the registration that points at
//! it, and every failure undoes this call's own work and nothing else.

use std::path::{Path, PathBuf};

use crate::crypto::KeyKind;
use crate::devicename;
use crate::error::{ErrorKind, HasKind, Remedy};
use crate::prompter::Prompter;
use crate::recovery::RECOVERY_DEVICE_LABEL;
use crate::storage::config::{self, GitMeta, RegistryError, VaultEntry};
use crate::storage::identityfile::{self, UnlockError};
use crate::storage::paths;
use crate::storage::vaultconfig::{self, UnlockMethod, VaultId, VaultType};
use crate::storage::xdgpaths::Dirs;
use crate::sync::gitrepo::{self, RemoteOptions};
use crate::sync::remoteauth::{self, TokenSource};
use crate::trust::trustcache;
use crate::vault::{CreateError, CreateSpec, LabelledRecipient, NameError, Vault, check_name};

/// What [`Vault::init`] needs. No id: `init` mints it, so the identity is
/// always filed under the id the vault carries (ADR-0006).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitSpec {
    /// Registered under, and recorded as `[vault].name`.
    pub name: String,
    /// The target directory: absent, or an empty directory.
    pub path: PathBuf,
    pub vault_type: VaultType,
    /// A default for devices joining, and this device's own method.
    pub method: UnlockMethod,
    /// This device's name: labels its key, and names its identity file.
    pub device: String,
    /// The kind of key the vault holds, and so its `format_version`
    /// (ADR-0087). Frontends pass [`vaultconfig::CREATE_KEY_KIND`]; tests
    /// may ask for a classic (v3) vault. This device's key is generated of
    /// it, and `recipients` and `recovery_key` must be of it too.
    pub key_kind: KeyKind,
    /// Further public keys, written after this device's own in the order
    /// given, as [`CreateSpec::recipients`] labels them.
    pub recipients: Vec<String>,
    /// The recovery key's public key, if there is one, written right after
    /// this device's key under [`RECOVERY_DEVICE_LABEL`]. The private half
    /// is the frontend's to deliver; the library never sees it.
    pub recovery_key: Option<String>,
    /// An optional `origin` URL. Set, not pushed: publishing is the
    /// frontend's.
    pub remote: Option<String>,
}

/// A vault [`Vault::init`] created and registered.
#[derive(Debug, Clone)]
pub struct Initialized {
    pub vault: Vault,
    /// This device's public key, as the registration records it.
    pub pubkey: String,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum InitError {
    /// The name is taken ([`RegistryError::AlreadyRegistered`]). If it was
    /// taken while this call ran, the vault and identity have been removed
    /// again (ADR-0078).
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// The global config couldn't be read.
    #[error(transparent)]
    LoadRegistry(Box<config::Error>),
    /// The spec is invalid, or creating the vault failed. Any identity
    /// this call made has been removed again.
    #[error(transparent)]
    Create(Box<CreateError>),
    /// This device's identity couldn't be created: the prompter gave no
    /// passphrase, or the file couldn't be written.
    #[error(transparent)]
    Identity(Box<UnlockError>),
    /// Creating the vault failed, and removing the identity made for it
    /// failed too: that identity is still on disk.
    #[error("{cause} (and rolling back the generated identity failed: {rollback})")]
    RollbackFailed {
        /// Boxed, like `rollback`, only to keep the error small.
        cause: Box<CreateError>,
        rollback: Box<UnlockError>,
    },
    /// Registering the vault failed. The vault and this device's identity
    /// have been removed again (ADR-0078).
    #[error(transparent)]
    SaveRegistry(Box<config::Error>),
    /// Registering the vault failed, and undoing it failed too.
    #[error("{cause} (and undoing the new vault failed: {rollback})")]
    RegistrationRollbackFailed {
        cause: Box<InitError>,
        rollback: Box<InitRollbackError>,
    },
}

/// Which part of undoing an unregistered vault failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum InitRollbackError {
    /// Something is left at `path`, and this device's identity has been
    /// kept: it goes only once the vault it opens has.
    #[error("removing {}: {source}", path.display())]
    Vault {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The vault is gone, but its identity is still on disk.
    #[error("removing the generated identity: {0}")]
    Identity(UnlockError),
}

impl From<config::Error> for InitError {
    fn from(e: config::Error) -> InitError {
        InitError::SaveRegistry(Box::new(e))
    }
}

impl From<UnlockError> for InitError {
    fn from(e: UnlockError) -> InitError {
        InitError::Identity(Box::new(e))
    }
}

impl From<CreateError> for InitError {
    fn from(e: CreateError) -> InitError {
        InitError::Create(Box::new(e))
    }
}

impl HasKind for InitError {
    fn kind(&self) -> ErrorKind {
        match self {
            InitError::Registry(e) => e.kind(),
            InitError::Create(e) => e.kind(),
            InitError::Identity(e) => e.kind(),
            InitError::LoadRegistry(e) | InitError::SaveRegistry(e) => e.kind(),
            InitError::RollbackFailed { .. } | InitError::RegistrationRollbackFailed { .. } => {
                ErrorKind::Internal
            }
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            InitError::Registry(e) => e.remedy(),
            InitError::Create(e) => e.remedy(),
            InitError::Identity(e) => e.remedy(),
            InitError::LoadRegistry(e) | InitError::SaveRegistry(e) => e.remedy(),
            InitError::RollbackFailed { .. } | InitError::RegistrationRollbackFailed { .. } => None,
        }
    }
}

/// What [`Vault::clone_remote`] needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneSpec {
    /// The local name to register under. Checked here whatever its source:
    /// one inferred from the URL comes from whoever controls the URL.
    pub name: String,
    /// The target directory: absent, or an empty directory.
    pub path: PathBuf,
    pub url: String,
    /// This device's name, as the registration records it.
    pub device: String,
}

/// A vault [`Vault::clone_remote`] cloned and registered.
#[derive(Debug, Clone)]
pub struct Cloned {
    pub vault: Vault,
    /// Whether this device already has an identity file for the vault, or
    /// it couldn't be checked. Either way a frontend leaves the device
    /// alone; `false` is the one answer that means "it can't read this
    /// yet".
    pub holds_identity: bool,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CloneError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("device name {0:?} is invalid")]
    InvalidDeviceName(String),
    /// The name is taken ([`RegistryError::AlreadyRegistered`]). If it was
    /// taken while this call ran, the clone has been removed again
    /// (ADR-0078).
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// The global config couldn't be read.
    #[error(transparent)]
    LoadRegistry(config::Error),
    /// Cloning failed; the target is as it was.
    #[error(transparent)]
    Git(#[from] gitrepo::Error),
    /// The cloned vault's config is unusable (a `format_version` this
    /// build doesn't know, say); the clone has been removed.
    #[error(transparent)]
    Config(#[from] vaultconfig::Error),
    /// The clone or its registration failed, and so did undoing it:
    /// something is left at `path`.
    #[error("{cause} (and removing the partial clone at {} failed: {rollback})", path.display())]
    RollbackFailed {
        cause: Box<CloneError>,
        path: PathBuf,
        rollback: std::io::Error,
    },
    /// Registering the clone failed. The clone has been removed again
    /// (ADR-0078).
    #[error(transparent)]
    SaveRegistry(config::Error),
    /// A token was given for a remote that is never offered one: a local
    /// path, SSH, or cleartext `http://` (ADR-0075). Nothing was made.
    /// `remote` has any credentials removed.
    #[error("{remote:?} is never sent a token: gage offers one only to an https:// remote")]
    NotTokenRemote { remote: String },
    /// The token given is unusable, or couldn't be stored for the vault; the
    /// clone has been removed again.
    #[error(transparent)]
    Token(#[from] remoteauth::Error),
    /// The clone failed after its token was stored, and undoing that failed
    /// too: the vault's earlier token, or its having none, isn't restored.
    #[error("{cause} (and undoing the vault's stored token failed: {rollback})")]
    TokenRollbackFailed {
        cause: Box<CloneError>,
        rollback: Box<remoteauth::Error>,
    },
}

impl From<config::Error> for CloneError {
    fn from(e: config::Error) -> CloneError {
        CloneError::SaveRegistry(e)
    }
}

impl HasKind for CloneError {
    fn kind(&self) -> ErrorKind {
        match self {
            CloneError::Name(e) => e.kind(),
            CloneError::InvalidDeviceName(_) => ErrorKind::Usage,
            CloneError::Registry(e) => e.kind(),
            CloneError::LoadRegistry(e) | CloneError::SaveRegistry(e) => e.kind(),
            CloneError::Git(e) => e.kind(),
            CloneError::Config(e) => e.kind(),
            CloneError::NotTokenRemote { .. } => ErrorKind::Usage,
            CloneError::Token(e) => e.kind(),
            CloneError::RollbackFailed { .. } | CloneError::TokenRollbackFailed { .. } => {
                ErrorKind::Internal
            }
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            CloneError::Name(e) => e.remedy(),
            CloneError::Registry(e) => e.remedy(),
            CloneError::LoadRegistry(e) | CloneError::SaveRegistry(e) => e.remedy(),
            CloneError::Git(e) => e.remedy(),
            CloneError::Config(e) => e.remedy(),
            CloneError::Token(e) => e.remedy(),
            CloneError::InvalidDeviceName(_)
            | CloneError::NotTokenRemote { .. }
            | CloneError::RollbackFailed { .. }
            | CloneError::TokenRollbackFailed { .. } => None,
        }
    }
}

impl Vault {
    /// Creates a vault with this device as its first recipient, and
    /// registers it. Returns the vault and this device's public key.
    ///
    /// In order, each step only once everything before it holds:
    ///
    /// 1. Refuse a registered name, then an invalid spec. Neither asks the
    ///    prompter: a failure knowable up front must not cost a human two
    ///    blind passphrase entries first.
    /// 2. Mint the id and create this device's identity under it, asking
    ///    `prompter` for a new passphrase (ADR-0006).
    /// 3. Create the vault, listing that identity first and the recovery
    ///    key second. If that fails (a target that isn't empty, say), the
    ///    identity is removed again: it sits under an id no vault carries,
    ///    and nothing would ever point at it.
    /// 4. Register the vault, recording this device's public key while
    ///    gage holds it without an unlock (ADR-0013). The registry is read
    ///    again for this, under its lock, so a vault registered during the
    ///    steps above is kept (ADR-0077). A failure here, the name having
    ///    been taken meanwhile included, removes the vault and the identity
    ///    again (ADR-0078).
    pub fn init(
        dirs: &Dirs,
        spec: &InitSpec,
        prompter: &dyn Prompter,
    ) -> Result<Initialized, InitError> {
        let global = config::load_or_default(&paths::global_config_file(dirs))
            .map_err(|e| InitError::LoadRegistry(Box::new(e)))?;
        if global.vaults.contains_key(&spec.name) {
            return Err(RegistryError::AlreadyRegistered(spec.name.clone()).into());
        }

        // Minted here, never taken from the caller: the identity file is
        // filed under it, so a fresh id is also what guarantees that file
        // is new, and that the rollback below can only ever remove a key
        // this call made.
        let mut create = CreateSpec {
            name: spec.name.clone(),
            id: VaultId::new(),
            path: spec.path.clone(),
            vault_type: spec.vault_type,
            method: spec.method.clone(),
            device: spec.device.clone(),
            recipients: spec.recipients.clone(),
            extra_recipients: spec
                .recovery_key
                .iter()
                .map(|pubkey| LabelledRecipient {
                    device: RECOVERY_DEVICE_LABEL.into(),
                    pubkey: pubkey.clone(),
                })
                .collect(),
            remote: spec.remote.clone(),
        };
        // The target directory is the one thing not checked here: create
        // checks it after the key exists, and the rollback covers it.
        create.validate_without_device_key(spec.key_kind)?;

        let pubkey = identityfile::create(
            dirs,
            &create.id,
            &create.name,
            &create.device,
            spec.key_kind,
            prompter,
        )?;
        after_identity_created(&create.id);
        // This device's key leads: create labels the first recipient with
        // the device name.
        create.recipients.insert(0, pubkey.clone());

        let prior = Prior::of(&create.path);
        let vault = match Vault::create(dirs, &create) {
            Ok(vault) => vault,
            Err(cause) => {
                return Err(
                    match identityfile::remove(dirs, &create.id, &create.device) {
                        Ok(()) => cause.into(),
                        Err(rollback) => InitError::RollbackFailed {
                            cause: Box::new(cause),
                            rollback: Box::new(rollback),
                        },
                    },
                );
            }
        };

        before_registering();
        let registered = config::update(dirs, |global| -> Result<(), InitError> {
            Ok(global.register(
                &spec.name,
                VaultEntry {
                    path: vault.path.clone(),
                    id: Some(vault.id.clone()),
                    vault_type: spec.vault_type,
                    device: spec.device.clone(),
                    pubkey: Some(pubkey.clone()),
                    method: spec.method.clone(),
                    git: GitMeta {
                        origin: spec.remote.clone(),
                    },
                },
            )?)
        });
        if let Err(cause) = registered {
            return Err(match undo_init(dirs, &create, prior) {
                Ok(()) => cause,
                Err(rollback) => InitError::RegistrationRollbackFailed {
                    cause: Box::new(cause),
                    rollback: Box::new(rollback),
                },
            });
        }
        Ok(Initialized { vault, pubkey })
    }

    /// Clones the vault at `spec.url` into `spec.path`, and registers it
    /// under `spec.name` for `spec.device`.
    ///
    /// Cloning grants no access: the registration records no public key,
    /// and [`Cloned::holds_identity`] says whether this device can read the
    /// vault yet. The method recorded is the vault's default, a suggestion
    /// for joining devices (ADR-0011).
    ///
    /// A clone that fails, or that turns out to hold a config this build
    /// can't use, is undone: a directory this call made is removed, and an
    /// empty one it was given is emptied again. A target that existed and
    /// wasn't empty is never touched (git refuses it). The registry is
    /// read again to register, under its lock, so a vault registered during
    /// the clone is kept (ADR-0077). A failure to register, the name having
    /// been taken meanwhile included, undoes the clone the same way
    /// (ADR-0078).
    pub fn clone_remote(dirs: &Dirs, spec: &CloneSpec) -> Result<Cloned, CloneError> {
        Vault::clone_remote_with_token(dirs, spec, None)
    }

    /// [`Vault::clone_remote`], cloning with `token` rather than the one
    /// stored for the host, and storing it for the new vault alone
    /// (ADR-0088). It is a separate argument so that [`CloneSpec`], which
    /// has a `Debug`, never holds it.
    ///
    /// A token for a remote that is never sent one is refused before
    /// anything is made. The token is stored in the same step that
    /// registers the clone; if that step fails, the token the vault id had
    /// before, if any, is put back. A refusal of the token by the host
    /// carries no remedy: logging in to the host wouldn't change it.
    pub fn clone_remote_with_token(
        dirs: &Dirs,
        spec: &CloneSpec,
        token: Option<&str>,
    ) -> Result<Cloned, CloneError> {
        check_name(&spec.name)?;
        if !devicename::valid(&spec.device) {
            return Err(CloneError::InvalidDeviceName(spec.device.clone()));
        }
        let global = config::load_or_default(&paths::global_config_file(dirs))
            .map_err(CloneError::LoadRegistry)?;
        if global.vaults.contains_key(&spec.name) {
            return Err(RegistryError::AlreadyRegistered(spec.name.clone()).into());
        }

        let candidate = match token {
            Some(token) => Some(
                remoteauth::unstored(&spec.url, token, TokenSource::Candidate)?.ok_or_else(
                    || CloneError::NotTokenRemote {
                        remote: remoteauth::redacted(&spec.url),
                    },
                )?,
            ),
            None => None,
        };

        let prior = Prior::of(&spec.path);
        let undo = |cause: CloneError| match roll_back(&spec.path, prior) {
            Ok(()) => cause,
            Err(rollback) => CloneError::RollbackFailed {
                cause: Box::new(cause),
                path: spec.path.clone(),
                rollback,
            },
        };
        gitrepo::clone_with(
            &spec.url,
            &spec.path,
            candidate.as_ref(),
            &RemoteOptions::new(dirs),
        )
        .map_err(|e| undo(e.into()))?;
        // Read before anything is registered: a format_version this build
        // doesn't know means it can't operate on the vault safely, and
        // registering it anyway would trade one clear failure now for a
        // confusing one on every later command.
        let file =
            vaultconfig::load(&super::config_path(&spec.path)).map_err(|e| undo(e.into()))?;

        before_registering();
        let mut replaced = None;
        let registered = config::update(dirs, |global| -> Result<(), CloneError> {
            global.register(
                &spec.name,
                VaultEntry {
                    path: spec.path.clone(),
                    id: Some(file.vault.id.clone()),
                    vault_type: file.vault.vault_type,
                    device: spec.device.clone(),
                    // A clone holds no identity, so there is no public key
                    // to record until `identity add` puts one here.
                    pubkey: None,
                    method: file.method.default.clone(),
                    git: GitMeta {
                        origin: Some(spec.url.clone()),
                    },
                },
            )?;
            // Under the registry's lock, which a removal of another
            // registration of this vault holds to delete its tokens; and
            // before the registration is saved, so a registered vault is
            // never without the token it was cloned with.
            if let (Some(candidate), Some(token)) = (&candidate, token) {
                replaced = Some(remoteauth::replace_for_vault(
                    dirs,
                    &file.vault.id,
                    candidate.host(),
                    token,
                )?);
            }
            Ok(())
        });
        if let Err(cause) = registered {
            let cause = undo(cause);
            return Err(match replaced.map(remoteauth::Replaced::undo) {
                None | Some(Ok(())) => cause,
                Some(Err(rollback)) => CloneError::TokenRollbackFailed {
                    cause: Box::new(cause),
                    rollback: Box::new(rollback),
                },
            });
        }

        // Whether an identity exists, not whether it opens: asking for a
        // passphrase during a clone only to report the unlock was pointless
        // would be backwards. A path that can't be built can't be checked,
        // and is left alone like an identity that exists.
        let holds_identity = paths::identity_file_path(dirs, &file.vault.id, &spec.device)
            .map_or(true, |path| path.exists());
        Ok(Cloned {
            vault: Vault::new(spec.name.clone(), spec.path.clone(), file.vault.id, dirs),
            holds_identity,
        })
    }
}

/// What was at the clone's target before it ran.
#[derive(Clone, Copy)]
enum Prior {
    Absent,
    EmptyDir,
    /// A file, a non-empty directory, or something unreadable: not ours.
    Other,
}

impl Prior {
    fn of(path: &Path) -> Prior {
        if !path.exists() {
            return Prior::Absent;
        }
        match std::fs::read_dir(path).map(|mut entries| entries.next().is_none()) {
            Ok(true) => Prior::EmptyDir,
            _ => Prior::Other,
        }
    }
}

/// Undoes a failed clone so a retry isn't blocked by a leftover: removes
/// the directory it made, or empties the empty one it was given.
fn roll_back(path: &Path, prior: Prior) -> std::io::Result<()> {
    match prior {
        Prior::Other => return Ok(()),
        Prior::Absent => {
            return match std::fs::remove_dir_all(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            };
        }
        Prior::EmptyDir => {}
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Undoes an `init` whose registration failed, which `config::update`
/// reports only when nothing was saved, so no registration names this
/// vault.
///
/// The vault goes first, and only if it still carries the id this call
/// minted: that is what makes it this call's to delete, as the fresh id
/// does for the identity (ADR-0078). The identity goes once the vault it
/// opens has.
fn undo_init(dirs: &Dirs, create: &CreateSpec, prior: Prior) -> Result<(), InitRollbackError> {
    let ours = vaultconfig::load(&super::config_path(&create.path))
        .is_ok_and(|file| file.vault.id == create.id);
    if ours {
        roll_back(&create.path, prior).map_err(|source| InitRollbackError::Vault {
            path: create.path.clone(),
            source,
        })?;
    }
    // Best effort, as recording it was: all it holds is a fingerprint,
    // under an id nothing will ever carry again.
    let _ = trustcache::remove(dirs, &create.id);
    identityfile::remove(dirs, &create.id, &create.device).map_err(InitRollbackError::Identity)
}

/// Called with the new id right after this device's identity is written:
/// the one moment a test can make the identity's directory unremovable
/// before the rollback runs. A no-op outside this crate's tests. There is
/// no `Vault` yet to carry it in its `TestSeams` (ADR-0056).
fn after_identity_created(id: &VaultId) {
    #[cfg(test)]
    hooks::AFTER_IDENTITY.with(|hook| {
        if let Some(hook) = &*hook.borrow() {
            hook(id);
        }
    });
    let _ = id;
}

/// Called just before a new vault is registered: the moment a test can play
/// another process registering one during the slow step. A no-op outside
/// this crate's tests, for the reason [`after_identity_created`] gives.
fn before_registering() {
    #[cfg(test)]
    hooks::BEFORE_REGISTERING.with(|hook| {
        if let Some(hook) = &*hook.borrow() {
            hook();
        }
    });
}

#[cfg(test)]
pub(crate) mod hooks {
    use std::cell::RefCell;

    use crate::storage::vaultconfig::VaultId;

    type Hook = Box<dyn Fn(&VaultId)>;

    thread_local! {
        // Per thread, so a hook set by one test never reaches another.
        pub(super) static AFTER_IDENTITY: RefCell<Option<Hook>> = RefCell::new(None);
        pub(super) static BEFORE_REGISTERING: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
    }

    /// Runs `hook` after each identity `Vault::init` writes on this thread,
    /// until the returned guard drops.
    pub(crate) fn after_identity_created(hook: impl Fn(&VaultId) + 'static) -> Guard {
        AFTER_IDENTITY.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        Guard
    }

    /// Runs `hook` before each registration `Vault::init` or
    /// `Vault::clone_remote` makes on this thread, until the returned guard
    /// drops.
    pub(crate) fn before_registering(hook: impl Fn() + 'static) -> Guard {
        BEFORE_REGISTERING.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        Guard
    }

    pub(crate) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            AFTER_IDENTITY.with(|h| *h.borrow_mut() = None);
            BEFORE_REGISTERING.with(|h| *h.borrow_mut() = None);
        }
    }
}
