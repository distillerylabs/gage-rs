//! `gage auth login|status|logout`: per-host tokens for HTTPS remotes
//! (ADR-0020). Under the git group because a token for a git host
//! means nothing to a different backing store. See "Git-specific
//! commands" and "Authentication" in the design doc.
//!
//! gage never issues a token: no OAuth device flow and no client id in the
//! binary. On GitHub a device-flow grant is scope-based and reaches every
//! private repository you own, which is broader than the fine-grained,
//! single-repository token `login` asks for.

use crate::exitcode::ExitCode;
use clap::{Arg, ArgMatches};
use gage::prompter::Warning;
use gage::storage::config::VaultEntry;
use gage::storage::vaultconfig::VaultId;
use gage::storage::xdgpaths::Dirs;
use gage::sync::remoteauth::{Method, TokenSource, VaultScope};
use gage::sync::remotecheck::{self, Access};
use gage::sync::{gitrepo, remoteauth};
use gage::{ErrorKind, HasKind, Vault};

use super::{Keys, dirs, fail, load_global, out};
use crate::Io;
use crate::error::CliError;

pub const LOGIN_LONG_ABOUT: &str = "Store a token for a git host.

gage never issues a token for you: create one on the host and paste it here.
Scope it as narrowly as the host allows — on GitHub, a fine-grained personal
access token limited to the vault's own repository, not a classic repo-scoped
one that reaches every repository you own.

If the current vault's remote is on that host, the token is tested there
first, without changing anything: a token the host refuses is not stored, and
one that can read but not push is stored with a warning.

A token stored this way is the host's, used by every vault on it that has
none of its own. With --vault NAME it is stored for that vault alone, and
tested against that vault's remote.";

/// The `--host` and `--vault` flags all three verbs share.
pub fn flags() -> Vec<Arg> {
    vec![
        Arg::new("host").long("host").value_name("host").help(
            "git host the token belongs to (default: the host of the current vault's origin)",
        ),
        Arg::new("vault")
            .long("vault")
            .value_name("NAME")
            .conflicts_with("host")
            .help("a vault's own token, which it uses instead of its host's"),
    ]
}

fn host_flag(matches: &ArgMatches) -> Option<&str> {
    matches.get_one::<String>("host").map(String::as_str)
}

fn vault_flag(matches: &ArgMatches) -> Option<&str> {
    matches.get_one::<String>("vault").map(String::as_str)
}

/// `--host` if given, else the host of the current vault's origin.
fn resolve_host(explicit: Option<&str>, io: &Io) -> Result<String, CliError> {
    if let Some(host) = explicit {
        return Ok(host.to_string());
    }
    let no_vault = || {
        fail(
            ExitCode::Usage,
            "no --host given and no current vault to take one from",
        )
    };
    let Found { name, origin, .. } = find_vault(io, None)?.ok_or_else(no_vault)?;
    let Some(origin) = origin else {
        return Err(fail(
            ExitCode::Usage,
            format!(
                "vault {name:?} has no remote, so there is no host to authenticate to; pass --host"
            ),
        ));
    };
    let host = remoteauth::host(&origin)?;
    if host.is_empty() {
        return Err(fail(
            ExitCode::Usage,
            format!(
                "the remote of vault {name:?} ({}) is a local path, which needs no token; pass --host to name one",
                remoteauth::redacted(&origin)
            ),
        ));
    }
    Ok(host)
}

/// A registered vault, and its origin if it has one.
struct Found {
    name: String,
    entry: VaultEntry,
    origin: Option<String>,
}

/// The vault `named`, or else the current one; `None` only with no name
/// and no current vault to use. The repository is the authority on what
/// origin is: the global config's record of it can lag a
/// `git remote set-url` run outside gage, so it is used only when the
/// repository can't be read.
fn find_vault(io: &Io, named: Option<&str>) -> Result<Option<Found>, CliError> {
    let lookup = || -> Result<(String, VaultEntry), CliError> {
        let (_, global) = load_global(io)?;
        let name = global.name_or_current(named)?;
        Ok((name.to_string(), global.entry(name)?.clone()))
    };
    let (name, entry) = match lookup() {
        Ok(found) => found,
        Err(e) if named.is_some() => return Err(e),
        Err(_) => return Ok(None),
    };
    let origin = match gitrepo::remote_url(&entry.path) {
        Ok(url) => url,
        Err(e) => match &entry.git.origin {
            Some(origin) => Some(origin.clone()),
            None => return Err(e.into()),
        },
    };
    Ok(Some(Found {
        name,
        entry,
        origin: origin.filter(|o| !o.is_empty()),
    }))
}

/// `--vault NAME`'s registration; an unknown name is the registry's error.
fn named_vault(io: &Io, name: &str) -> Result<Found, CliError> {
    Ok(find_vault(io, Some(name))?.expect("a named lookup fails rather than finding nothing"))
}

/// What a named vault's tokens are looked up by. Resolved through the
/// vault, so a registration that points at a different one is refused.
fn scope(dirs: &Dirs, found: &Found) -> Result<VaultScope, CliError> {
    let vault = Vault::from_registration(dirs, &found.name, &found.entry)?;
    Ok(VaultScope {
        id: vault.id,
        name: found.name.clone(),
    })
}

/// The host `origin` would be sent a token on, if it takes one at all.
fn token_host(origin: Option<&str>) -> Result<Option<String>, CliError> {
    let Some(origin) = origin else {
        return Ok(None);
    };
    let host = remoteauth::token_host(origin)?;
    Ok((!host.is_empty()).then_some(host))
}

/// Whether the vault `id` has its own token for `host`, usable or not: a
/// refused or loose one is still what the vault would use.
fn has_own_token(dirs: &Dirs, id: &VaultId, name: &str, host: &str) -> bool {
    let scope = VaultScope {
        id: id.clone(),
        name: name.to_string(),
    };
    !matches!(
        remoteauth::load_for_vault(dirs, &scope, host),
        Err(remoteauth::Error::NoToken { .. })
    )
}

/// Tests `token` against `origin` before it is stored (ADR-0080): what to
/// end the success line with, or the refusal. A token the host refuses is
/// not stored, so it can't replace a working one. A read-only token is
/// stored with a warning, and an unreachable host doesn't stop the login,
/// which is local.
fn check_token(
    dirs: &Dirs,
    keys: &Keys,
    host: &str,
    origin: &str,
    token: &str,
) -> Result<String, CliError> {
    let url = remoteauth::redacted(origin);
    let warn = |text: String| keys.prompter().warn(&Warning::from(text));
    match remotecheck::check_remote(dirs, origin, Some(token)) {
        Ok(Access::ReadWrite) => return Ok(format!("; it can read and push to {url}")),
        Ok(Access::ReadOnly) => warn(format!(
            "this token can read {url} but not push to it: writes, approvals and \
             enrolling a device there will be refused. Issue one with write access \
             to the repository's contents and log in again"
        )),
        Err(e) if e.kind() == ErrorKind::LockedOrAuth => {
            return Err(fail(
                ExitCode::LockedOrAuth,
                format!(
                    "{host} refused this token for {url}, so it was not stored ({e}); \
                     check that it is current and scoped to that repository"
                ),
            ));
        }
        Err(e) if e.kind() == ErrorKind::Unreachable => warn(format!(
            "could not reach {url} to check the token, so it is stored unchecked ({e})"
        )),
        Err(e) => warn(format!(
            "the token could not be checked, so it is stored unchecked ({e})"
        )),
    }
    Ok(String::new())
}

fn ask_token(keys: &Keys, title: &str) -> Result<zeroize::Zeroizing<String>, CliError> {
    let token = keys
        .prompter()
        .value(title)
        .map_err(|e| fail(ExitCode::LockedOrAuth, e))?;
    if token.trim().is_empty() {
        return Err(remoteauth::Error::EmptyToken.into());
    }
    Ok(token)
}

/// Prompts for the token, never takes it as an argument: one on a command
/// line would land in shell history and the session's history file. The
/// prompter masks it the way it masks a secret value.
///
/// The host's token is tested against the current vault's origin when that
/// is on `host`, unless the vault has its own token there and so would
/// never send this one.
pub fn login(matches: &ArgMatches, io: &mut Io, keys: &Keys) -> Result<(), CliError> {
    if let Some(name) = vault_flag(matches) {
        return login_vault(name, io, keys);
    }
    let host = resolve_host(host_flag(matches), io)?;
    let token = ask_token(keys, &format!("token for {host}"))?;
    let dirs = dirs(io)?;
    let current = find_vault(io, None).ok().flatten();
    let note = match current {
        Some(Found {
            name,
            entry,
            origin: Some(origin),
        }) => {
            if !remoteauth::host(&origin).is_ok_and(|h| h.eq_ignore_ascii_case(&host)) {
                "; the current vault's remote is elsewhere, so it was not checked".to_string()
            } else if let Some(id) = &entry.id
                && let Some(own_host) = token_host(Some(&origin))?
                && has_own_token(&dirs, id, &name, &own_host)
            {
                format!(
                    "; vault {name:?} has its own token and won't use this one, so it was not \
                     checked (to replace the vault's, run `gage auth login --vault {name}`)"
                )
            } else {
                check_token(&dirs, keys, &host, &origin, &token)?
            }
        }
        _ => "; there is no current vault's remote to check it against".to_string(),
    };
    remoteauth::save(&dirs, &host, &token)?;
    out(io, &[format!("gage: stored a token for {host}{note}")]);
    Ok(())
}

/// [`login`] for one vault's own token (ADR-0088).
fn login_vault(name: &str, io: &mut Io, keys: &Keys) -> Result<(), CliError> {
    let found = named_vault(io, name)?;
    let Some(origin) = found.origin.as_deref() else {
        return Err(fail(
            ExitCode::Usage,
            format!("vault {name:?} has no remote, so there is nothing to store a token for"),
        ));
    };
    let Some(host) = token_host(Some(origin))? else {
        return Err(fail(
            ExitCode::Usage,
            format!(
                "the remote of vault {name:?} ({}) takes no token: gage offers one only to an https:// remote",
                remoteauth::redacted(origin)
            ),
        ));
    };
    let dirs = dirs(io)?;
    let scope = scope(&dirs, &found)?;
    let token = ask_token(keys, &format!("token for vault {name:?} on {host}"))?;
    let note = check_token(&dirs, keys, &host, origin, &token)?;
    remoteauth::save_for_vault(&dirs, &scope.id, &host, &token)?;
    out(
        io,
        &[format!(
            "gage: stored a token for vault {name:?} on {host}{note}"
        )],
    );
    Ok(())
}

/// Which hosts and vaults have a token. No network: whether a token still
/// works is answered by the next fetch or push, in terms of what the human
/// wanted.
pub fn status(matches: &ArgMatches, io: &mut Io) -> Result<(), CliError> {
    if let Some(name) = vault_flag(matches) {
        return report_vault(name, io);
    }
    if let Some(host) = host_flag(matches) {
        return report(host, io);
    }
    let dirs = dirs(io)?;
    let hosts = remoteauth::hosts(&dirs)?;
    let mut lines: Vec<String> = hosts.iter().map(|h| format!("{h}  configured")).collect();
    lines.extend(vault_lines(io, &dirs)?);
    if lines.is_empty() {
        // The current vault's host makes the no-token case actionable
        // instead of blank.
        if let Ok(host) = resolve_host(None, io) {
            return report(&host, io);
        }
        out(io, &["gage: no tokens are stored on this machine".into()]);
        return Ok(());
    }
    out(io, &lines);
    Ok(())
}

/// One line per vault token, sorted by the vault's name, or by its id when
/// no vault is registered with it.
fn vault_lines(io: &Io, dirs: &Dirs) -> Result<Vec<String>, CliError> {
    let tokens = remoteauth::vault_tokens(dirs)?;
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let (_, global) = load_global(io)?;
    let mut rows = Vec::new();
    for (id, host) in tokens {
        let names: Vec<&String> = global
            .vaults
            .iter()
            .filter(|(_, entry)| entry.id.as_ref() == Some(&id))
            .map(|(name, _)| name)
            .collect();
        if names.is_empty() {
            rows.push((id.as_str().to_string(), host.clone(), " (not registered)"));
        }
        for name in names {
            rows.push((name.clone(), host.clone(), ""));
        }
    }
    rows.sort();
    Ok(rows
        .into_iter()
        .map(|(vault, host, note)| format!("vault {vault}  {host}  configured{note}"))
        .collect())
}

/// One host's state; never the token, only whether there is one.
fn report(host: &str, io: &mut Io) -> Result<(), CliError> {
    let line = match remoteauth::load(&dirs(io)?, host) {
        Ok(_) => format!("{host}  configured"),
        Err(_) => format!("{host}  no token (run `gage auth login --host {host}`)"),
    };
    out(io, &[line]);
    Ok(())
}

/// Which token a sync of the vault would send: the library's own answer, so
/// a token it would refuse to use is reported as that.
fn report_vault(name: &str, io: &mut Io) -> Result<(), CliError> {
    let found = named_vault(io, name)?;
    let line = match (&found.origin, token_host(found.origin.as_deref())?) {
        (Some(origin), Some(host)) => {
            let dirs = dirs(io)?;
            let scope = scope(&dirs, &found)?;
            match remoteauth::method(&dirs, origin, Some(&scope))? {
                Method::Token {
                    source: TokenSource::Vault { .. },
                    ..
                } => format!("{name}  uses its own token for {host}"),
                Method::Token { .. } => format!("{name}  uses the host's token for {host}"),
                _ => format!("{name}  no token for {host} (run `gage auth login --vault {name}`)"),
            }
        }
        _ => format!("{name}  has no remote that takes a token"),
    };
    out(io, &[line]);
    Ok(())
}

pub fn logout(matches: &ArgMatches, io: &mut Io) -> Result<(), CliError> {
    if let Some(name) = vault_flag(matches) {
        return logout_vault(name, io);
    }
    let host = resolve_host(host_flag(matches), io)?;
    remoteauth::remove(&dirs(io)?, &host)?;
    out(io, &[format!("gage: forgot the token for {host}")]);
    Ok(())
}

/// Forgets the vault's tokens on every host, so changing its remote can't
/// leave one behind unseen. It needs no more of the vault than its id, so
/// it works when the vault's files are gone or its remote can't be read.
fn logout_vault(name: &str, io: &mut Io) -> Result<(), CliError> {
    let (_, global) = load_global(io)?;
    let entry = global.entry(name)?;
    let dirs = dirs(io)?;
    let id = match &entry.id {
        Some(id) => id.clone(),
        None => Vault::from_registration(&dirs, name, entry)?.id,
    };
    remoteauth::remove_for_vault(&dirs, &id)?;
    let origin = find_vault(io, Some(name))
        .ok()
        .flatten()
        .and_then(|found| found.origin);
    let now = match token_host(origin.as_deref()).ok().flatten() {
        None => String::new(),
        Some(host) => match remoteauth::load(&dirs, &host) {
            Err(remoteauth::Error::NoToken { .. }) => {
                format!("; it now has no token for {host}")
            }
            _ => format!("; it now uses the host's token for {host}"),
        },
    };
    out(
        io,
        &[format!("gage: forgot the token for vault {name:?}{now}")],
    );
    Ok(())
}
