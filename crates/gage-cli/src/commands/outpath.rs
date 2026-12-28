//! Refusing an `--out` destination before anything rides on it: one that
//! exists, can't be written, or is somewhere gage deletes (ADR-0028,
//! ADR-0051). Shared by `--recovery-key-out` and `vault backup`.

use std::path::{Component, Path, PathBuf};

use crate::error::CliError;
use crate::exitcode::ExitCode;
use gage::storage::xdgpaths::Dirs;

use super::fail;

/// What is being written, as the refusals name it.
pub(crate) struct Output {
    /// "which would delete the {noun}".
    pub(crate) noun: &'static str,
    /// "refusing to overwrite it with {overwrite_with}".
    pub(crate) overwrite_with: &'static str,
}

/// Refuses an output path `what` couldn't be written to, or shouldn't
/// be, and returns it absolute (against `cwd`), which is where the write
/// must then go. Runs before anything is created, so a destination that
/// fails is found while there is still nothing riding on it.
///
/// `new_vault` is a vault being created, which doesn't exist yet and so
/// can't be found the way an existing one is.
pub(crate) fn check_out_path(
    path: &Path,
    cwd: &Path,
    new_vault: Option<&Path>,
    dirs: &Dirs,
    what: &Output,
) -> Result<PathBuf, CliError> {
    let dest = absolute(cwd, path);
    let shown = path.display();

    // First: the only check that holds when nothing on the path exists
    // yet, as for the vault being created, where "cannot write" below
    // would answer instead and say nothing useful.
    let new_vault = new_vault.map(|v| absolute(cwd, v));
    check_not_gages(&dest, &shown.to_string(), new_vault.as_deref(), dirs, what)?;

    match std::fs::symlink_metadata(&dest) {
        // A dangling symlink exists too: writing through it would land
        // the key wherever it points.
        Ok(_) => {
            return Err(fail(
                ExitCode::Usage,
                format!(
                    "{shown} already exists; refusing to overwrite it with {}",
                    what.overwrite_with
                ),
            ));
        }
        // Through a regular file a path doesn't exist either; the parent
        // check below says why in words.
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(e) => return Err(CliError::internal(anyhow::anyhow!("checking {shown}: {e}"))),
    }

    let parent = dest.parent().unwrap_or(&dest);
    match std::fs::metadata(parent) {
        Err(e) => return Err(fail(ExitCode::Usage, format!("cannot write {shown}: {e}"))),
        Ok(meta) if !meta.is_dir() => {
            return Err(fail(
                ExitCode::Usage,
                format!(
                    "cannot write {shown}: {} is not a directory",
                    parent.display()
                ),
            ));
        }
        Ok(_) => {}
    }

    // Stat says nothing about a read-only or full directory. Creating a
    // file is the only proof short of writing the real one, by which time
    // the vault exists and the key being lost is its recipient.
    tempfile::Builder::new()
        .prefix(".gage-write-probe-")
        .tempfile_in(parent)
        .map_err(|e| fail(ExitCode::Usage, format!("cannot write {shown}: {e}")))?;
    Ok(dest)
}

/// Refuses a destination gage manages, because gage deletes those.
///
/// Inside a vault is the sharp one: the next write after an interrupted
/// one resets the working tree, which removes untracked files, so the
/// user's only copy of the file would go under a message about
/// discarding an interrupted write. The data dir is the blunt one: it is
/// gage's to rewrite, and `reset-local-state` deletes all of it
/// (ADR-0051). Both are refused rather than warned about.
fn check_not_gages(
    dest: &Path,
    shown: &str,
    new_vault: Option<&Path>,
    dirs: &Dirs,
    what: &Output,
) -> Result<(), CliError> {
    let noun = what.noun;
    let reset = format!(
        "gage resets a vault's working tree after an\n\
         gage: interrupted write, which would delete the {noun}. Write it outside any vault."
    );
    if new_vault.is_some_and(|vault| path_is_inside(dest, vault)) {
        return Err(fail(
            ExitCode::Usage,
            format!("{shown} is inside the vault being created; {reset}"),
        ));
    }
    // Any other vault, found the way a vault is recognisable from outside,
    // so unregistered ones too. From the resolved path, so a `..` or a
    // symlink can't walk the check past a vault the write would land in.
    let resolved = resolve_existing(dest);
    for dir in resolved.ancestors().skip(1) {
        if dir.join(".gage").join("config.toml").exists() {
            return Err(fail(
                ExitCode::Usage,
                format!("{shown} is inside the vault at {}; {reset}", dir.display()),
            ));
        }
    }
    if path_is_inside(dest, &dirs.data) {
        return Err(fail(
            ExitCode::Usage,
            format!(
                "{shown} is inside {}, which gage manages and rewrites; a {noun} there is not safely\n\
                 gage: stored. Write it outside gage's own directories.",
                dirs.data.display()
            ),
        ));
    }
    Ok(())
}

/// Whether `path` is `root` or beneath it, compared component by
/// component after symlinks are resolved as far as each path exists: on
/// macOS `/var` is `/private/var`, so comparing the paths as given would
/// quietly answer no. Both paths are expected absolute. An empty root
/// contains nothing.
pub(crate) fn path_is_inside(path: &Path, root: &Path) -> bool {
    if root.as_os_str().is_empty() {
        return false;
    }
    resolve_existing(path).starts_with(resolve_existing(root))
}

/// `path` against `cwd` when relative, with `.` and `..` folded away
/// lexically. Without that, an ancestor walk from a
/// bare `recovery.key` never reaches the directories it is really in.
fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                // At the root, `..` is the root.
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Resolves symlinks in the deepest existing ancestor of `path` and
/// reattaches the rest, so a file not yet created still compares against
/// a resolved root. `path` is returned as is if
/// no ancestor resolves.
fn resolve_existing(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut dir = path;
    loop {
        if let Ok(resolved) = std::fs::canonicalize(dir) {
            return rest.iter().rev().fold(resolved, |p, c| p.join(c));
        }
        match (dir.parent(), dir.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                dir = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}
