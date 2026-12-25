//! How gage authenticates to a git remote, and the tokens it does that
//! with (ADR-0020, ADR-0015).
//!
//! The supported path is HTTPS with a token the user issued themselves,
//! held per *host* at `$GAGE_STATE/tokens/<host>`, mode 0600, or for one
//! vault at `$GAGE_STATE/vault-tokens/<vault-id>/<host>`, which that vault
//! uses instead of its host's (ADR-0088). SSH remotes are best-effort
//! through ssh-agent only: libssh2 never reads `~/.ssh/config`, so a
//! remote that depends on a host alias is refused with the real reason
//! instead of failing later as a confusing connection error.
//!
//! Nothing here touches the network. [`method`] decides what a fetch or
//! push will offer; `gitrepo` offers it through libgit2's `credentials`
//! callback, only to the host the token was stored for.

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::error::{ErrorKind, HasKind, Remedy};
use crate::storage::atomicfile::loose_mode;
use crate::storage::paths;
use crate::storage::vaultconfig::VaultId;
use crate::storage::xdgpaths::Dirs;
use crate::sync::syncerr::redact_userinfo;

/// The loosest mode a stored token may have, and the mode it is written
/// with.
const TOKEN_FILE_MODE: u32 = 0o600;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The host isn't a single safe path component.
    #[error(transparent)]
    Path(#[from] paths::Error),
    #[error("an empty token is not accepted")]
    EmptyToken,
    #[error("no token is stored for {host}")]
    NoToken { host: String },
    /// A stored token is readable by more than its owner. A token is a
    /// bearer credential, so a loosened mode is refused rather than used,
    /// the posture identity files take.
    #[error(
        "token file permissions are too permissive: {} is {mode:04o}, want 0600",
        path.display()
    )]
    InsecureToken {
        path: PathBuf,
        mode: u32,
        /// Which token to store again: the host's or one vault's own.
        /// Boxed only to keep the error small, since it rides inside
        /// every write's.
        remedy: Box<Remedy>,
    },
    #[error(transparent)]
    Write(#[from] crate::storage::atomicfile::Error),
    #[error("{op} {}: {source}", path.display())]
    Io {
        op: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot parse remote {url:?}: {reason}")]
    BadRemote { url: String, reason: String },
    /// A new remote spelled with credentials in its URL, which would be
    /// shown and stored in the clear (ADR-0074). `url` has them removed.
    #[error(
        "refusing a remote URL with credentials in it ({url:?}): remove them from the URL; gage stores a token per host instead"
    )]
    CredentialsInUrl { url: String },
    /// An SSH remote whose host only `~/.ssh/config` could resolve.
    #[error(
        "this remote depends on a ~/.ssh/config host alias, which gage does not read: {host:?} is not a resolvable host name (re-spelling the remote with the host's real name also works)"
    )]
    SshConfigAlias { host: String },
    /// An SSH remote on a build without SSH (iOS, Android; ADR-0062).
    #[error(
        "this build of gage has no SSH support, so it cannot use {remote:?}: use the repository's HTTPS URL instead"
    )]
    SshUnsupported { remote: String },
    /// An SSH remote, and no ssh-agent to authenticate through.
    #[error(
        "this remote is SSH-spelled and gage could not reach ssh-agent ({reason}). SSH support is best-effort"
    )]
    SshAgent { reason: String },
}

impl HasKind for Error {
    fn kind(&self) -> ErrorKind {
        match self {
            Error::Path(e) => e.kind(),
            Error::EmptyToken
            | Error::BadRemote { .. }
            | Error::CredentialsInUrl { .. }
            | Error::SshConfigAlias { .. }
            | Error::SshUnsupported { .. } => ErrorKind::Usage,
            Error::NoToken { .. } | Error::InsecureToken { .. } | Error::SshAgent { .. } => {
                ErrorKind::LockedOrAuth
            }
            Error::Write(_) | Error::Io { .. } => ErrorKind::Internal,
        }
    }

    fn remedy(&self) -> Option<Remedy> {
        match self {
            Error::InsecureToken { remedy, .. } => Some((**remedy).clone()),
            Error::SshConfigAlias { .. }
            | Error::SshAgent { .. }
            | Error::SshUnsupported { .. } => Some(Remedy::UseHttps),
            Error::Path(e) => e.remedy(),
            _ => None,
        }
    }
}

/// The vault a token is looked up for (ADR-0088).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultScope {
    /// What its tokens are keyed by.
    pub id: VaultId,
    /// Its local name, only to say which vault to log in to.
    pub name: String,
}

/// Stores `host`'s token at 0600, creating `$GAGE_STATE/tokens` if this is
/// the first one on this machine. Surrounding whitespace (a pasted
/// newline) is not part of a token.
pub fn save(dirs: &Dirs, host: &str, token: &str) -> Result<(), Error> {
    save_at(
        &paths::token_file_path(dirs, host)?,
        &paths::tokens_dir(dirs),
        token,
    )
}

/// Reads `host`'s token, refusing a file that others can read. On Windows
/// the mode isn't checked: Windows doesn't model those bits, and a file
/// there reads back as writable by everyone whatever its ACL, so enforcing
/// them would refuse every token for a property it can't express. That is
/// how gage's other 0600 checks treat Windows too.
pub fn load(dirs: &Dirs, host: &str) -> Result<Zeroizing<String>, Error> {
    let again = Remedy::AuthLoginAgain { host: host.into() };
    load_at(paths::token_file_path(dirs, host)?, host, again)
}

/// Forgets `host`'s token. Forgetting one that isn't there is not an
/// error: `gage auth logout` twice must not fail the second time.
pub fn remove(dirs: &Dirs, host: &str) -> Result<(), Error> {
    remove_at(paths::token_file_path(dirs, host)?)
}

/// Every host with a stored token, sorted: what `gage auth status` lists.
/// Vaults' own tokens are [`vault_tokens`].
pub fn hosts(dirs: &Dirs) -> Result<Vec<String>, Error> {
    let mut hosts = names_in(&paths::tokens_dir(dirs), std::fs::FileType::is_file)?;
    hosts.sort();
    Ok(hosts)
}

/// [`save`], for one vault only (ADR-0088). `host`'s own token, and every
/// other vault's, are left as they are.
pub fn save_for_vault(dirs: &Dirs, id: &VaultId, host: &str, token: &str) -> Result<(), Error> {
    save_at(
        &paths::vault_token_file_path(dirs, id, host)?,
        &paths::vault_tokens_dir(dirs, id),
        token,
    )
}

/// The token stored for `vault` itself on `host`, never the host's own:
/// [`method`] is what falls back. Checked as [`load`] checks.
pub fn load_for_vault(
    dirs: &Dirs,
    vault: &VaultScope,
    host: &str,
) -> Result<Zeroizing<String>, Error> {
    let path = paths::vault_token_file_path(dirs, &vault.id, host)?;
    let again = Remedy::AuthLoginVault {
        vault: vault.name.clone(),
        host: host.into(),
    };
    load_at(path, host, again)
}

/// Forgets a vault's own tokens, on every host, so one stored before its
/// remote moved isn't left behind. Having none is not an error.
pub fn remove_for_vault(dirs: &Dirs, id: &VaultId) -> Result<(), Error> {
    let path = paths::vault_tokens_dir(dirs, id);
    match std::fs::remove_dir_all(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::Io {
            op: "removing",
            path,
            source: e,
        }),
        _ => Ok(()),
    }
}

/// Every token stored for a vault, as its vault's id and its host, sorted.
/// A vault no longer registered may still be listed.
pub fn vault_tokens(dirs: &Dirs) -> Result<Vec<(VaultId, String)>, Error> {
    let mut found = Vec::new();
    for name in names_in(&paths::vault_tokens_root(dirs), std::fs::FileType::is_dir)? {
        let Ok(id) = VaultId::try_from(name) else {
            continue;
        };
        for host in names_in(
            &paths::vault_tokens_dir(dirs, &id),
            std::fs::FileType::is_file,
        )? {
            found.push((id.clone(), host));
        }
    }
    found.sort();
    Ok(found)
}

/// [`save_for_vault`], returning what puts back the token that was there:
/// for a clone, which stores its token before it is registered.
pub(crate) fn replace_for_vault(
    dirs: &Dirs,
    id: &VaultId,
    host: &str,
    token: &str,
) -> Result<Replaced, Error> {
    let path = paths::vault_token_file_path(dirs, id, host)?;
    let reading = |source| Error::Io {
        op: "reading",
        path: path.clone(),
        source,
    };
    // Kept as the file was, a loosened mode included: an undo must not make
    // a token others could read look as if none had.
    let previous = match std::fs::metadata(&path) {
        Ok(meta) => Some((
            Zeroizing::new(std::fs::read(&path).map_err(reading)?),
            loose_mode(&meta).unwrap_or(TOKEN_FILE_MODE),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(reading(e)),
    };
    save_for_vault(dirs, id, host, token)?;
    Ok(Replaced { path, previous })
}

/// A vault token [`replace_for_vault`] stored, and the file it replaced.
/// No `Debug`: it holds a token.
pub(crate) struct Replaced {
    path: PathBuf,
    previous: Option<(Zeroizing<Vec<u8>>, u32)>,
}

impl Replaced {
    /// Puts the earlier token back, or removes the new one if there was
    /// none.
    pub(crate) fn undo(self) -> Result<(), Error> {
        if let Some((data, mode)) = self.previous {
            return Ok(crate::storage::atomicfile::write(&self.path, &data, mode)?);
        }
        let dir = self.path.parent().map(Path::to_path_buf);
        remove_at(self.path)?;
        // Only tidying: it fails, rightly, when the vault has a token for
        // another host.
        if let Some(dir) = dir {
            let _ = std::fs::remove_dir(dir);
        }
        Ok(())
    }
}

fn save_at(path: &Path, dir: &Path, token: &str) -> Result<(), Error> {
    let token = token.trim();
    if token.is_empty() {
        return Err(Error::EmptyToken);
    }
    create_private_dir(dir).map_err(|source| Error::Io {
        op: "creating",
        path: dir.to_path_buf(),
        source,
    })?;
    Ok(crate::storage::atomicfile::write(
        path,
        token.as_bytes(),
        TOKEN_FILE_MODE,
    )?)
}

/// The token in `path`, stored for `host`. `if_loose` is what fixes a file
/// others can read.
fn load_at(path: PathBuf, host: &str, if_loose: Remedy) -> Result<Zeroizing<String>, Error> {
    let io = |op, source| Error::Io {
        op,
        path: path.clone(),
        source,
    };
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::NoToken {
                host: host.to_string(),
            });
        }
        Err(e) => return Err(io("reading", e)),
    };
    if let Some(mode) = loose_mode(&meta) {
        return Err(Error::InsecureToken {
            path,
            mode,
            remedy: Box::new(if_loose),
        });
    }
    let data = Zeroizing::new(std::fs::read(&path).map_err(|e| io("reading", e))?);
    let token = Zeroizing::new(String::from_utf8_lossy(&data).trim().to_string());
    if token.is_empty() {
        return Err(Error::NoToken {
            host: host.to_string(),
        });
    }
    Ok(token)
}

fn remove_at(path: PathBuf) -> Result<(), Error> {
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::Io {
            op: "removing",
            path,
            source: e,
        }),
        _ => Ok(()),
    }
}

/// The names in `dir` of the type `wanted` accepts, none if it doesn't
/// exist.
fn names_in(dir: &Path, wanted: fn(&std::fs::FileType) -> bool) -> Result<Vec<String>, Error> {
    let listing = |source| Error::Io {
        op: "listing",
        path: dir.to_path_buf(),
        source,
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(listing(e)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(listing)?;
        let is_wanted = entry.file_type().is_ok_and(|t| wanted(&t));
        let name = entry.file_name().to_string_lossy().into_owned();
        // atomicfile's temp files are dot-prefixed, as is anything a
        // human parks there; neither is a token.
        if is_wanted && !name.starts_with('.') {
            names.push(name);
        }
    }
    Ok(names)
}

/// How a remote URL is spelled.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Remote {
    /// A path, or a `file://` URL: no host.
    Local,
    /// `scheme://[user@]host[:port]/path`.
    Url {
        scheme: String,
        host: String,
        user: Option<String>,
    },
    /// scp-like `[user@]host:path`, which git treats as SSH.
    Scp { host: String, user: Option<String> },
}

fn parse(remote: &str) -> Result<Remote, Error> {
    let bad = |reason: &str| Error::BadRemote {
        url: redact_userinfo(remote),
        reason: reason.to_string(),
    };
    if remote.contains("://") {
        let url = url::Url::parse(remote).map_err(|e| bad(&e.to_string()))?;
        if url.scheme() == "file" {
            return Ok(Remote::Local);
        }
        let host = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| bad("it names no host"))?;
        return Ok(Remote::Url {
            scheme: url.scheme().to_string(),
            host: host.to_string(),
            user: (!url.username().is_empty()).then(|| url.username().to_string()),
        });
    }
    // git's own rule: a colon before any slash makes it scp-like, except a
    // single letter before it, which is a Windows drive (`C:\vaults\x`).
    if let Some(colon) = remote.find(':') {
        let before = &remote[..colon];
        let is_drive = before.len() == 1 && before.chars().all(|c| c.is_ascii_alphabetic());
        if !before.contains(['/', '\\']) && !is_drive {
            let (user, host) = match before.rsplit_once('@') {
                Some((user, host)) => (Some(user.to_string()), host),
                None => (None, before),
            };
            if host.is_empty() {
                return Err(bad("it names no host"));
            }
            return Ok(Remote::Scp {
                host: host.to_string(),
                user,
            });
        }
    }
    Ok(Remote::Local)
}

/// The host a remote URL names: the key its token is stored under. Both
/// remote spellings work: `https://github.com/u/r.git` and
/// `git@github.com:u/r.git`. A local path (what tests and a USB-drive
/// vault use) has no host and reports `""`. The port is not part of it.
pub fn host(remote: &str) -> Result<String, Error> {
    Ok(match parse(remote)? {
        Remote::Local => String::new(),
        Remote::Url { host, .. } | Remote::Scp { host, .. } => host,
    })
}

/// The host a remote would authenticate a *token* to, or `""` if it isn't
/// a token candidate: a local path has no host, an SSH remote uses
/// ssh-agent, and a cleartext `http://` remote is never sent one. Mirrors [`method`]'s dispatch without loading anything, so a
/// caller can decide to ask for a token before connecting (`gage init
/// --remote`).
pub fn token_host(remote: &str) -> Result<String, Error> {
    Ok(match parse(remote)? {
        Remote::Url { scheme, host, .. } if is_http(&scheme) && token_may_travel_to(remote) => host,
        _ => String::new(),
    })
}

fn is_http(scheme: &str) -> bool {
    scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
}

/// Whether `remote` may become a vault's remote: it parses, and it carries
/// no credentials (ADR-0074).
pub fn check_new_remote(remote: &str) -> Result<(), Error> {
    parse(remote)?;
    if carries_credentials(remote) {
        return Err(Error::CredentialsInUrl {
            url: redact_userinfo(remote),
        });
    }
    Ok(())
}

/// `remote` as it may be shown: without credentials, for a vault whose
/// remote was stored with them before they were refused. An SSH user
/// isn't one, and stays.
pub fn redacted(remote: &str) -> String {
    if carries_credentials(remote) || (remote.contains("://") && parse(remote).is_err()) {
        redact_userinfo(remote)
    } else {
        remote.to_string()
    }
}

/// A URL password, or any userinfo on HTTP(S), where a token works in the
/// username position too.
fn carries_credentials(remote: &str) -> bool {
    remote.contains("://")
        && url::Url::parse(remote).is_ok_and(|url| {
            url.password().is_some_and(|p| !p.is_empty())
                || (is_http(url.scheme()) && !url.username().is_empty())
        })
}

/// Whether a token may be sent to `url`: over HTTPS, or to this machine
/// (ADR-0075). What can't be parsed gets no token.
pub(crate) fn token_may_travel_to(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| match url.scheme() {
        "http" => is_loopback(&url),
        _ => true,
    })
}

fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Whose token a [`Method::Token`] offers, which is what a refusal of it
/// has to name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    /// The host's, shared by every vault on it without its own.
    Host,
    /// One vault's own; `name` is the vault's local name.
    Vault { name: String },
    /// Stored nowhere yet: a clone is trying it. Storing one for the host
    /// is no way past its refusal, so none is suggested.
    Candidate,
}

/// What a fetch or push offers a remote.
#[derive(Clone, PartialEq, Eq)]
pub enum Method {
    /// A local path: nothing to offer.
    Local,
    /// An HTTP(S) remote with no stored token: an anonymous attempt. A
    /// private remote refusing it produces the auth error with the
    /// `gage auth login` hint, which beats refusing to try.
    Anonymous { host: String },
    /// An HTTP(S) remote with a stored token, offered only to `host`.
    Token {
        host: String,
        token: Zeroizing<String>,
        source: TokenSource,
    },
    /// An SSH remote: a key from ssh-agent, as `user`.
    SshAgent { host: String, user: String },
}

impl std::fmt::Debug for Method {
    // Never the token: a Debug print must not be how it leaks.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Method::Local => f.write_str("Local"),
            Method::Anonymous { host } => write!(f, "Anonymous({host})"),
            Method::Token { host, source, .. } => {
                write!(f, "Token({host}, {source:?}, <redacted>)")
            }
            Method::SshAgent { host, user } => write!(f, "SshAgent({user}@{host})"),
        }
    }
}

impl Method {
    /// The host this method authenticates to, `""` for a local path.
    pub fn host(&self) -> &str {
        match self {
            Method::Local => "",
            Method::Anonymous { host }
            | Method::Token { host, .. }
            | Method::SshAgent { host, .. } => host,
        }
    }
}

/// Resolves what a fetch or push to `remote` offers, without connecting to
/// anything: a stored token over HTTP(S), ssh-agent over SSH, nothing for a
/// local path.
///
/// Over HTTP(S), `vault`'s own token for the host comes first, then the
/// host's, then an anonymous attempt. Only an absent or empty vault token
/// falls back: one that others can read is an error here, and one the host
/// refuses is an error from the host. The host's token is never sent in its
/// place (ADR-0088).
pub fn method(dirs: &Dirs, remote: &str, vault: Option<&VaultScope>) -> Result<Method, Error> {
    method_for(dirs, remote, vault, SSH_SUPPORTED)
}

/// `token` as the method that offers it to `remote` without storing it, or
/// `None` for a remote that is never sent one ([`token_host`]).
pub(crate) fn unstored(
    remote: &str,
    token: &str,
    source: TokenSource,
) -> Result<Option<Method>, Error> {
    let token = token.trim();
    if token.is_empty() {
        return Err(Error::EmptyToken);
    }
    let host = token_host(remote)?;
    Ok((!host.is_empty()).then(|| Method::Token {
        host,
        token: Zeroizing::new(token.to_string()),
        source,
    }))
}

/// Whether this build carries SSH. iOS and Android build git2 without its
/// `ssh` feature (ADR-0062), so an SSH remote is refused up front there.
const SSH_SUPPORTED: bool = !cfg!(any(target_os = "ios", target_os = "android"));

/// [`method`] with the target's SSH support passed in, so tests on any
/// host cover both answers.
fn method_for(
    dirs: &Dirs,
    remote: &str,
    vault: Option<&VaultScope>,
    ssh_supported: bool,
) -> Result<Method, Error> {
    let unsupported = || Error::SshUnsupported {
        remote: redacted(remote),
    };
    match parse(remote)? {
        Remote::Local => Ok(Method::Local),
        Remote::Url { scheme, .. } if scheme.eq_ignore_ascii_case("ssh") && !ssh_supported => {
            Err(unsupported())
        }
        Remote::Scp { .. } if !ssh_supported => Err(unsupported()),
        Remote::Url { scheme, host, user } if scheme.eq_ignore_ascii_case("ssh") => {
            ssh_method(host, user)
        }
        Remote::Scp { host, user } => ssh_method(host, user),
        Remote::Url { host, .. } => {
            if let Some(vault) = vault
                && let Some(token) = stored(load_for_vault(dirs, vault, &host))?
            {
                let source = TokenSource::Vault {
                    name: vault.name.clone(),
                };
                return Ok(Method::Token {
                    host,
                    token,
                    source,
                });
            }
            Ok(match stored(load(dirs, &host))? {
                Some(token) => Method::Token {
                    host,
                    token,
                    source: TokenSource::Host,
                },
                None => Method::Anonymous { host },
            })
        }
    }
}

/// Having no token as an answer rather than an error; every other failure
/// to read one stays a failure.
fn stored(loaded: Result<Zeroizing<String>, Error>) -> Result<Option<Zeroizing<String>>, Error> {
    match loaded {
        Ok(token) => Ok(Some(token)),
        Err(Error::NoToken { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

fn ssh_method(host: String, user: Option<String>) -> Result<Method, Error> {
    if is_ssh_config_alias(&host) {
        return Err(Error::SshConfigAlias { host });
    }
    agent_available()?;
    Ok(Method::SshAgent {
        host,
        user: user.unwrap_or_else(|| "git".into()),
    })
}

/// Whether ssh-agent can be asked at all, without asking it. On Unix that
/// is `SSH_AUTH_SOCK`; on Windows libssh2 finds the OpenSSH agent's pipe or
/// Pageant itself.
fn agent_available() -> Result<(), Error> {
    if cfg!(windows) {
        return Ok(());
    }
    match std::env::var_os("SSH_AUTH_SOCK") {
        Some(sock) if !sock.is_empty() => Ok(()),
        _ => Err(Error::SshAgent {
            reason: "SSH_AUTH_SOCK is not set".into(),
        }),
    }
}

/// Guesses whether an SSH host is a `~/.ssh/config` alias: it has no dot.
/// Every real git host is a fully qualified name (github.com,
/// git.example.internal); an alias is a bare word chosen for typing. A
/// shape check rather than a lookup: resolving would need DNS, and reading
/// `~/.ssh/config` would mean interpreting the file gage promises not to.
/// Being wrong costs a clear message on a remote that would have failed
/// anyway.
fn is_ssh_config_alias(host: &str) -> bool {
    !host.is_empty() && !host.contains('.')
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
#[path = "remoteauth_tests.rs"]
mod tests;
