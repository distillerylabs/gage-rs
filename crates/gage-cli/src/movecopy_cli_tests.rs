//! `gage mv` and `gage cp` through the real CLI, in-process.

use crate::exitcode::ExitCode;
use gage::prompter::FakePrompter;
use gage::sync::gitrepo;

use crate::lifecycle_tests::{Env, PASSPHRASE};
use crate::repl_tests::passphrase_prompts;
use crate::trustcache_cli_tests::commit_routine_change;

fn two_vaults() -> Env {
    let env = Env::new();
    env.init("personal", &[]);
    env.init("shared", &[]);
    env
}

/// The source's passphrase, then the destination's: `mv` and `cp` unlock
/// both, since only a member can stamp an entry a vault accepts (ADR-0065).
fn unlocks_both() -> FakePrompter {
    FakePrompter::new().with_passphrases(&[PASSPHRASE, PASSPHRASE])
}

impl Env {
    /// A one-shot `mv` or `cp` that must succeed.
    fn transfer_ok(&self, args: &[&str]) -> crate::lifecycle_tests::CliResult {
        let p = unlocks_both();
        let r = self.run_with(args, &p);
        assert_eq!(r.code, ExitCode::Success, "{args:?} failed:\n{}", r.stderr);
        let vaults: Vec<String> = p.unlock_requests().into_iter().map(|u| u.vault).collect();
        assert_eq!(vaults.len(), 2, "{vaults:?}");
        r
    }

    fn titles_in(&self, vault: &str) -> String {
        self.cmd_ok(&["ls", "--use", vault]).stdout
    }

    fn commits_in(&self, vault: &str) -> usize {
        self.commits(vault)
    }
}

#[test]
fn mv_through_the_cli_moves_entry_between_vaults() {
    let env = two_vaults();
    env.add("personal", "GitHub", "hunter2");

    let r = env.transfer_ok(&["mv", "GitHub", "--to-vault", "shared", "--use", "personal"]);

    assert!(r.stdout.contains("moved"), "{}", r.stdout);
    assert!(r.stdout.contains("shared"), "{}", r.stdout);
    let got = env.cmd_ok(&["show", "GitHub", "--use", "shared"]);
    assert!(got.stdout.contains("hunter2"), "{}", got.stdout);
    assert!(!env.titles_in("personal").contains("GitHub"));
    let cat = env.cmd_ok(&["cat", "GitHub", "--use", "shared"]);
    // `cat` aligns its keys, so the colon is not right after `value`.
    assert!(
        cat.stdout
            .lines()
            .any(|l| l.starts_with("value") && l.ends_with(": hunter2")),
        "{}",
        cat.stdout
    );
    assert_eq!(
        env.cmd(&["show", "GitHub", "--use", "personal"]).code,
        ExitCode::NotFound
    );
}

#[test]
fn cp_through_the_cli_leaves_original_and_adds_copy() {
    let env = two_vaults();
    env.add("personal", "GitHub", "hunter2");

    let r = env.transfer_ok(&["cp", "GitHub", "--to-vault", "shared", "--use", "personal"]);

    assert!(r.stdout.contains("copied"), "{}", r.stdout);
    for vault in ["personal", "shared"] {
        let got = env.cmd_ok(&["show", "GitHub", "--use", vault]);
        assert!(got.stdout.contains("hunter2"), "{vault}: {}", got.stdout);
    }
}

// A usage error, and nothing unlocked.
#[test]
fn mv_requires_the_to_vault_flag() {
    let env = two_vaults();
    env.add("personal", "GitHub", "hunter2");
    let p = FakePrompter::new();

    for verb in ["mv", "cp"] {
        let r = env.run_with(&[verb, "GitHub", "--use", "personal"], &p);
        assert_eq!(r.code, ExitCode::Usage, "{verb}: {}", r.stderr);
        assert!(r.stderr.contains("--to-vault"), "{verb}: {}", r.stderr);
    }
    assert!(p.unlock_requests().is_empty());
}

// Nothing is decrypted: the
// source was never unlocked, and nothing was committed anywhere.
#[test]
fn mv_to_an_unregistered_vault_fails_cleanly() {
    let env = two_vaults();
    env.add("personal", "GitHub", "hunter2");
    let before = (env.commits_in("personal"), env.commits_in("shared"));
    let p = FakePrompter::new();

    let r = env.run_with(
        &["mv", "GitHub", "--to-vault", "ghost", "--use", "personal"],
        &p,
    );

    assert_eq!(r.code, ExitCode::NotFound, "{}", r.stderr);
    assert!(r.stderr.contains("ghost"), "{}", r.stderr);
    assert!(p.unlock_requests().is_empty(), "the source was unlocked");
    assert_eq!(
        (env.commits_in("personal"), env.commits_in("shared")),
        before
    );
    assert!(env.titles_in("personal").contains("GitHub"));
}

#[test]
fn mv_to_its_own_source_vault_is_rejected() {
    let env = two_vaults();
    env.add("personal", "GitHub", "hunter2");
    let before = env.commits_in("personal");
    let p = FakePrompter::new();

    for verb in ["mv", "cp"] {
        let r = env.run_with(
            &[
                verb,
                "GitHub",
                "--to-vault",
                "personal",
                "--use",
                "personal",
            ],
            &p,
        );
        assert_eq!(r.code, ExitCode::Usage, "{verb}: {}", r.stderr);
    }
    assert!(p.unlock_requests().is_empty(), "unlocked before refusing");
    assert_eq!(env.commits_in("personal"), before);

    // One vault under two names is the same refusal, by id.
    let mut global = env.global();
    let entry = global.vaults["personal"].clone();
    global.vaults.insert("alias".into(), entry);
    env.save_global(&global);
    let r = env.run_with(
        &["mv", "GitHub", "--to-vault", "alias", "--use", "personal"],
        &p,
    );
    assert_eq!(r.code, ExitCode::Usage, "{}", r.stderr);
    assert!(p.unlock_requests().is_empty());
}

// The destination's
// recipient list changed since this device last looked: a no leaves both
// vaults exactly as they were.
#[test]
fn mv_declining_the_trust_check_aborts_through_the_cli() {
    let env = two_vaults();
    env.add("personal", "GitHub", "hunter2");
    env.cmd_ok(&["ls", "--use", "shared"]); // a reviewed baseline
    let shared = env.entry("shared").path;
    commit_routine_change(
        &shared,
        "phone-1",
        &gage::testsupport::keypair(gage::storage::vaultconfig::CREATE_KEY_KIND).1,
    );
    let before = (env.commits_in("personal"), env.commits_in("shared"));

    let p = unlocks_both().with_recipient_answers(&[false]);
    let r = env.run_with(
        &["mv", "GitHub", "--to-vault", "shared", "--use", "personal"],
        &p,
    );

    assert_eq!(r.code, ExitCode::Conflict, "{}", r.stderr);
    assert_eq!(p.recipient_changes().len(), 1);
    assert_eq!(p.recipient_changes()[0].vault, "shared");
    assert_eq!(
        (env.commits_in("personal"), env.commits_in("shared")),
        before
    );
    assert!(env.titles_in("personal").contains("GitHub"));
    assert_eq!(
        env.cmd(&["show", "GitHub", "--use", "shared"]).code,
        ExitCode::NotFound,
        "the destination has the entry after a declined mv"
    );
    assert!(gitrepo::is_clean(&shared).unwrap());
}

// One passphrase each, for the source and for the destination, which
// stamps the copy (ADR-0065); the entry arrives, and the session's own
// index follows. A second move asks for neither again.
#[test]
fn mv_in_a_session_unlocks_the_destination_once() {
    let env = two_vaults();
    env.add("personal", "GitHub", "hunter2");
    env.add("personal", "GitLab", "hunter3");

    let r = env.session_ok(&[
        "use personal",
        PASSPHRASE,
        "ls",
        "mv GitHub --to-vault shared",
        PASSPHRASE,
        "ls",
        "mv GitLab --to-vault shared",
        "exit",
    ]);

    assert_eq!(passphrase_prompts(&r), 2, "{}{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("moved"), "{}", r.stdout);
    assert!(r.stdout.contains("shared"), "{}", r.stdout);
    // The second `ls` ran from the updated index: the entry's row (a
    // title followed by its column gap) is gone after the "moved" line, and
    // was there before it.
    let (first, rest) = r.stdout.split_once("moved").unwrap();
    let second = rest.split_once('\n').unwrap().1;
    assert!(first.contains("GitHub  "), "{first}");
    assert!(!second.contains("GitHub  "), "{second}");
    let got = env.cmd_ok(&["show", "GitHub", "--use", "shared"]);
    assert!(got.stdout.contains("hunter2"), "{}", got.stdout);
}
