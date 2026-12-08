//! `vault import`: a v3 vault's entries copied into an empty v4 vault in
//! one commit, with the source left as it was (ADR-0087).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::crypto::KeyKind;
use crate::crypto::identity::Identity;
use crate::entry::{Entry, NewEntry, Timestamp, new_id, seal_entry};
use crate::error::{ErrorKind, HasKind};
use crate::prompter::FakePrompter;
use crate::sync::gitrepo;
use crate::sync::remotesync::tests::{FakeSyncer, Holder, SyncVault, lock_is_held_elsewhere};
use crate::trust::recipient::recipient_tests::Fixture;
use crate::trust::trustcache::TrustError;
use crate::trust::trustcache_tests::{
    TrustVault, commit_routine_change, new_key, trusting, unlocking,
};
use crate::vault::{IMPORT_COMMIT_MESSAGE, ImportError, Vault};

// --- helpers ----------------------------------------------------------------

/// Every file under `dir` outside `.git`, by vault-relative path: what
/// "byte-identical" compares, untracked files included.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                out.insert(rel.replace('\\', "/"), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn head(dir: &Path) -> String {
    let repo = git2::Repository::open(dir).unwrap();
    repo.head()
        .unwrap()
        .peel_to_commit()
        .unwrap()
        .id()
        .to_string()
}

fn head_message(dir: &Path) -> String {
    let repo = git2::Repository::open(dir).unwrap();
    let commit = repo.head().unwrap().peel_to_commit().unwrap();
    commit.message().unwrap().trim().to_string()
}

/// `main` on a bare remote: what has been pushed.
fn remote_main(remote: &Path) -> String {
    let repo = git2::Repository::open_bare(remote).unwrap();
    repo.find_reference("refs/heads/main")
        .unwrap()
        .peel_to_commit()
        .unwrap()
        .id()
        .to_string()
}

fn commits(v: &Vault) -> usize {
    gitrepo::commit_count(&v.path).unwrap()
}

fn is_clean(v: &Vault) -> bool {
    gitrepo::is_clean(&v.path).unwrap()
}

fn put(v: &Vault, identity: &Identity, title: &str) -> Uuid {
    v.insert(
        identity,
        NewEntry {
            title: title.into(),
            value: format!("{title}-secret"),
            ..NewEntry::default()
        },
        true,
        &FakePrompter::new(),
    )
    .unwrap()
}

/// `n` entries in `v`, returned in the order an import reads them (by id).
fn seed(v: &Vault, identity: &Identity, n: usize) -> Vec<Uuid> {
    for i in 0..n {
        put(v, identity, &format!("entry-{i}"));
    }
    v.entry_ids().unwrap()
}

/// Rewrites entry `id` with an `auth` tag computed for another id, and
/// commits it: an entry this vault's key never stamped for that file.
fn plant_bad_auth(v: &Vault, identity: &Identity, id: Uuid) {
    let e = v.read_entry(id, identity).unwrap();
    let key = v.vault_key(identity).unwrap();
    let to = v.encrypt_recipients().unwrap();
    let forged = seal_entry(new_id(), &e, &to, &key).unwrap();
    std::fs::write(v.entry_path(id), forged).unwrap();
    gitrepo::commit_all(&v.path, "test: an entry stamped for another id").unwrap();
}

// --- happy path -------------------------------------------------------------

#[test]
fn import_copies_every_entry_with_its_provenance_in_one_pushed_commit() {
    let (src, dst) = (
        SyncVault::of_kind(KeyKind::Classic),
        SyncVault::of_kind(KeyKind::PostQuantum),
    );
    let (src_id, dst_id) = (src.unlock(), dst.unlock());
    for i in 0..4 {
        put(&src.vault, &src_id, &format!("plain-{i}"));
    }
    let rich = src
        .vault
        .insert(
            &src_id,
            NewEntry {
                title: "rich".into(),
                description: "with everything".into(),
                value: "line one\nline two\n  indented line three\n".into(),
                fields: [
                    ("user".to_string(), "me".to_string()),
                    ("url".to_string(), "https://example.com".to_string()),
                ]
                .into(),
                ..NewEntry::default()
            },
            true,
            &FakePrompter::new(),
        )
        .unwrap();
    // Provenance from somewhere else, long ago, so "kept" can't be
    // mistaken for "restamped just now".
    let old = Timestamp::from_unix(1_000_000).unwrap();
    let aged = Entry {
        created: Some(old),
        updated: Some(Timestamp::from_unix(2_000_000).unwrap()),
        updated_by: "old-phone".into(),
        ..src.vault.read_entry(rich, &src_id).unwrap()
    };
    src.vault
        .update(&src_id, rich, &aged, &FakePrompter::new())
        .unwrap();
    let source_ids = src.vault.entry_ids().unwrap();
    assert_eq!(source_ids.len(), 5);
    let before = commits(&dst.vault);

    let r = dst
        .vault
        .import_from(&src.vault, &src_id, &dst_id, &FakePrompter::new())
        .unwrap();

    let from: Vec<Uuid> = r.imported.iter().map(|(s, _)| *s).collect();
    assert_eq!(from, source_ids, "every source entry, in id order");
    let mut dest_ids: Vec<Uuid> = r.imported.iter().map(|(_, d)| *d).collect();
    dest_ids.sort();
    assert_eq!(dst.vault.entry_ids().unwrap(), dest_ids);
    for (s, d) in &r.imported {
        assert!(!source_ids.contains(d), "{d} reuses a source id");
        let original = src.vault.read_entry(*s, &src_id).unwrap();
        // read_entry verifies the auth tag under the destination's key.
        let copy = dst.vault.read_entry(*d, &dst_id).unwrap();
        assert_eq!(copy, original, "entry {s} changed on the way");
    }
    let rich_copy = r.imported.iter().find(|(s, _)| *s == rich).unwrap().1;
    let got = dst.vault.read_entry(rich_copy, &dst_id).unwrap();
    assert_eq!(got.created, Some(old));
    assert_eq!(got.updated_by, "old-phone");
    assert!(
        dst.vault.read_entry(rich_copy, &src_id).is_err(),
        "the copy is sealed to the destination's keys, not the source's"
    );

    assert_eq!(commits(&dst.vault), before + 1, "one commit");
    assert_eq!(head_message(&dst.vault.path), IMPORT_COMMIT_MESSAGE);
    assert_eq!(
        remote_main(dst.remote.path()),
        head(&dst.vault.path),
        "pushed"
    );
    assert!(is_clean(&dst.vault));
    assert!(!lock_is_held_elsewhere(&dst.vault.lock_file_path()));
    assert!(!lock_is_held_elsewhere(&src.vault.lock_file_path()));
}

#[test]
fn importing_an_empty_source_imports_nothing_and_commits_nothing() {
    let (src, dst) = (
        Fixture::of_kind(KeyKind::Classic),
        Fixture::of_kind(KeyKind::PostQuantum),
    );
    let before = dst.head();

    let r = dst
        .vault
        .import_from(
            &src.vault,
            &src.identity(),
            &dst.identity(),
            &FakePrompter::new(),
        )
        .unwrap();

    assert!(r.imported.is_empty());
    assert_eq!(dst.head(), before);
}

// --- the source is untouched ------------------------------------------------

#[test]
fn import_leaves_the_source_byte_identical_and_unpushed() {
    let (src, dst) = (
        SyncVault::of_kind(KeyKind::Classic),
        SyncVault::of_kind(KeyKind::PostQuantum),
    );
    let (src_id, dst_id) = (src.unlock(), dst.unlock());
    seed(&src.vault, &src_id, 3);
    let (files, src_head, src_remote) = (
        tree(&src.vault.path),
        head(&src.vault.path),
        remote_main(src.remote.path()),
    );

    dst.vault
        .import_from(&src.vault, &src_id, &dst_id, &FakePrompter::new())
        .unwrap();

    assert_eq!(tree(&src.vault.path), files);
    assert_eq!(head(&src.vault.path), src_head);
    assert_eq!(remote_main(src.remote.path()), src_remote);
}

// A file left uncommitted in the source is the source's business: a reset
// there would discard it, which is a write.
#[test]
fn import_does_not_reset_a_dirty_source() {
    let (src, dst) = (
        Fixture::of_kind(KeyKind::Classic),
        Fixture::of_kind(KeyKind::PostQuantum),
    );
    seed(&src.vault, &src.identity(), 1);
    std::fs::write(src.vault.path.join("notes.txt"), "half-typed").unwrap();
    let files = tree(&src.vault.path);
    let p = FakePrompter::new();

    dst.vault
        .import_from(&src.vault, &src.identity(), &dst.identity(), &p)
        .unwrap();

    assert_eq!(tree(&src.vault.path), files);
    assert!(p.warnings().is_empty(), "{:?}", p.warnings());
}

// --- wrong versions ---------------------------------------------------------

/// Runs `import` with both vaults' locks held by another process: a
/// refusal that comes back at once was decided before any lock.
fn refused_before_any_lock(
    src: &Fixture,
    dst: &Fixture,
    import: impl FnOnce() -> Result<crate::vault::ImportResult, ImportError>,
) -> ImportError {
    let _a = Holder::spawn(&src.vault.prepare_lock_file().unwrap());
    let _b = (src.vault.id != dst.vault.id)
        .then(|| Holder::spawn(&dst.vault.prepare_lock_file().unwrap()));
    let (src_head, dst_head) = (src.head(), dst.head());
    let started = Instant::now();
    let err = import().unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "refused only after waiting for a lock: {err}"
    );
    assert_eq!((src.head(), dst.head()), (src_head, dst_head));
    err
}

#[test]
fn import_refuses_wrong_versions_before_any_lock() {
    use KeyKind::{Classic, PostQuantum};
    for (from, to, want_source_refused) in [
        (PostQuantum, PostQuantum, true),
        (Classic, Classic, false),
        (PostQuantum, Classic, true),
    ] {
        let (src, dst) = (Fixture::of_kind(from), Fixture::of_kind(to));
        seed(&src.vault, &src.identity(), 1);
        let err = refused_before_any_lock(&src, &dst, || {
            dst.vault.import_from(
                &src.vault,
                &src.identity(),
                &dst.identity(),
                &FakePrompter::new(),
            )
        });
        if want_source_refused {
            assert!(
                matches!(&err, ImportError::NotClassicSource { name } if *name == src.vault.name),
                "{from:?} -> {to:?}: {err}"
            );
        } else {
            assert!(
                matches!(&err, ImportError::NotPostQuantumDest { name } if *name == dst.vault.name),
                "{from:?} -> {to:?}: {err}"
            );
        }
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(dst.vault.entry_ids().unwrap().is_empty());
    }
}

// One id under two names is one vault, and one lock.
#[test]
fn import_refuses_the_same_vault_before_any_lock() {
    for kind in [KeyKind::Classic, KeyKind::PostQuantum] {
        let f = Fixture::of_kind(kind);
        seed(&f.vault, &f.identity(), 1);
        let mut alias = f.vault.clone();
        alias.name = "alias".into();
        let err = refused_before_any_lock(&f, &f, || {
            alias.import_from(&f.vault, &f.identity(), &f.identity(), &FakePrompter::new())
        });
        assert!(matches!(err, ImportError::SameVault), "{kind:?}: {err}");
        assert_eq!(err.kind(), ErrorKind::Usage);
    }
}

// --- a destination with entries ---------------------------------------------

#[test]
fn import_refuses_a_destination_that_has_entries() {
    let (src, dst) = (
        Fixture::of_kind(KeyKind::Classic),
        Fixture::of_kind(KeyKind::PostQuantum),
    );
    seed(&src.vault, &src.identity(), 2);
    put(&dst.vault, &dst.identity(), "already here");
    let (files, before) = (tree(&dst.vault.path), dst.head());

    let err = dst
        .vault
        .import_from(
            &src.vault,
            &src.identity(),
            &dst.identity(),
            &FakePrompter::new(),
        )
        .unwrap_err();

    assert!(
        matches!(err, ImportError::DestNotEmpty { entries: 1 }),
        "{err}"
    );
    assert_eq!(err.kind(), ErrorKind::Conflict);
    assert_eq!(tree(&dst.vault.path), files);
    assert_eq!(dst.head(), before);
}

// --- trust ------------------------------------------------------------------

#[test]
fn import_declining_the_destinations_trust_check_writes_nothing() {
    let src = Fixture::of_kind(KeyKind::Classic);
    seed(&src.vault, &src.identity(), 3);
    let d = TrustVault::new();
    d.bootstrap();
    commit_routine_change(&d.vault, "phone-1", &new_key());
    let (files, before, cache) = (tree(&d.vault.path), d.head(), d.cache());

    let p = trusting(&[false]);
    let err = d
        .vault
        .import_from(&src.vault, &src.identity(), &d.unlock(&unlocking()), &p)
        .unwrap_err();

    assert!(
        matches!(err, ImportError::Trust(TrustError::ChangeDeclined { .. })),
        "{err}"
    );
    assert_eq!(p.recipient_changes().len(), 1, "the destination was asked");
    assert_eq!(tree(&d.vault.path), files);
    assert_eq!(d.head(), before);
    assert_eq!(d.cache(), cache, "a declined change moved the cache");
}

#[test]
fn import_confirming_the_destinations_trust_check_imports() {
    let src = Fixture::of_kind(KeyKind::Classic);
    seed(&src.vault, &src.identity(), 2);
    let d = TrustVault::new();
    d.bootstrap();
    commit_routine_change(&d.vault, "phone-1", &new_key());

    let p = trusting(&[true]);
    let r = d
        .vault
        .import_from(&src.vault, &src.identity(), &d.unlock(&unlocking()), &p)
        .unwrap();

    assert_eq!(p.recipient_changes().len(), 1);
    assert_eq!(r.imported.len(), 2);
}

// --- failure partway --------------------------------------------------------

#[test]
fn a_failure_partway_leaves_the_destination_as_it_was() {
    let (src, dst) = (
        Fixture::of_kind(KeyKind::Classic),
        Fixture::of_kind(KeyKind::PostQuantum),
    );
    let ids = seed(&src.vault, &src.identity(), 5);
    // The fourth one read: three are written before it fails.
    let bad = ids[3];
    plant_bad_auth(&src.vault, &src.identity(), bad);
    let (files, before, n) = (tree(&dst.vault.path), dst.head(), dst.commits());
    let reads = src.vault.decrypt_count();

    let err = dst
        .vault
        .import_from(
            &src.vault,
            &src.identity(),
            &dst.identity(),
            &FakePrompter::new(),
        )
        .unwrap_err();

    assert!(
        matches!(&err, ImportError::UnreadableSourceEntry { id, .. } if *id == bad),
        "{err}"
    );
    assert_eq!(tree(&dst.vault.path), files, "a partial import was left");
    assert_eq!(dst.head(), before);
    assert_eq!(dst.commits(), n);
    assert!(dst.is_clean(), "untracked files were left");
    assert_eq!(
        src.vault.decrypt_count() - reads,
        4,
        "it read past the bad entry, or not up to it"
    );
    assert!(!lock_is_held_elsewhere(&dst.vault.lock_file_path()));
}

#[test]
fn one_unreadable_source_entry_aborts_the_whole_import() {
    let (src, dst) = (
        Fixture::of_kind(KeyKind::Classic),
        Fixture::of_kind(KeyKind::PostQuantum),
    );
    let ids = seed(&src.vault, &src.identity(), 3);
    let bad = ids[0];
    plant_bad_auth(&src.vault, &src.identity(), bad);
    let before = dst.head();

    let err = dst
        .vault
        .import_from(
            &src.vault,
            &src.identity(),
            &dst.identity(),
            &FakePrompter::new(),
        )
        .unwrap_err();

    match &err {
        ImportError::UnreadableSourceEntry { id, source } => {
            assert_eq!(*id, bad);
            assert!(
                matches!(source, crate::entry::Error::Unauthenticated { .. }),
                "{source}"
            );
        }
        other => panic!("{other}"),
    }
    assert_eq!(err.kind(), ErrorKind::Conflict);
    assert!(dst.vault.entry_ids().unwrap().is_empty());
    assert_eq!(dst.head(), before);
}

// --- push -------------------------------------------------------------------

#[test]
fn a_failed_push_does_not_fail_the_import() {
    let (src, dst) = (
        Fixture::of_kind(KeyKind::Classic),
        SyncVault::of_kind(KeyKind::PostQuantum),
    );
    seed(&src.vault, &src.identity(), 2);
    let dst_id = dst.unlock();
    let pushed = remote_main(dst.remote.path());
    let offline = dst.vault.clone().with_remote_syncer(FakeSyncer::offline());
    let before = commits(&dst.vault);
    let p = FakePrompter::new();

    let r = offline
        .import_from(&src.vault, &src.identity(), &dst_id, &p)
        .unwrap();

    assert_eq!(r.imported.len(), 2);
    assert_eq!(commits(&dst.vault), before + 1, "the commit was not made");
    assert_eq!(remote_main(dst.remote.path()), pushed);
    let warnings = p.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("could not reach origin"),
        "{warnings:?}"
    );
}

// --- cp and mv across versions ----------------------------------------------

// Each vault enforces only its own kind: a copy is sealed to the
// destination's keys, whatever the source's are. No import code is
// involved; this pins that `cp`/`mv` already work across versions.
#[test]
fn cp_and_mv_work_between_v3_and_v4() {
    for (from, to) in [
        (KeyKind::Classic, KeyKind::PostQuantum),
        (KeyKind::PostQuantum, KeyKind::Classic),
    ] {
        let (src, dst) = (Fixture::of_kind(from), Fixture::of_kind(to));
        put(&src.vault, &src.identity(), "copied");
        put(&src.vault, &src.identity(), "moved");

        let c = src
            .vault
            .copy_to(
                "copied",
                &dst.vault,
                &src.identity(),
                &dst.identity(),
                &FakePrompter::new(),
            )
            .unwrap();
        let m = src
            .vault
            .move_to(
                "moved",
                &dst.vault,
                &src.identity(),
                &dst.identity(),
                &FakePrompter::new(),
            )
            .unwrap();

        for (r, title) in [(&c, "copied"), (&m, "moved")] {
            let got = dst.read(r.dest_id, &dst.identity()).unwrap();
            assert_eq!(got.title, title, "{from:?} -> {to:?}");
            assert_eq!(got.value, format!("{title}-secret"));
        }
        assert_eq!(src.vault.entry_ids().unwrap(), vec![c.source_id]);
        assert_eq!(dst.vault.key_kind().unwrap(), to);
    }
}
