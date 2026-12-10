//! `gage vault import` through the real CLI, in-process: the golden v3
//! vault installed on a machine, a v4 vault made beside it with `init`,
//! and every entry moved across.

use std::path::Path;

use crate::exitcode::ExitCode;
use gage::KeyKind;
use gage::Vault;
use gage::prompter::FakePrompter;
use gage::storage::config::VaultEntry;
use gage::storage::vaultconfig::{UnlockMethod, VaultId, VaultType};
use gage::sync::gitrepo;
use gage::testsupport::format_v3 as fx;

use crate::lifecycle_tests::{CliResult, Env, PASSPHRASE};
use crate::trustcache_cli_tests::commit_routine_change;

const V4: &str = "pq";

/// The installed v3 fixture (`personal`) and an empty v4 vault, [`V4`],
/// on one machine.
fn machine() -> Env {
    let i = fx::install();
    let mut env = Env::new();
    env.root = i.root;
    env.dirs = i.dirs;
    env.init(V4, &[]);
    env
}

/// The source's passphrase, then the destination's: import unlocks both.
fn unlocks_both() -> FakePrompter {
    FakePrompter::new().with_passphrases(&[fx::PASSPHRASE, PASSPHRASE])
}

fn import(env: &Env, extra: &[&str], p: &FakePrompter) -> CliResult {
    let mut args = vec!["vault", "import"];
    args.extend_from_slice(extra);
    env.run_with(&args, p)
}

/// `ls`'s rows without the id column, which an import changes: title,
/// dates and last writer, which it keeps.
fn titles(env: &Env, vault: &str, passphrase: &str) -> Vec<Vec<String>> {
    let r = env.run_with(
        &["ls", "--use", vault],
        &FakePrompter::new().with_passphrase(passphrase),
    );
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    let mut rows: Vec<Vec<String>> = r
        .stdout
        .lines()
        .map(|l| {
            let mut cols: Vec<String> = l
                .split("  ")
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string)
                .collect();
            cols.remove(1);
            cols
        })
        .collect();
    rows.sort();
    rows
}

/// How many commits `dir` has and what the last one says: enough to see a
/// commit was or wasn't made. The library's tests prove byte-identity.
fn head(dir: &Path) -> (usize, String) {
    (
        gitrepo::commit_count(dir).unwrap(),
        gitrepo::head_commit(dir).unwrap().message,
    )
}

/// A second classic (v3) vault registered as `name`, made through the
/// library: `init` only makes v4 vaults. Nothing here unlocks it.
fn register_classic(env: &Env, name: &str) {
    let path = env.root.path().join(name);
    let id = VaultId::new();
    Vault::create(
        &env.dirs,
        &gage::CreateSpec {
            name: name.into(),
            id: id.clone(),
            path: path.clone(),
            vault_type: VaultType::Git,
            method: UnlockMethod::Passphrase,
            device: "laptop-1".into(),
            recipients: vec![gage::testsupport::keypair(KeyKind::Classic).1],
            extra_recipients: Vec::new(),
            remote: None,
        },
    )
    .unwrap();
    let mut global = env.global();
    global
        .register(
            name,
            VaultEntry {
                path,
                id: Some(id),
                vault_type: VaultType::Git,
                device: "laptop-1".into(),
                method: UnlockMethod::Passphrase,
                ..Default::default()
            },
        )
        .unwrap();
    env.save_global(&global);
}

// --- success ----------------------------------------------------------------

#[test]
fn import_through_the_cli_copies_every_entry_and_says_what_next() {
    let env = machine();
    let before = titles(&env, fx::VAULT_NAME, fx::PASSPHRASE);
    let source = env.entry(fx::VAULT_NAME).path;
    let source_head = head(&source);
    let p = unlocks_both();

    let r = import(&env, &["--from", fx::VAULT_NAME, "--to", V4], &p);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert_eq!(
        r.stdout,
        format!(
            "gage: imported {} entries from {} into {V4}\n",
            fx::ENTRIES.len(),
            fx::VAULT_NAME
        )
    );
    let vaults: Vec<String> = p.unlock_requests().into_iter().map(|u| u.vault).collect();
    assert_eq!(vaults, [fx::VAULT_NAME, V4], "both unlocked, source first");
    assert!(
        r.stderr
            .contains(&format!("`gage vault remove {}`", fx::VAULT_NAME)),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("rotate the secrets"), "{}", r.stderr);
    assert_eq!(titles(&env, V4, PASSPHRASE), before);
    assert_eq!(head(&source), source_head, "the source moved");
}

#[test]
fn import_defaults_to_the_current_vault() {
    let env = machine();
    env.ok(&["vault", "set-default", V4]);

    let r = import(&env, &["--from", fx::VAULT_NAME], &unlocks_both());

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(r.stdout.contains(&format!("into {V4}")), "{}", r.stdout);
}

#[test]
fn import_requires_from() {
    let env = machine();
    let p = FakePrompter::new();

    let r = import(&env, &["--to", V4], &p);

    assert_eq!(r.code, ExitCode::Usage, "{}", r.stderr);
    assert!(r.stderr.contains("--from"), "{}", r.stderr);
    assert!(p.unlock_requests().is_empty());
}

// --- each refusal -----------------------------------------------------------

// The version refusals and the same-vault one come before any passphrase.
#[test]
fn import_refuses_wrong_pairs_before_unlocking_anything() {
    let env = machine();
    env.init("pq-2", &[]);
    register_classic(&env, "classic-2");
    for (from, to, says) in [
        (V4, "pq-2", "is not a classic-key (format 3) vault"),
        (
            fx::VAULT_NAME,
            "classic-2",
            "is not a post-quantum (format 4) vault",
        ),
        (V4, fx::VAULT_NAME, "is not a classic-key (format 3) vault"),
        (fx::VAULT_NAME, fx::VAULT_NAME, "the same vault"),
    ] {
        let p = FakePrompter::new();
        let r = import(&env, &["--from", from, "--to", to], &p);
        assert_eq!(r.code, ExitCode::Usage, "{from} -> {to}: {}", r.stderr);
        assert!(r.stderr.contains(says), "{from} -> {to}: {}", r.stderr);
        assert!(p.unlock_requests().is_empty(), "{from} -> {to}: unlocked");
    }
}

#[test]
fn import_into_a_vault_with_entries_is_a_conflict() {
    let env = machine();
    env.run_stdin(
        &["insert", "already here", "--value-stdin", "--use", V4],
        &FakePrompter::new().with_passphrase(PASSPHRASE),
        b"v\n",
    );
    let before = head(&env.entry(V4).path);

    let r = import(
        &env,
        &["--from", fx::VAULT_NAME, "--to", V4],
        &unlocks_both(),
    );

    assert_eq!(r.code, ExitCode::Conflict, "{}", r.stderr);
    assert!(r.stderr.contains("already holds 1 entry"), "{}", r.stderr);
    assert_eq!(head(&env.entry(V4).path), before);
}

#[test]
fn import_of_an_unreadable_source_entry_is_a_conflict_and_writes_nothing() {
    let env = machine();
    // One entry's file swapped for another's: its tag was computed for
    // the other id, so it fails authentication.
    let source = env.entry(fx::VAULT_NAME).path;
    let ids = Vault::from_registration(&env.dirs, fx::VAULT_NAME, &env.entry(fx::VAULT_NAME))
        .unwrap()
        .entry_ids()
        .unwrap();
    let file = |id: &uuid::Uuid| source.join("entries").join(format!("{id}.age"));
    std::fs::copy(file(&ids[1]), file(&ids[0])).unwrap();
    gitrepo::commit_all(&source, "test: swapped entry").unwrap();
    let before = head(&env.entry(V4).path);

    let r = import(
        &env,
        &["--from", fx::VAULT_NAME, "--to", V4],
        &unlocks_both(),
    );

    assert_eq!(r.code, ExitCode::Conflict, "{}", r.stderr);
    assert!(
        r.stderr
            .contains(&format!("reading source entry {}", ids[0])),
        "{}",
        r.stderr
    );
    assert_eq!(head(&env.entry(V4).path), before);
    assert!(titles(&env, V4, PASSPHRASE).is_empty());
}

#[test]
fn import_declining_the_destinations_recipient_change_is_a_conflict() {
    let env = machine();
    // A reviewed baseline, then a change to review.
    titles(&env, V4, PASSPHRASE);
    commit_routine_change(
        &env.entry(V4).path,
        "phone-1",
        &gage::testsupport::keypair(KeyKind::PostQuantum).1,
    );
    let before = head(&env.entry(V4).path);
    let p = unlocks_both().with_recipient_answers(&[false]);

    let r = import(&env, &["--from", fx::VAULT_NAME, "--to", V4], &p);

    assert_eq!(r.code, ExitCode::Conflict, "{}", r.stderr);
    assert_eq!(p.recipient_changes().len(), 1);
    assert_eq!(p.recipient_changes()[0].vault, V4);
    assert_eq!(head(&env.entry(V4).path), before);
}

// --- session ----------------------------------------------------------------

#[test]
fn import_is_refused_in_a_session() {
    let env = machine();
    let before = head(&env.entry(V4).path);

    let r = env.session(&crate::repl_tests::script(&[
        &format!("vault import --from {} --to {V4}", fx::VAULT_NAME),
        "exit",
    ]));

    assert!(
        r.stderr
            .contains("vault import is a one-shot command and isn't available in a session"),
        "{}",
        r.stderr
    );
    assert_eq!(head(&env.entry(V4).path), before);
}

// --- vault info -------------------------------------------------------------

#[test]
fn vault_info_names_each_format_and_points_v3_at_import() {
    let env = machine();

    let v3 = env.ok(&["vault", "info", fx::VAULT_NAME]).stdout;
    let v4 = env.ok(&["vault", "info", V4]).stdout;

    assert!(
        v3.lines()
            .any(|l| l == "format: 3 (classic keys; see `gage vault import`)"),
        "{v3}"
    );
    assert!(
        v4.lines().any(|l| l == "format: 4 (post-quantum keys)"),
        "{v4}"
    );
}
