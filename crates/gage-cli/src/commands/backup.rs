//! `gage vault backup` and `gage vault restore`: a vault's entries in one
//! passphrase-encrypted file, and an empty vault filled from one. The
//! library makes and reads the bytes; asking for the passphrase and
//! touching the file are here.
//!
//! Both need a terminal, and refuse everything they can before asking for
//! anything.

use std::path::PathBuf;

use clap::{Arg, ArgMatches};
use gage::storage::atomicfile;
use gage::vault::backup;
use gage::vault::{OpenedBackup, RestoreError};
use gage::{Prompter, Warning};
use zeroize::Zeroizing;

use super::entry::with_unlocked;
use super::outpath::{Output, check_out_path};
use super::{cwd, dirs, fail, load_global, open_registered, out};
use crate::Io;
use crate::error::CliError;
use crate::exitcode::ExitCode;

/// Tries at the backup passphrase: to choose one that matches when making a
/// backup, and to type the right one when restoring.
const MAX_ATTEMPTS: usize = 3;

/// A backup holds every secret, so only its owner reads it.
const BACKUP_FILE_MODE: u32 = 0o600;

const BACKUP_OUTPUT: Output = Output {
    noun: "backup",
    overwrite_with: "a backup",
};

pub const BACKUP_LONG_ABOUT: &str = "Write every entry of a vault to a passphrase-encrypted file.

The file holds the current entries only: no history, recipients, keys or
remote. Run `gage sync` first to include what other devices have written.

You choose the file's passphrase, at a terminal. It needs no device identity to
open, so the file is only as strong as that passphrase, and gage can't recover
it. Removing a recipient or rotating a key later doesn't change backups already
made.

It is a standard age file: `age -d` opens it without gage.";

pub const RESTORE_LONG_ABOUT: &str = "Fill an empty vault from a backup file.

Create the vault with `gage init` first. Every entry keeps its title,
description, value, fields and dates, and gets a new id. The restore is one
commit: if anything fails, the vault is left as it was.

Needs a terminal, to ask for the passphrase the backup was made with.";

pub fn backup_flags() -> Vec<Arg> {
    vec![
        Arg::new("out")
            .long("out")
            .value_name("FILE")
            .required(true)
            .help("new file to write the backup to (required)"),
    ]
}

pub fn restore_flags() -> Vec<Arg> {
    vec![
        Arg::new("in")
            .long("in")
            .value_name("FILE")
            .required(true)
            .help("backup file to restore from (required)"),
    ]
}

/// Both streams: the prompt goes to stderr and the answer comes from stdin.
fn require_terminal(io: &Io, what: &str) -> Result<(), CliError> {
    if io.stdin_is_terminal && io.stderr_is_terminal {
        return Ok(());
    }
    Err(fail(
        ExitCode::Usage,
        format!("{what} asks for the backup's passphrase, which needs a terminal"),
    ))
}

/// The vault `[NAME]` means, as `vault info` reads it.
fn target(matches: &ArgMatches, io: &Io) -> Result<(String, gage::Vault), CliError> {
    let (_, global) = load_global(io)?;
    let given = matches.get_one::<String>("name").map(String::as_str);
    let name = global.name_or_current(given)?.to_string();
    let vault = open_registered(&dirs(io)?, &name)?;
    Ok((name, vault))
}

pub fn backup(matches: &ArgMatches, io: &mut Io, prompter: &dyn Prompter) -> Result<(), CliError> {
    require_terminal(io, "vault backup")?;
    let given = matches
        .get_one::<String>("out")
        .expect("clap enforces --out");
    // Not "unset": an empty path would name the working directory.
    if given.is_empty() {
        return Err(fail(
            ExitCode::Usage,
            "--out needs a file name to write the backup to",
        ));
    }
    let dest = check_out_path(
        &PathBuf::from(given),
        &cwd()?,
        None,
        &dirs(io)?,
        &BACKUP_OUTPUT,
    )?;
    let (name, vault) = target(matches, io)?;
    let made = with_unlocked(&vault, prompter, |identity| {
        let _ = writeln!(
            io.stderr,
            "gage: the backup will hold every secret in {name:?}, and is only as strong as its\n\
             gage: passphrase. gage can't recover that passphrase."
        );
        let passphrase = new_passphrase(prompter)?;
        Ok(vault.backup(identity, &passphrase)?)
    })?;
    // Creates only: a file that appeared since the check is refused.
    atomicfile::write_new(&dest, &made.bytes, BACKUP_FILE_MODE)?;
    let n = made.entries;
    out(
        io,
        &[format!(
            "gage: backed up {n} {} of {name} to {}",
            noun(n),
            dest.display()
        )],
    );
    Ok(())
}

/// The new backup's passphrase, typed twice and not empty.
fn new_passphrase(prompter: &dyn Prompter) -> Result<Zeroizing<String>, CliError> {
    for attempt in 1..=MAX_ATTEMPTS {
        let first = prompter.value("backup passphrase")?;
        let problem = if first.is_empty() {
            "a backup's passphrase can't be empty"
        } else if *prompter.value("backup passphrase again")? != *first {
            "the passphrases don't match"
        } else {
            return Ok(first);
        };
        if attempt < MAX_ATTEMPTS {
            prompter.warn(&Warning::from(format!("{problem}; try again.")));
        }
    }
    Err(fail(
        ExitCode::LockedOrAuth,
        "no backup passphrase was chosen; nothing was written",
    ))
}

pub fn restore(matches: &ArgMatches, io: &mut Io, prompter: &dyn Prompter) -> Result<(), CliError> {
    require_terminal(io, "vault restore")?;
    let (name, vault) = target(matches, io)?;
    vault.check_restore()?;
    let from = matches.get_one::<String>("in").expect("clap enforces --in");
    let bytes = std::fs::read(cwd()?.join(from)).map_err(|e| {
        let code = if e.kind() == std::io::ErrorKind::NotFound {
            ExitCode::NotFound
        } else {
            ExitCode::Internal
        };
        fail(code, format!("reading {from}: {e}"))
    })?;
    // Opened before the vault is unlocked, so a bad file or passphrase
    // costs no unlock.
    let opened = open_backup(&bytes, prompter)?;
    let result = with_unlocked(&vault, prompter, |identity| {
        Ok(vault.restore(&opened, identity, prompter)?)
    })?;
    let n = result.restored.len();
    out(io, &[format!("gage: restored {n} {} into {name}", noun(n))]);
    Ok(())
}

/// Asks for the passphrase until it opens `bytes`. Only a wrong passphrase
/// is asked about again: nothing typed would fix a bad file.
fn open_backup(bytes: &[u8], prompter: &dyn Prompter) -> Result<OpenedBackup, CliError> {
    for attempt in 1..=MAX_ATTEMPTS {
        let passphrase = prompter.value("backup passphrase")?;
        match backup::open(bytes, &passphrase) {
            Ok(opened) => return Ok(opened),
            Err(e @ (RestoreError::WrongPassphrase | RestoreError::EmptyPassphrase)) => {
                if attempt < MAX_ATTEMPTS {
                    prompter.warn(&Warning::from(format!("{e}; try again.")));
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(RestoreError::WrongPassphrase.into())
}

fn noun(n: usize) -> &'static str {
    if n == 1 { "entry" } else { "entries" }
}
