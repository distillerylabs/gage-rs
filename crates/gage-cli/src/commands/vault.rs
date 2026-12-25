//! `gage vault list/info/remove/set-default/import`: list, inspect, forget,
//! or re-point vaults already registered, or fill a new one from an old one. See "Vault lifecycle" in the design
//! doc.

use clap::{Arg, ArgMatches};
use gage::Prompter;
use gage::Vault;
use gage::storage::config::{self, VaultEntry};
use gage::storage::identityfile;
use gage::sync::remoteauth;
use gage::trust::orphan::{self, KeepReason, OrphanCheck};
use gage::trust::trustcache;

use super::entry::with_unlocked;
use super::{arg, dirs, load_global, open_registered, out};
use crate::Io;
use crate::error::CliError;

/// Every registered name, sorted, the current one marked `*`.
pub fn list(io: &mut Io) -> Result<(), CliError> {
    let (_, global) = load_global(io)?;
    let lines: Vec<String> = global
        .vaults
        .keys()
        .map(|name| {
            let marker = if global.current.as_ref() == Some(name) {
                "* "
            } else {
                "  "
            };
            format!("{marker}{name}")
        })
        .collect();
    out(io, &lines);
    Ok(())
}

/// One vault's details, read from the vault itself through the resolver,
/// so a registration pointing at a different vault is refused here too
/// rather than described.
pub fn info(matches: &ArgMatches, io: &mut Io) -> Result<(), CliError> {
    let (_, global) = load_global(io)?;
    let given = matches.get_one::<String>("name").map(String::as_str);
    let name = global.name_or_current(given)?;
    let vault = Vault::from_registration(&dirs(io)?, name, global.entry(name)?)?;
    let info = vault.info()?;

    let mut lines = vec![
        format!("name: {name}"),
        format!("id: {}", info.id),
        format!("type: {}", info.vault_type),
        format!("method: {}", info.method),
        format!("recipients: {}", info.recipients),
        format!("format: {}", format_line(info.format_version)),
    ];
    if let Some(git) = info.git {
        lines.push(format!(
            "remote: {}",
            git.remote.as_deref().unwrap_or("(none)")
        ));
        lines.push(format!(
            "status: {}",
            if git.clean { "clean" } else { "dirty" }
        ));
    }
    out(io, &lines);
    Ok(())
}

/// Forgets the registration only: the vault's own files are never
/// touched. It reads nothing from the vault to do so, which is when it is
/// most needed: it works when the vault's files are gone.
///
/// This device's trust cache for the vault goes with it. Keeping it would
/// let a re-add silently inherit an approval of a list nobody looked at in
/// between, the one thing the cache exists to prevent; dropping it makes a
/// re-add a first use. It is keyed by the registration's own recorded id,
/// not a resolved vault, for the reason above. A registration with no id
/// has no cache to remove, and is no reason to fail: forgetting a
/// registration must always be possible.
///
/// The vault's own tokens go too (ADR-0088), unless another registration
/// has the same vault id and so uses them. Its host's token stays.
///
/// Last, and only after the registration is gone, the identity file: see
/// [`offer_orphaned_identity`]. Nothing about it can fail the command.
pub fn remove(matches: &ArgMatches, io: &mut Io, prompter: &dyn Prompter) -> Result<(), CliError> {
    let name = arg(matches, "name");
    let dirs = dirs(io)?;
    let entry = config::update(&dirs, |global| -> Result<_, CliError> {
        // Before unregistering, so a failure leaves something to retry.
        if let Some(id) = &global.entry(name)?.id
            && !global.another_has_id(name, id)
        {
            remoteauth::remove_for_vault(&dirs, id)?;
        }
        Ok(global.unregister(name)?)
    })?;
    if let Some(id) = &entry.id {
        trustcache::remove(&dirs, id)?;
    }
    offer_orphaned_identity(io, prompter, &dirs, name, &entry);
    Ok(())
}

/// Offers to delete this device's identity file for the vault just
/// forgotten, when the library finds the key in it is no longer a
/// recipient. The file is the only copy of a private key, so:
///
/// - it is asked about, naming the path, never deleted on a guess, and a
///   confirmation that fails (no terminal, end of input) is a no, so a
///   scripted `vault remove` keeps it by construction
/// - every case that is not an offer keeps it and says why on stderr, since
///   guessing wrong would strand the vault's ciphertext for good
fn offer_orphaned_identity(
    io: &mut Io,
    prompter: &dyn Prompter,
    dirs: &gage::storage::xdgpaths::Dirs,
    name: &str,
    entry: &VaultEntry,
) {
    let kept = |io: &mut Io, path: &std::path::Path, why: String| {
        let _ = writeln!(
            io.stderr,
            "gage: kept the local identity file for {name:?} ({}) \u{2014} {why}.",
            path.display()
        );
    };
    match orphan::assess(dirs, name, entry) {
        OrphanCheck::Nothing => {}
        OrphanCheck::Keep { path, reason } => {
            let why = match reason {
                KeepReason::NoPublicKeyRecorded { device } => format!(
                    "gage doesn't know which public key {device} holds here, so it can't tell whether the key is still a recipient. Delete the file yourself once you're sure it's safe"
                ),
                KeepReason::RegistrationDoesNotMatch { detail } => detail,
                KeepReason::RecipientsUnreadable { device, detail } => {
                    format!("could not confirm {device}'s key is no longer a recipient ({detail})")
                }
                KeepReason::StillARecipient { label } => format!(
                    "the key it holds is still listed as a recipient there (as {label:?}). Remove it as a recipient first (from another device, with `gage recipient remove {label} --reencrypt`) if you want the local identity file gone too"
                ),
            };
            kept(io, &path, why);
        }
        OrphanCheck::Offer { path, device } => {
            let confirmed = prompter
                .confirm(&format!(
                    "{device}'s key is no longer a recipient of {name:?}. Delete this device's identity file for it?\n  {}\nThis is the only copy of that private key, and deleting it cannot be undone.",
                    path.display()
                ))
                .unwrap_or(false);
            if !confirmed {
                return kept(io, &path, "not confirmed".to_string());
            }
            // assess offers only for a registration that records an id.
            let removed = match &entry.id {
                Some(id) => identityfile::remove(dirs, id, &entry.device),
                None => Ok(()),
            };
            if let Err(e) = removed {
                let _ = writeln!(
                    io.stderr,
                    "gage: could not remove the local identity file for {name:?}: {e}"
                );
            }
        }
    }
}

/// `vault info`'s format line: the version, and which kind of key it means
/// (ADR-0087). A classic vault points at the way off it.
fn format_line(version: i64) -> String {
    match version {
        3 => "3 (classic keys; see `gage vault import`)".to_string(),
        4 => "4 (post-quantum keys)".to_string(),
        // `info` validated the config, so this is a version this build
        // reads but doesn't name yet.
        other => other.to_string(),
    }
}

pub const IMPORT_LONG_ABOUT: &str =
    "Copy every entry of a classic-key vault into a new post-quantum one.

Moves a format 3 vault (classic keys) to format 4 (post-quantum keys). Create
the new vault with `gage init` first, then import into it while it is still
empty. Every entry keeps its title, description, value, fields and dates; its
history does not carry over. The import is one commit: if anything fails, the
new vault is left as it was.

The old vault is not changed. Once you have checked the new one, forget the
old one with `gage vault remove`. Anything already pushed under classic keys
stays as exposed as it was, so rotate the secrets that matter.";

pub fn import_flags() -> Vec<Arg> {
    vec![
        Arg::new("from")
            .long("from")
            .value_name("string")
            .required(true)
            .help("classic-key (format 3) vault to copy from (required)"),
        Arg::new("to")
            .long("to")
            .value_name("string")
            .help("empty post-quantum (format 4) vault to copy into (default: the current vault)"),
    ]
}

/// Opens both vaults and runs the library's version checks before either
/// is unlocked, so a wrong pair is refused before any passphrase is asked.
/// Both are then unlocked: the source to read, the destination to stamp
/// each entry with its MAC key (ADR-0065).
pub fn import(matches: &ArgMatches, io: &mut Io, prompter: &dyn Prompter) -> Result<(), CliError> {
    let (_, global) = load_global(io)?;
    let from = arg(matches, "from");
    let to = global.name_or_current(matches.get_one::<String>("to").map(String::as_str))?;
    let dirs = dirs(io)?;
    let source = open_registered(&dirs, from)?;
    let dest = open_registered(&dirs, to)?;
    dest.check_import_from(&source)?;
    let result = with_unlocked(&source, prompter, |source_identity| {
        with_unlocked(&dest, prompter, |identity| {
            Ok(dest.import_from(&source, source_identity, identity, prompter)?)
        })
    })?;
    let n = result.imported.len();
    let noun = if n == 1 { "entry" } else { "entries" };
    out(
        io,
        &[format!("gage: imported {n} {noun} from {from} into {to}")],
    );
    let _ = writeln!(
        io.stderr,
        "gage: {from:?} is unchanged. Once you have checked {to:?}, forget the old vault with `gage vault remove {from}`. Anything already pushed under its classic keys stays exposed, so rotate the secrets that matter (see \"Moving a vault to post-quantum keys\" in the vault docs)."
    );
    Ok(())
}

pub fn set_default(matches: &ArgMatches, io: &mut Io) -> Result<(), CliError> {
    config::update(&dirs(io)?, |global| -> Result<_, CliError> {
        Ok(global.set_default(arg(matches, "name"))?)
    })
}
