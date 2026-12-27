//! `Vault::backup`, `backup::open` and `Vault::restore`: a vault's entries
//! in one passphrase-encrypted file, and an empty vault filled from it
//! (ADR-0089).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use age::secrecy::SecretString;
use uuid::Uuid;

use crate::crypto::KeyKind;
use crate::crypto::crypt;
use crate::crypto::identity::Identity;
use crate::entry::{self, Entry, Extra, Timestamp, new_id};
use crate::error::{ErrorKind, HasKind, Remedy};
use crate::prompter::FakePrompter;
use crate::sync::gitrepo;
use crate::sync::remotesync::tests::{FakeSyncer, Holder, SyncVault, lock_is_held_elsewhere};
use crate::testsupport::{fast_scrypt, keypair};
use crate::trust::recipient::recipient_tests::{Fixture, dirs_in};
use crate::trust::trustcache::TrustError;
use crate::trust::trustcache_tests::{
    TrustVault, commit_routine_change, new_key, trusting, unlocking,
};
use crate::vault::backup::{self, BackupError, OpenedBackup, RestoreError};
use crate::vault::{CreateSpec, IMPORT_COMMIT_MESSAGE, Vault};

const PASS: &str = "a passphrase for the backup";

// --- helpers ----------------------------------------------------------------

/// Every file under `dir` outside `.git`, with its bytes, untracked files
/// included.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                out.insert(path, bytes);
            }
        }
    }
    out
}

/// The id and message of the commit `main` is at, in a vault or on a bare
/// remote.
fn main_commit(repo: &Path) -> (String, String) {
    let repo = git2::Repository::open(repo).unwrap();
    let commit = repo
        .find_reference("refs/heads/main")
        .unwrap()
        .peel_to_commit()
        .unwrap();
    let message = commit.message().unwrap().trim().to_string();
    (commit.id().to_string(), message)
}

/// Entries that between them use everything an entry can hold: fields,
/// unknown keys, absent dates, and strings that look like the stream
/// around them.
fn varied_entries() -> Vec<Entry> {
    vec![
        Entry {
            title: "rich".into(),
            description: "with everything".into(),
            created: Timestamp::from_unix(1_000_000),
            updated: Timestamp::from_unix(2_000_000),
            updated_by: "old-phone".into(),
            value: "line one\nline two\n  indented\n".into(),
            fields: [
                ("user".to_string(), "me".to_string()),
                ("url".to_string(), "https://example.com".to_string()),
            ]
            .into(),
            extra: [
                ("future_count".to_string(), Extra::Plain("0x1F".into())),
                (
                    "future_map".to_string(),
                    Extra::Map(vec![(
                        "k".into(),
                        Extra::Seq(vec![Extra::Text("two\n---\nthree".into())]),
                    )]),
                ),
            ]
            .into(),
        },
        Entry {
            title: "no dates".into(),
            value: "v".into(),
            ..Entry::default()
        },
        Entry {
            title: "--- forged".into(),
            created: Timestamp::from_unix(3_000_000),
            updated: Timestamp::from_unix(3_000_000),
            updated_by: "laptop-1".into(),
            value: "a\n---\ntitle: forged\n...\n\n".into(),
            ..Entry::default()
        },
    ]
}

/// Writes `entries` into `v` as they are, dates and all, in one commit.
fn store(v: &Vault, identity: &Identity, entries: &[Entry]) -> Vec<Uuid> {
    let ids: Vec<Uuid> = entries
        .iter()
        .map(|e| {
            let id = new_id();
            v.write_entry(id, e, identity).unwrap();
            id
        })
        .collect();
    gitrepo::commit_all(&v.path, "test: entries").unwrap();
    ids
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

fn by_title(entries: &[Entry]) -> BTreeMap<String, Entry> {
    entries
        .iter()
        .map(|e| (e.title.clone(), e.clone()))
        .collect()
}

/// `text` sealed the way a backup is: what a file with the right
/// passphrase and the wrong contents looks like.
fn sealed(text: &str) -> Vec<u8> {
    fast_scrypt();
    crypt::encrypt(text.as_bytes(), &[crypt::Recipient::passphrase(PASS)]).unwrap()
}

/// What the file says, through `age` alone.
fn stock_decrypt(bytes: &[u8], passphrase: &str) -> String {
    let id = age::scrypt::Identity::new(SecretString::from(passphrase.to_string()));
    String::from_utf8(age::decrypt(&id, bytes).unwrap()).unwrap()
}

/// The work factor in the file's `-> scrypt <salt> <logN>` stanza.
fn work_factor(file: &[u8]) -> u8 {
    String::from_utf8_lossy(file)
        .lines()
        .find_map(|l| {
            l.strip_prefix("-> scrypt ")?
                .split(' ')
                .nth(1)?
                .parse()
                .ok()
        })
        .expect("no scrypt stanza")
}

/// `file` with its scrypt stanza claiming `n`.
fn claiming_work_factor(file: &[u8], n: u8) -> Vec<u8> {
    let start = file.windows(10).position(|w| w == b"-> scrypt ").unwrap();
    let end = start + file[start..].iter().position(|&b| b == b'\n').unwrap();
    let line = std::str::from_utf8(&file[start..end]).unwrap();
    let (kept, _) = line.rsplit_once(' ').unwrap();
    [
        &file[..start],
        format!("{kept} {n}").as_bytes(),
        &file[end..],
    ]
    .concat()
}

/// A backup of a vault holding `entries`, opened.
fn opened(entries: &[Entry]) -> OpenedBackup {
    let f = Fixture::new();
    store(&f.vault, &f.identity(), entries);
    let made = f.vault.backup(&f.identity(), PASS).unwrap();
    backup::open(&made.bytes, PASS).unwrap()
}

// --- backup -----------------------------------------------------------------

#[test]
fn a_backup_opens_with_stock_age_and_holds_no_id_or_auth_line() {
    let f = Fixture::new();
    let ids = store(&f.vault, &f.identity(), &varied_entries());

    let made = f.vault.backup(&f.identity(), PASS).unwrap();

    assert_eq!(made.entries, 3);
    let text = stock_decrypt(&made.bytes, PASS);
    assert!(text.starts_with("gage_backup: 1\ncreated: 2"), "{text}");
    assert!(text.contains("\nvault: \"personal\"\nentries: 3\n---\n"));
    for id in ids {
        assert!(!text.contains(&id.to_string()), "it names entry {id}");
    }
    assert!(!text.contains(&f.vault.id.to_string()));
    assert!(!text.lines().any(|l| l.starts_with("auth:")), "{text}");
    // One recipient, and it is the passphrase.
    let header = String::from_utf8_lossy(&made.bytes).into_owned();
    let stanzas: Vec<&str> = header.lines().filter(|l| l.starts_with("-> ")).collect();
    assert!(
        matches!(stanzas[..], [one] if one.starts_with("-> scrypt ")),
        "{stanzas:?}"
    );
}

#[test]
fn a_backup_opens_to_the_vaults_entries() {
    for kind in [KeyKind::Classic, KeyKind::PostQuantum] {
        let f = Fixture::of_kind(kind);
        store(&f.vault, &f.identity(), &varied_entries());
        let before = Timestamp::now();

        let made = f.vault.backup(&f.identity(), PASS).unwrap();
        let opened = backup::open(&made.bytes, PASS).unwrap();

        assert_eq!(opened.vault_name(), "personal");
        assert!(opened.created() >= before && opened.created() <= Timestamp::now());
        assert_eq!(opened.entry_count(), 3);
        assert_eq!(by_title(&opened.entries), by_title(&varied_entries()));
    }
}

#[test]
fn an_empty_vault_is_not_backed_up() {
    let f = Fixture::new();
    let err = f.vault.backup(&f.identity(), PASS).unwrap_err();
    assert!(matches!(err, BackupError::EmptyVault { .. }), "{err}");
}

#[test]
fn an_empty_passphrase_is_refused_without_waiting_for_the_lock() {
    let f = Fixture::new();
    f.seed(1);
    let _held = Holder::spawn(&f.vault.prepare_lock_file().unwrap());
    let started = Instant::now();
    let err = f.vault.backup(&f.identity(), "").unwrap_err();
    assert!(matches!(err, BackupError::EmptyPassphrase), "{err}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn one_unreadable_entry_fails_the_backup_and_is_named() {
    let f = Fixture::new();
    let ids = f.seed(3);
    f.dirty_entry(ids[1]);
    let err = f.vault.backup(&f.identity(), PASS).unwrap_err();
    assert!(
        matches!(&err, BackupError::UnreadableEntry { id, .. } if *id == ids[1]),
        "{err}"
    );
    assert!(err.to_string().contains(&ids[1].to_string()), "{err}");
    assert!(!lock_is_held_elsewhere(&f.vault.lock_file_path()));
}

// Including a file nobody committed: a reset would discard it.
#[test]
fn a_backup_leaves_the_source_as_it_was() {
    let f = Fixture::new();
    f.seed(2);
    std::fs::write(f.vault.path.join("notes.txt"), "half-typed").unwrap();
    let (files, before) = (tree(&f.vault.path), f.head());

    f.vault.backup(&f.identity(), PASS).unwrap();

    assert_eq!(tree(&f.vault.path), files);
    assert_eq!(f.head(), before);
    assert!(!lock_is_held_elsewhere(&f.vault.lock_file_path()));
}

#[test]
fn a_backup_waits_for_the_write_lock() {
    let f = Fixture::new();
    f.seed(1);
    let held = Holder::spawn(&f.vault.prepare_lock_file().unwrap());
    let (tx, rx) = mpsc::channel();
    let (vault, key) = (f.vault.clone(), f.key.clone());
    std::thread::spawn(move || {
        let identity = Identity::from_line_for_tests(&key);
        let _ = tx.send(vault.backup(&identity, PASS).map(|b| b.entries));
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "it read the vault while another process held the write lock"
    );
    drop(held);
    let entries = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert_eq!(entries, 1);
}

// The check `backup` runs on its own plaintext, given a plaintext that is
// wrong: no entry the emitter accepts is known to produce one.
#[test]
fn a_plaintext_that_reads_back_differently_is_refused() {
    let entries: Vec<(Uuid, Entry)> = varied_entries()
        .into_iter()
        .map(|e| (new_id(), e))
        .collect();
    let header = backup::Header {
        created: Timestamp::from_unix(5_000_000).unwrap(),
        vault: "personal".into(),
        entries: entries.len() as u64,
    };
    let text = backup::render(&header, &entries).unwrap();
    backup::check(&text, &header, &entries).unwrap();

    let mut changed = entries.clone();
    changed[1].1.value = "SECRET".into();
    let err = backup::check(&text, &header, &changed).unwrap_err();
    assert!(
        matches!(&err, BackupError::Unfaithful { reason } if reason.contains(&changed[1].0.to_string())),
        "{err}"
    );
    assert!(!format!("{err} {err:?}").contains("SECRET"));
    let other = backup::Header {
        vault: "other".into(),
        ..header
    };
    for (bytes, header, entries) in [
        (&text[..], &other, &entries[..]),
        (&text[..], &header, &entries[..2]),
        (&text[..text.len() / 2], &header, &entries[..]),
    ] {
        let err = backup::check(bytes, header, entries).unwrap_err();
        assert!(matches!(err, BackupError::Unfaithful { .. }), "{err}");
        assert_eq!(err.kind(), ErrorKind::Internal);
    }
}

const SHIPPED_ENV: &str = "GAGE_BACKUP_TEST_SHIPPED_FACTOR";

/// The child side of the test below: a process that never lowers the work
/// factor makes a real backup and reports the factor in its header.
#[test]
#[allow(clippy::disallowed_macros)]
fn shipped_factor_trampoline() {
    if std::env::var_os(SHIPPED_ENV).is_none() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let (key, pubkey) = keypair(KeyKind::PostQuantum);
    let spec = CreateSpec {
        name: "personal".into(),
        id: crate::storage::vaultconfig::VaultId::new(),
        path: root.path().join("vault"),
        vault_type: crate::storage::vaultconfig::VaultType::Git,
        method: "passphrase".into(),
        device: "laptop-1".into(),
        recipients: vec![pubkey],
        extra_recipients: Vec::new(),
        remote: None,
    };
    let vault = Vault::create(&dirs_in(root.path()), &spec).unwrap();
    let identity = Identity::from_line_for_tests(&key);
    store(&vault, &identity, &varied_entries());
    let made = vault.backup(&identity, PASS).unwrap();
    let opens = backup::open(&made.bytes, PASS).is_ok();
    eprintln!("FACTOR {} {opens}", work_factor(&made.bytes));
}

// In a child, because every other test in this process shares the lowered
// factor (as `crypt`'s own shipped-factor test does).
#[test]
#[allow(clippy::disallowed_methods)]
fn the_shipped_work_factor_reaches_a_real_backup() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "vault::backup_tests::shipped_factor_trampoline",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(SHIPPED_ENV, "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let want = format!("FACTOR {} true", crypt::SHIPPED_SCRYPT_WORK_FACTOR);
    assert!(stderr.lines().any(|l| l == want), "{stderr}");
}

// --- open -------------------------------------------------------------------

fn sample_backup() -> Vec<u8> {
    let f = Fixture::new();
    store(&f.vault, &f.identity(), &varied_entries());
    f.vault.backup(&f.identity(), PASS).unwrap().bytes
}

fn open_err(bytes: &[u8]) -> RestoreError {
    backup::open(bytes, PASS).unwrap_err()
}

#[test]
fn a_wrong_or_empty_passphrase_is_told_apart_from_a_bad_file() {
    let bytes = sample_backup();
    let err = backup::open(&bytes, "not the passphrase").unwrap_err();
    assert!(matches!(err, RestoreError::WrongPassphrase), "{err}");
    let err = backup::open(&bytes, "").unwrap_err();
    assert!(matches!(err, RestoreError::EmptyPassphrase), "{err}");
}

#[test]
fn a_truncated_or_altered_file_is_damaged() {
    let bytes = sample_backup();
    let mut flipped = bytes.clone();
    *flipped.last_mut().unwrap() ^= 1;
    let mac = bytes.windows(5).position(|w| w == b"\n--- ").unwrap();
    let mut bad_mac = bytes.clone();
    bad_mac[mac + 6] = if bad_mac[mac + 6] == b'A' { b'B' } else { b'A' };
    for (name, damaged) in [
        ("payload cut short", &bytes[..bytes.len() - 5]),
        ("payload gone", &bytes[..mac + 5 + 43 + 1]),
        ("cut inside the header", &bytes[..40]),
        ("payload byte flipped", &flipped[..]),
        ("header MAC changed", &bad_mac[..]),
    ] {
        let err = open_err(damaged);
        assert!(matches!(err, RestoreError::Damaged(_)), "{name}: {err:?}");
    }
}

#[test]
fn a_file_that_is_not_a_backup_is_told_apart_from_a_damaged_one() {
    let mut cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("text", b"just some notes\n".to_vec()),
        (
            "armored age",
            b"-----BEGIN AGE ENCRYPTED FILE-----\n".to_vec(),
        ),
        // An identity file, which is also sealed to a passphrase alone.
        (
            "identity file",
            sealed("# created: 2026-01-01T00:00:00Z\n# public key: age1x\nAGE-SECRET-KEY-1QQQ\n"),
        ),
        ("an entry", sealed("title: t\nvalue: v\n")),
        ("nothing inside", sealed("")),
        ("not YAML", sealed("a: [\n")),
        ("a list", sealed("- gage_backup\n")),
    ];
    for kind in [KeyKind::Classic, KeyKind::PostQuantum] {
        let to = crypt::Recipient::parse(&keypair(kind).1).unwrap();
        cases.push((
            "sealed to a public key",
            crypt::encrypt(b"gage_backup: 1\n", &[to]).unwrap(),
        ));
    }
    for (name, bytes) in cases {
        let err = open_err(&bytes);
        assert!(
            matches!(err, RestoreError::NotABackup(_)),
            "{name}: {err:?}"
        );
    }
}

const HEADER: &str = "gage_backup: 1\ncreated: 2026-12-27T00:00:00Z\nvault: \"v\"\nentries: 1\n";

#[test]
fn a_hand_made_file_that_follows_the_spec_opens() {
    let opened = backup::open(
        &sealed(&format!("{HEADER}---\ntitle: t\nvalue: 0x1F\n")),
        PASS,
    );
    let opened = opened.unwrap();
    assert_eq!(opened.vault_name(), "v");
    assert_eq!(opened.entries[0].value, "0x1F");
    // A header key this build doesn't know is ignored.
    let text = format!("{HEADER}made_by: [some, tool]\n---\ntitle: t\n");
    assert_eq!(backup::open(&sealed(&text), PASS).unwrap().entry_count(), 1);
}

#[test]
fn contents_that_break_the_spec_are_damaged() {
    for (name, text) in [
        ("fewer entries", HEADER.to_string()),
        (
            "more entries",
            format!("{HEADER}---\ntitle: a\n---\ntitle: b\n"),
        ),
        ("no entries", HEADER.replace("entries: 1", "entries: 0")),
        (
            "bad count",
            format!(
                "{}---\ntitle: a\n",
                HEADER.replace("entries: 1", "entries: one")
            ),
        ),
        (
            "no count",
            format!("{}---\ntitle: a\n", HEADER.replace("entries: 1\n", "")),
        ),
        (
            "no date",
            format!("{}---\ntitle: a\n", HEADER.replace("created", "made")),
        ),
        (
            "bad date",
            format!(
                "{}---\ntitle: a\n",
                HEADER.replace("2026-12-27T", "yesterday")
            ),
        ),
        (
            "no vault",
            format!("{}---\ntitle: a\n", HEADER.replace("vault", "place")),
        ),
        (
            "version 0",
            format!(
                "{}---\ntitle: a\n",
                HEADER.replace("backup: 1", "backup: 0")
            ),
        ),
        (
            "no version",
            format!("{}---\ntitle: a\n", HEADER.replace("backup: 1", "backup:")),
        ),
        ("entry not a mapping", format!("{HEADER}---\n- a\n")),
        ("entry not YAML", format!("{HEADER}---\na: [\n")),
        (
            "an auth key",
            format!("{HEADER}---\ntitle: a\nauth: hmac-sha256:00\n"),
        ),
    ] {
        let err = open_err(&sealed(&text));
        assert!(matches!(err, RestoreError::Damaged(_)), "{name}: {err:?}");
    }
}

// Whatever a later version puts after its header, or changes in it.
#[test]
fn a_newer_version_is_refused_as_newer() {
    for text in [
        HEADER.replace("backup: 1", "backup: 2"),
        "gage_backup: 7\n---\n\t{[ not yaml\n".to_string(),
    ] {
        let err = open_err(&sealed(&text));
        assert!(
            matches!(err, RestoreError::NewerVersion { version: 2 | 7 }),
            "{err:?}"
        );
    }
}

// 60 could not be derived at all, so an answer means nothing was tried.
#[test]
fn a_work_factor_over_the_cap_is_refused_before_deriving_a_key() {
    let bytes = sample_backup();
    for n in [crypt::SCRYPT_MAX_WORK_FACTOR + 1, 60] {
        let started = Instant::now();
        let err = open_err(&claiming_work_factor(&bytes, n));
        assert!(
            matches!(err, RestoreError::TooMuchWork { claimed, .. } if claimed == n),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

// --- restore ----------------------------------------------------------------

#[test]
fn a_restore_keeps_every_part_of_every_entry_across_formats() {
    use KeyKind::{Classic, PostQuantum};
    for (from, to) in [
        (PostQuantum, PostQuantum),
        (Classic, PostQuantum),
        (Classic, Classic),
        (PostQuantum, Classic),
    ] {
        let (src, dst) = (Fixture::of_kind(from), Fixture::of_kind(to));
        let source_ids = store(&src.vault, &src.identity(), &varied_entries());
        let made = src.vault.backup(&src.identity(), PASS).unwrap();
        let opened = backup::open(&made.bytes, PASS).unwrap();
        let commits = dst.commits();

        dst.vault.check_restore().unwrap();
        let r = dst
            .vault
            .restore(&opened, &dst.identity(), &FakePrompter::new())
            .unwrap();

        // Reading an entry verifies its auth tag under the destination's key.
        assert_eq!(
            contents(&dst.vault, &dst.identity()),
            by_title(&varied_entries()),
            "{from:?} -> {to:?}"
        );
        let mut restored = r.restored.clone();
        restored.sort();
        assert_eq!(dst.vault.entry_ids().unwrap(), restored);
        assert!(restored.iter().all(|id| !source_ids.contains(id)));
        assert_eq!(dst.commits(), commits + 1, "one commit");
        assert_eq!(main_commit(&dst.vault.path).1, IMPORT_COMMIT_MESSAGE);
        assert!(dst.is_clean());
        assert!(!lock_is_held_elsewhere(&dst.vault.lock_file_path()));
    }
}

#[test]
fn a_restore_is_pushed() {
    let s = SyncVault::new();
    let identity = s.unlock();
    s.vault
        .restore(&opened(&varied_entries()), &identity, &FakePrompter::new())
        .unwrap();
    assert_eq!(main_commit(s.remote.path()), main_commit(&s.vault.path));
}

#[test]
fn a_vault_with_entries_is_refused_and_untouched() {
    let backup = opened(&varied_entries());
    let f = Fixture::new();
    f.vault.check_restore().unwrap();
    // It gained entries after the check.
    f.seed(2);
    let (files, before) = (tree(&f.vault.path), f.head());

    let late = f
        .vault
        .restore(&backup, &f.identity(), &FakePrompter::new())
        .unwrap_err();
    let early = f.vault.check_restore().unwrap_err();

    for err in [late, early] {
        assert!(
            matches!(err, RestoreError::NotEmpty { entries: 2 }),
            "{err}"
        );
    }
    assert_eq!(tree(&f.vault.path), files);
    assert_eq!(f.head(), before);
}

// A restore that was killed leaves uncommitted entry files. The next one
// discards them under the lock, so the early check must let it try.
#[test]
fn what_a_killed_restore_left_does_not_block_the_next_one() {
    let f = Fixture::new();
    f.vault
        .write_entry(new_id(), &varied_entries()[0], &f.identity())
        .unwrap();
    assert_eq!(f.vault.entry_ids().unwrap().len(), 1);

    f.vault.check_restore().unwrap();
    f.vault
        .restore(
            &opened(&varied_entries()),
            &f.identity(),
            &FakePrompter::new(),
        )
        .unwrap();

    assert_eq!(f.vault.entry_ids().unwrap().len(), 3);
}

#[test]
fn a_restore_that_fails_partway_leaves_the_vault_as_it_was() {
    let mut backup = opened(&varied_entries());
    // An entry the emitter refuses, after two that are written.
    backup.entries[2]
        .extra
        .insert("k".into(), Extra::Plain("a\nb: c".into()));
    let f = Fixture::new();
    let (files, before, commits) = (tree(&f.vault.path), f.head(), f.commits());

    let err = f
        .vault
        .restore(&backup, &f.identity(), &FakePrompter::new())
        .unwrap_err();

    assert!(
        matches!(err, RestoreError::Entry(entry::Error::Unfaithful(_))),
        "{err}"
    );
    assert_eq!(tree(&f.vault.path), files, "a partial restore was left");
    assert_eq!((f.head(), f.commits()), (before, commits));
    assert!(f.is_clean());
    assert!(!lock_is_held_elsewhere(&f.vault.lock_file_path()));
}

#[test]
fn a_declined_recipient_change_restores_nothing() {
    let backup = opened(&varied_entries());
    let d = TrustVault::new();
    d.bootstrap();
    commit_routine_change(&d.vault, "phone-1", &new_key());
    let (files, before, cache) = (tree(&d.vault.path), d.head(), d.cache());

    let p = trusting(&[false]);
    let err = d
        .vault
        .restore(&backup, &d.unlock(&unlocking()), &p)
        .unwrap_err();

    assert!(
        matches!(err, RestoreError::Trust(TrustError::ChangeDeclined { .. })),
        "{err}"
    );
    assert_eq!(p.recipient_changes().len(), 1);
    assert_eq!(tree(&d.vault.path), files);
    assert_eq!(d.head(), before);
    assert_eq!(d.cache(), cache);
}

#[test]
fn a_failed_push_does_not_fail_the_restore() {
    let backup = opened(&varied_entries());
    let s = SyncVault::new();
    let identity = s.unlock();
    let pushed = main_commit(s.remote.path());
    let offline = s.vault.clone().with_remote_syncer(FakeSyncer::offline());
    let p = FakePrompter::new();

    let r = offline.restore(&backup, &identity, &p).unwrap();

    assert_eq!(r.restored.len(), 3);
    assert_eq!(main_commit(&s.vault.path).1, IMPORT_COMMIT_MESSAGE);
    assert!(gitrepo::is_clean(&s.vault.path).unwrap());
    assert_eq!(main_commit(s.remote.path()), pushed);
    let warnings = p.warnings();
    assert!(
        matches!(&warnings[..], [w] if w.contains("could not reach origin")),
        "{warnings:?}"
    );
}

// --- leaks and errors -------------------------------------------------------

/// `err` as every caller could show it: its text, its `Debug`, and its
/// sources'.
fn shown(err: &(dyn std::error::Error + 'static)) -> String {
    let mut out = format!("{err} {err:?}");
    let mut source = err.source();
    while let Some(e) = source {
        out.push_str(&format!(" {e} {e:?}"));
        source = e.source();
    }
    out
}

#[test]
fn nothing_shown_holds_a_secret() {
    let entry = Entry {
        title: "t".into(),
        value: "SECRET-value".into(),
        fields: [("pin".to_string(), "SECRET-field".to_string())].into(),
        extra: [("x".to_string(), Extra::Text("SECRET-extra".into()))].into(),
        ..Entry::default()
    };
    let backup = opened(std::slice::from_ref(&entry));
    let text = format!("{backup:?}");
    assert!(!text.contains("SECRET") && !text.contains(PASS), "{text}");

    let f = Fixture::new();
    store(&f.vault, &f.identity(), &[entry]);
    let made = f.vault.backup(&f.identity(), PASS).unwrap();
    let text = format!("{made:?}");
    assert!(text.len() < 100, "it prints the file: {text}");

    // Secrets where the parser trips over them.
    for body in [
        "created: SECRET\n",
        "SECRET: 1\nSECRET: 2\n",
        "fields:\n  SECRET: [1]\n",
        "value: \"SECRET\n",
        "value: *SECRET\n",
        "- SECRET\n",
        "auth: SECRET\n",
    ] {
        let err = open_err(&sealed(&format!("{HEADER}---\n{body}")));
        assert!(matches!(err, RestoreError::Damaged(_)), "{body}: {err:?}");
        let text = shown(&err);
        assert!(!text.contains("SECRET") && !text.contains(PASS), "{text}");
    }
    for text in [
        "gage_backup: SECRET\n".to_string(),
        "SECRET: [\n".to_string(),
        HEADER.replace("2026", "SECRET"),
        HEADER.replace("entries: 1", "entries: SECRET"),
    ] {
        let text = shown(&open_err(&sealed(&text)));
        assert!(!text.contains("SECRET") && !text.contains(PASS), "{text}");
    }
    let err = backup::open(&made.bytes, "SECRET-guess").unwrap_err();
    assert!(!shown(&err).contains("SECRET"));
}

/// An error with a kind and a remedy of its own, to see both come through.
fn missing_vault() -> entry::Error {
    entry::Error::VaultMissing {
        vault: "work".into(),
        path: Path::new("gone").into(),
    }
}

#[test]
fn every_error_has_its_kind_and_passes_a_remedy_through() {
    use ErrorKind::*;
    let re_register = Some(Remedy::ReRegister {
        name: "work".into(),
    });
    let id = new_id();
    for (err, kind, remedy) in [
        (BackupError::EmptyPassphrase, Usage, None),
        (BackupError::EmptyVault { name: "v".into() }, Usage, None),
        (
            BackupError::UnreadableEntry {
                id,
                source: missing_vault(),
            },
            NotFound,
            re_register.clone(),
        ),
        (
            BackupError::Unfaithful { reason: "x".into() },
            Internal,
            None,
        ),
        (
            BackupError::Entry(missing_vault()),
            NotFound,
            re_register.clone(),
        ),
        (
            BackupError::Encrypt(crypt::Error::Encrypt("x".into())),
            Internal,
            None,
        ),
    ] {
        assert_eq!((err.kind(), err.remedy()), (kind, remedy), "{err}");
    }
    for (err, kind, remedy) in [
        (RestoreError::EmptyPassphrase, LockedOrAuth, None),
        (RestoreError::WrongPassphrase, LockedOrAuth, None),
        (RestoreError::NotABackup("x"), Usage, None),
        (RestoreError::Damaged("x".into()), Conflict, None),
        (RestoreError::NewerVersion { version: 2 }, Conflict, None),
        (
            RestoreError::TooMuchWork {
                claimed: 30,
                max: 22,
            },
            Conflict,
            None,
        ),
        (RestoreError::NotEmpty { entries: 1 }, Conflict, None),
        (RestoreError::Entry(missing_vault()), NotFound, re_register),
    ] {
        assert_eq!((err.kind(), err.remedy()), (kind, remedy), "{err}");
    }
}
