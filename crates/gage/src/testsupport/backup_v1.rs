//! The golden version 1 backup under `tests/fixtures/backup-v1/`. See
//! `doc/format/backup-v1.md` for the file's format and the fixture's README
//! for how it was made. It holds the golden v4 vault's entries, whose
//! expected contents are `format_v4`'s.

use std::path::{Path, PathBuf};

/// The backup itself, inside [`fixture_dir`].
pub const BACKUP_FILE: &str = "backup.age";

/// What the backup is encrypted with. Public.
pub const PASSPHRASE: &str = "backup-v1 fixture passphrase";

/// `tests/fixtures/backup-v1/`.
pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("backup-v1")
}
