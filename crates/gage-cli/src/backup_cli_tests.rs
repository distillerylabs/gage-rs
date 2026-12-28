//! `gage vault backup` and `gage vault restore` through the real CLI,
//! in-process. The file format and the library's own refusals are tested in
//! `gage`; these prove the order of the prompts, the exit codes and what is
//! printed.

use std::path::{Path, PathBuf};

use gage::crypto::crypt;
use gage::prompter::FakePrompter;
use gage::sync::gitrepo;

use crate::exitcode::ExitCode;
use crate::lifecycle_tests::{CliResult, Env, PASSPHRASE, SharedBuf, Tty};
use crate::script_tests::Run;

const VAULT: &str = "personal";
const RESTORED: &str = "restored";
/// The backup's own passphrase, different from the vaults' on purpose.
const BACKUP_PASSPHRASE: &str = "four unrelated words for the file";
const VALUES: [&str; 3] = [
    "value-zebra-1",
    "value-zebra-2\nsecond line",
    "token-zebra-3",
];

fn insert(env: &Env, vault: &str, title: &str, value: &str, extra: &[&str]) {
    let mut args = vec!["insert", title, "--use", vault];
    args.extend_from_slice(extra);
    args.push(if value.contains('\n') {
        "-m"
    } else {
        "--value-stdin"
    });
    let r = env.run_stdin(
        &args,
        &FakePrompter::new().with_passphrase(PASSPHRASE),
        value.as_bytes(),
    );
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
}

/// A machine with [`VAULT`] holding three entries.
fn machine() -> Env {
    let env = Env::new();
    env.init(VAULT, &[]);
    insert(&env, VAULT, "github", VALUES[0], &["--description", "work"]);
    insert(&env, VAULT, "notes", VALUES[1], &[]);
    insert(
        &env,
        VAULT,
        "api",
        "x",
        &["--field", &format!("token={}", VALUES[2])],
    );
    env
}

/// The vault's unlock, then the backup passphrase twice.
fn backing_up() -> FakePrompter {
    FakePrompter::new()
        .with_passphrase(PASSPHRASE)
        .with_value(BACKUP_PASSPHRASE)
        .with_value(BACKUP_PASSPHRASE)
}

/// The backup passphrase, then the destination's unlock.
fn restoring() -> FakePrompter {
    FakePrompter::new()
        .with_value(BACKUP_PASSPHRASE)
        .with_passphrase(PASSPHRASE)
}

fn file(env: &Env, name: &str) -> PathBuf {
    env.root.path().join(name)
}

fn backup(env: &Env, extra: &[&str], out: &Path, p: &FakePrompter) -> CliResult {
    let mut args = vec!["vault", "backup"];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--out", out.to_str().unwrap()]);
    env.run_terminal(&args, p)
}

fn restore(env: &Env, vault: &str, from: &Path, p: &FakePrompter) -> CliResult {
    env.run_terminal(
        &["vault", "restore", vault, "--in", from.to_str().unwrap()],
        p,
    )
}

/// A good backup of [`VAULT`].
fn backed_up(env: &Env) -> PathBuf {
    let out = file(env, "backup.age");
    let r = backup(env, &[], &out, &backing_up());
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    out
}

fn head(env: &Env, vault: &str) -> (usize, String) {
    let dir = env.entry(vault).path;
    (
        gitrepo::commit_count(&dir).unwrap(),
        gitrepo::head_commit(&dir).unwrap().message,
    )
}

fn assert_asked_nothing(p: &FakePrompter) {
    assert!(p.value_prompts().is_empty(), "{:?}", p.value_prompts());
    assert!(p.unlock_requests().is_empty(), "{:?}", p.unlock_requests());
}

// --- backup -----------------------------------------------------------------

#[test]
fn backup_writes_a_file_and_prints_the_count_and_path() {
    let env = machine();
    let out = file(&env, "backup.age");
    let p = backing_up();

    let r = backup(&env, &[], &out, &p);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert_eq!(
        r.stdout,
        format!(
            "gage: backed up 3 entries of {VAULT} to {}\n",
            out.display()
        )
    );
    assert_eq!(
        p.value_prompts(),
        ["backup passphrase", "backup passphrase again"]
    );
    assert!(r.stderr.contains("only as strong as"), "{}", r.stderr);
    assert!(r.stderr.contains("can't recover"), "{}", r.stderr);
    assert!(r.stderr.contains("every secret"), "{}", r.stderr);
    assert!(
        std::fs::read(&out)
            .unwrap()
            .starts_with(b"age-encryption.org/v1")
    );
}

#[test]
fn backup_takes_a_vault_by_name() {
    let env = machine();
    env.init("other", &[]);
    env.ok(&["vault", "set-default", "other"]);

    let r = backup(&env, &[VAULT], &file(&env, "b.age"), &backing_up());

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(
        r.stdout.contains(&format!("entries of {VAULT} ")),
        "{}",
        r.stdout
    );
}

#[cfg(unix)]
#[test]
fn backup_file_is_private() {
    use std::os::unix::fs::PermissionsExt;

    let env = machine();
    let out = backed_up(&env);

    let mode = std::fs::metadata(out).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn backup_and_restore_need_a_terminal_before_asking_anything() {
    let env = machine();
    let good = backed_up(&env);
    env.init(RESTORED, &[]);
    let out = file(&env, "none.age");
    for tty in [
        Tty::NONE,
        Tty {
            stdin: true,
            stderr: false,
        },
        Tty {
            stdin: false,
            stderr: true,
        },
    ] {
        for args in [
            ["vault", "backup", VAULT, "--out", out.to_str().unwrap()],
            ["vault", "restore", RESTORED, "--in", good.to_str().unwrap()],
        ] {
            let p = FakePrompter::new();
            let r = env.run_io(&args, &p, &mut &b""[..], tty, SharedBuf::default());
            assert_eq!(r.code, ExitCode::Usage, "{args:?} {tty:?}: {}", r.stderr);
            assert!(r.stderr.contains("terminal"), "{}", r.stderr);
            assert_asked_nothing(&p);
        }
    }
    assert!(!out.exists());
}

#[test]
fn backup_refuses_a_bad_out_path_before_asking_anything() {
    let env = machine();
    let existing = file(&env, "existing.age");
    std::fs::write(&existing, "keep me").unwrap();
    let unregistered = file(&env, "stray");
    std::fs::create_dir_all(unregistered.join(".gage")).unwrap();
    std::fs::write(unregistered.join(".gage").join("config.toml"), "").unwrap();
    std::fs::create_dir_all(&env.dirs.data).unwrap();

    for (out, says) in [
        (PathBuf::new(), "needs a file name"),
        (existing.clone(), "already exists"),
        (env.entry(VAULT).path.join("b.age"), "inside the vault at"),
        (unregistered.join("b.age"), "inside the vault at"),
        (env.dirs.data.join("b.age"), "gage manages"),
        (file(&env, "no-such-dir").join("b.age"), "cannot write"),
        (existing.join("b.age"), "cannot write"),
    ] {
        let p = FakePrompter::new();
        let r = backup(&env, &[], &out, &p);
        assert_eq!(r.code, ExitCode::Usage, "{}: {}", out.display(), r.stderr);
        assert!(r.stderr.contains(says), "{}: {}", out.display(), r.stderr);
        assert!(!r.stderr.contains("key"), "{}", r.stderr);
        assert_asked_nothing(&p);
    }
    assert_eq!(std::fs::read(existing).unwrap(), b"keep me");
}

#[test]
fn backup_asks_again_after_a_mismatch_or_an_empty_passphrase() {
    let env = machine();
    let out = file(&env, "backup.age");
    let p = FakePrompter::new()
        .with_passphrase(PASSPHRASE)
        .with_value("one")
        .with_value("two")
        .with_value("")
        .with_value(BACKUP_PASSPHRASE)
        .with_value(BACKUP_PASSPHRASE);

    let r = backup(&env, &[], &out, &p);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    // An empty first answer isn't asked to be repeated.
    assert_eq!(p.value_prompts().len(), 5);
    assert!(r.stderr.contains("don't match"), "{}", r.stderr);
    assert!(r.stderr.contains("empty"), "{}", r.stderr);
    assert!(out.exists());
}

#[test]
fn backup_gives_up_after_three_tries_and_leaves_no_file() {
    let env = machine();
    let out = file(&env, "backup.age");
    let mut p = FakePrompter::new().with_passphrase(PASSPHRASE);
    for _ in 0..3 {
        p = p.with_value("one").with_value("two");
    }

    let r = backup(&env, &[], &out, &p);

    assert_eq!(r.code, ExitCode::LockedOrAuth, "{}", r.stderr);
    assert_eq!(p.value_prompts().len(), 6);
    assert!(!out.exists());
}

#[test]
fn backup_that_fails_leaves_no_file() {
    let env = machine();
    env.init("empty", &[]);
    let out = file(&env, "backup.age");

    let r = backup(&env, &["empty"], &out, &backing_up());
    assert_eq!(r.code, ExitCode::Usage, "{}", r.stderr);
    assert!(r.stderr.contains("no entries"), "{}", r.stderr);
    assert!(!out.exists());

    let p = FakePrompter::new().with_passphrase("not it");
    let p = p.with_unlock_error(gage::prompter::PromptError::Cancelled);
    let r = backup(&env, &[], &out, &p);
    assert_eq!(r.code, ExitCode::LockedOrAuth, "{}", r.stderr);
    assert!(!out.exists());
    assert_eq!(
        std::fs::read_dir(env.root.path())
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with('.')
            })
            .count(),
        0,
        "a temporary file was left"
    );
}

// `GAGE_PASSPHRASE` is for `--script` and `--stdin` runs. A one-shot backup
// or restore asks for both the vault's passphrase and the backup's.
#[test]
fn gage_passphrase_answers_neither_prompt() {
    let env = machine();
    let out = file(&env, "backup.age");
    env.init(RESTORED, &[]);
    let run = || Run {
        tty: true,
        passphrase_env: Some("from the environment"),
        ..Run::default()
    };

    let p = backing_up();
    let r = env.script_run(
        &["vault", "backup", VAULT, "--out", out.to_str().unwrap()],
        run(),
        &p,
    );
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert_eq!(p.unlock_requests().len(), 1);
    assert_eq!(p.value_prompts().len(), 2);

    let p = restoring();
    let r = env.script_run(
        &["vault", "restore", RESTORED, "--in", out.to_str().unwrap()],
        run(),
        &p,
    );
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert_eq!(p.unlock_requests().len(), 1);
    assert_eq!(p.value_prompts(), ["backup passphrase"]);
}

// --- restore ----------------------------------------------------------------

/// `ls` without its id column, and every `cat` without its id line.
fn contents(env: &Env, vault: &str) -> (Vec<String>, Vec<String>) {
    let run = |args: &[&str]| {
        let r = env.run_with(args, &FakePrompter::new().with_passphrase(PASSPHRASE));
        assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
        r.stdout
    };
    let mut rows: Vec<String> = run(&["ls", "--use", vault])
        .lines()
        .map(|l| {
            let mut cols: Vec<&str> = l
                .split("  ")
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            cols.remove(1);
            cols.join("|")
        })
        .collect();
    rows.sort();
    let shown = ["github", "notes", "api"]
        .iter()
        .flat_map(|title| {
            let cat = run(&["cat", title, "--use", vault])
                .lines()
                .filter(|l| !l.starts_with("id "))
                .collect::<Vec<_>>()
                .join("\n");
            [cat, run(&["show", title, "--use", vault])]
        })
        .collect();
    (rows, shown)
}

#[test]
fn a_round_trip_keeps_what_ls_and_show_print() {
    let env = machine();
    let from = backed_up(&env);
    env.init(RESTORED, &[]);
    let p = restoring();

    let r = restore(&env, RESTORED, &from, &p);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert_eq!(
        r.stdout,
        format!("gage: restored 3 entries into {RESTORED}\n")
    );
    assert_eq!(p.value_prompts(), ["backup passphrase"]);
    assert_eq!(contents(&env, RESTORED), contents(&env, VAULT));
}

#[test]
fn restore_defaults_to_the_current_vault() {
    let env = machine();
    let from = backed_up(&env);
    env.init(RESTORED, &[]);
    env.ok(&["vault", "set-default", RESTORED]);

    let r = env.run_terminal(
        &["vault", "restore", "--in", from.to_str().unwrap()],
        &restoring(),
    );

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(r.stdout.contains(RESTORED), "{}", r.stdout);
}

#[test]
fn restore_refuses_a_full_vault_and_a_missing_file_before_asking() {
    let env = machine();
    let from = backed_up(&env);
    env.init(RESTORED, &[]);

    let p = FakePrompter::new();
    let r = restore(&env, VAULT, &from, &p);
    assert_eq!(r.code, ExitCode::Conflict, "{}", r.stderr);
    assert!(r.stderr.contains("already holds 3 entries"), "{}", r.stderr);
    assert_asked_nothing(&p);

    let p = FakePrompter::new();
    let r = restore(&env, RESTORED, &file(&env, "no-such.age"), &p);
    assert_eq!(r.code, ExitCode::NotFound, "{}", r.stderr);
    assert!(r.stderr.contains("no-such.age"), "{}", r.stderr);
    assert_asked_nothing(&p);
}

#[test]
fn restore_asks_again_after_a_wrong_passphrase() {
    let env = machine();
    let from = backed_up(&env);
    env.init(RESTORED, &[]);
    let p = FakePrompter::new()
        .with_value("wrong")
        .with_value("")
        .with_value(BACKUP_PASSPHRASE)
        .with_passphrase(PASSPHRASE);

    let r = restore(&env, RESTORED, &from, &p);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert_eq!(p.value_prompts().len(), 3);
}

#[test]
fn three_wrong_passphrases_exit_5_without_unlocking() {
    let env = machine();
    let from = backed_up(&env);
    env.init(RESTORED, &[]);
    let p = FakePrompter::new()
        .with_value("wrong-1")
        .with_value("wrong-2")
        .with_value("wrong-3");

    let r = restore(&env, RESTORED, &from, &p);

    assert_eq!(r.code, ExitCode::LockedOrAuth, "{}", r.stderr);
    assert_eq!(p.value_prompts().len(), 3);
    assert!(p.unlock_requests().is_empty());
    assert!(!r.stderr.contains("wrong-"), "{}", r.stderr);
}

/// An age file holding `plaintext` under the backup passphrase.
fn sealed(env: &Env, name: &str, plaintext: &str) -> PathBuf {
    let path = file(env, name);
    let bytes = crypt::encrypt(
        plaintext.as_bytes(),
        &[crypt::Recipient::passphrase(BACKUP_PASSPHRASE)],
    )
    .unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn a_file_no_passphrase_can_fix_fails_at_once() {
    let env = machine();
    let good = backed_up(&env);
    env.init(RESTORED, &[]);
    let before = head(&env, RESTORED);

    let mut bytes = std::fs::read(&good).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    let damaged = file(&env, "damaged.age");
    std::fs::write(&damaged, bytes).unwrap();
    let plain = file(&env, "notes.txt");
    std::fs::write(&plain, "title: not a backup\n").unwrap();
    let newer = sealed(&env, "newer.age", "gage_backup: 2\n");

    for (from, code, says) in [
        (damaged, ExitCode::Conflict, "damaged"),
        (plain, ExitCode::Usage, "not a vault backup"),
        (newer, ExitCode::Conflict, "newer"),
    ] {
        // Only one answer scripted: a second question would panic.
        let p = FakePrompter::new().with_value(BACKUP_PASSPHRASE);
        let r = restore(&env, RESTORED, &from, &p);
        assert_eq!(r.code, code, "{}: {}", from.display(), r.stderr);
        assert!(r.stderr.contains(says), "{}: {}", from.display(), r.stderr);
        assert!(p.unlock_requests().is_empty());
    }
    assert_eq!(head(&env, RESTORED), before);
}

#[test]
fn restoring_the_same_file_twice_is_refused() {
    let env = machine();
    let from = backed_up(&env);
    env.init(RESTORED, &[]);
    let r = restore(&env, RESTORED, &from, &restoring());
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    let after = head(&env, RESTORED);

    let p = FakePrompter::new();
    let r = restore(&env, RESTORED, &from, &p);

    assert_eq!(r.code, ExitCode::Conflict, "{}", r.stderr);
    assert_asked_nothing(&p);
    assert_eq!(head(&env, RESTORED), after);
}

// --- availability and leaks -------------------------------------------------

#[test]
fn backup_and_restore_are_refused_in_a_session() {
    let env = machine();
    let out = file(&env, "backup.age");

    let r = env.session(&crate::repl_tests::script(&[
        &format!("vault backup --out {}", out.display()),
        &format!("vault restore --in {}", out.display()),
        "exit",
    ]));

    for command in ["vault backup", "vault restore"] {
        assert!(
            r.stderr.contains(&format!(
                "{command} is a one-shot command and isn't available in a session"
            )),
            "{}",
            r.stderr
        );
    }
    assert!(!out.exists());
}

#[test]
fn neither_command_prints_a_passphrase_or_a_value() {
    let env = machine();
    let out = file(&env, "backup.age");
    env.init(RESTORED, &[]);
    let made = backup(&env, &[], &out, &backing_up());
    let restored = restore(&env, RESTORED, &out, &restoring());

    for r in [made, restored] {
        assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
        let said = r.stdout + &r.stderr;
        for secret in [BACKUP_PASSPHRASE, PASSPHRASE, "zebra", "second line"] {
            assert!(!said.contains(secret), "{secret:?} in {said}");
        }
    }
}
