//! The golden version 1 backup (`tests/fixtures/backup-v1/`): it opens to
//! its expected contents, its plaintext is laid out as
//! `doc/format/backup-v1.md` says, and it has not changed.
//!
//! These tests are a format guard. A change that needs one of them edited
//! to pass takes a new version of the backup file, a new fixture and an ADR
//! (`doc/format/README.md`).

use std::collections::BTreeMap;

use age::secrecy::SecretString;

use crate::crypto::identity::Identity;
use crate::entry::Entry;
use crate::prompter::FakePrompter;
use crate::storage::{config, paths};
use crate::testsupport::backup_v1 as bx;
use crate::testsupport::format_v4 as fx;
use crate::vault::{Vault, backup};

fn golden() -> Vec<u8> {
    std::fs::read(bx::fixture_dir().join(bx::BACKUP_FILE)).unwrap()
}

/// The golden v4 vault, whose entries the backup holds, and an identity
/// that reads it.
fn golden_vault(i: &fx::Installed) -> (Vault, Identity) {
    let global = config::load(&paths::global_config_file(&i.dirs)).unwrap();
    let vault =
        Vault::from_registration(&i.dirs, fx::VAULT_NAME, &global.vaults[fx::VAULT_NAME]).unwrap();
    let identity = vault
        .unlock(&FakePrompter::new().with_passphrase(fx::PASSPHRASE))
        .unwrap();
    (vault, identity)
}

/// Every entry in `v`, by title.
fn contents(v: &Vault, identity: &Identity) -> BTreeMap<String, Entry> {
    v.entry_ids()
        .unwrap()
        .into_iter()
        .map(|id| v.read_entry(id, identity).unwrap())
        .map(|e| (e.title.clone(), e))
        .collect()
}

#[test]
fn backup_v1_opens_to_its_expected_contents() {
    let opened = backup::open(&golden(), bx::PASSPHRASE).unwrap();
    assert_eq!(opened.vault_name(), fx::VAULT_NAME);
    assert_eq!(opened.entry_count(), fx::ENTRIES.len());

    let i = fx::install();
    let (vault, identity) = golden_vault(&i);
    let source = contents(&vault, &identity);
    let got: BTreeMap<String, Entry> = opened
        .entries()
        .iter()
        .map(|e| (e.title.clone(), e.clone()))
        .collect();
    for want in fx::ENTRIES {
        let e = &got[want.title];
        assert_eq!(e.description, want.description);
        assert_eq!(e.value, want.value);
        let fields: Vec<(&str, &str)> = e
            .fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(fields, want.fields);
        assert_eq!(e.updated_by, fx::DEVICE);
        assert!(e.created.is_some() && e.updated.is_some());
    }
    assert_eq!(got[fx::RICH.title].extra, fx::rich_extra());
    assert_eq!(got, source, "dates included");
}

// Read without gage's own reader: `age` for the encryption, and the lines
// of the header as text.
#[test]
fn backup_v1_plaintext_is_the_specified_stream() {
    let id = age::scrypt::Identity::new(SecretString::from(bx::PASSPHRASE.to_string()));
    let text = String::from_utf8(age::decrypt(&id, &golden()).unwrap()).unwrap();
    let (header, entries) = text.split_once("---\n").unwrap();
    let lines: Vec<&str> = header.lines().collect();
    assert_eq!(lines.len(), 4, "{header}");
    assert_eq!(lines[0], "gage_backup: 1");
    let created = lines[1].strip_prefix("created: ").unwrap();
    assert_eq!(created.len(), "YYYY-MM-DDTHH:MM:SSZ".len());
    created.parse::<jiff::Timestamp>().unwrap();
    assert_eq!(lines[2], "vault: \"personal\"");
    assert_eq!(lines[3], "entries: 3");
    assert_eq!(entries.split("---\n").count(), 3);
    assert!(!text.contains("auth:"));
}

#[test]
fn backup_v1_restores_into_an_empty_vault() {
    let f = crate::trust::recipient::recipient_tests::Fixture::new();
    let opened = backup::open(&golden(), bx::PASSPHRASE).unwrap();
    f.vault
        .restore(&opened, &f.identity(), &FakePrompter::new())
        .unwrap();
    let i = fx::install();
    let (vault, identity) = golden_vault(&i);
    assert_eq!(
        contents(&f.vault, &f.identity()),
        contents(&vault, &identity)
    );
}

#[test]
fn backup_v1_fixture_is_byte_stable() {
    let dir = bx::fixture_dir();
    let want = std::fs::read_to_string(dir.join(fx::MANIFEST_FILE)).unwrap();
    assert_eq!(
        fx::manifest(&dir),
        want,
        "tests/fixtures/backup-v1 changed. It is never edited: a change to the backup file adds backup-v2/ beside it (doc/format/README.md)"
    );
}

/// Writes `tests/fixtures/backup-v1/backup.age` and `SHA256SUMS`, beside a
/// README written by hand. Run once, when the fixture is first made:
/// `cargo test -p gage-core write_backup_v1_fixture -- --ignored`. It
/// refuses to overwrite: a changed file is a new version, with a fixture of
/// its own.
#[test]
#[ignore = "writes the committed golden fixture; run by hand, once"]
fn write_backup_v1_fixture() {
    crate::testsupport::fast_scrypt();
    let dir = bx::fixture_dir();
    let out = dir.join(bx::BACKUP_FILE);
    assert!(
        !out.exists(),
        "{} exists; a fixture is never regenerated in place",
        out.display()
    );
    let i = fx::install();
    let (vault, identity) = golden_vault(&i);
    let made = vault.backup(&identity, bx::PASSPHRASE).unwrap();
    std::fs::write(&out, &made.bytes).unwrap();
    std::fs::write(dir.join(fx::MANIFEST_FILE), fx::manifest(&dir)).unwrap();
}
