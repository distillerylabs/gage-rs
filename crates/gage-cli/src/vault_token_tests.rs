//! A vault's own token from the command line (ADR-0088): `auth --vault`,
//! `clone --vault-token`, `init --vault-token` and what `vault remove` does
//! with it.

use std::path::PathBuf;

use gage::gittest::{self, Answer, BareRemote, HttpRecorder};
use gage::prompter::FakePrompter;

use crate::exitcode::ExitCode;
use crate::lifecycle_tests::{CliResult, Env, PASSPHRASE};

const HOST: &str = "127.0.0.1";
/// The token for one vault.
const TOKEN: &str = "ghp_VAULTTOKENVALUE0123456789";
/// The token for the host.
const HOST_TOKEN: &str = "ghp_HOSTTOKENVALUE0123456789";

impl Env {
    fn id(&self, name: &str) -> String {
        self.entry(name).id.unwrap().as_str().to_string()
    }

    fn vault_token_path(&self, name: &str, host: &str) -> PathBuf {
        self.dirs
            .state
            .join("vault-tokens")
            .join(self.id(name))
            .join(host)
    }

    fn host_token_path(&self, host: &str) -> PathBuf {
        self.dirs.state.join("tokens").join(host)
    }

    /// A vault `name` whose origin is `url`.
    fn with_origin(&self, name: &str, url: &str) {
        self.init(name, &[]);
        self.ok(&["git", "set-remote", name, url]);
    }

    fn answer(&self, args: &[&str], value: &str) -> CliResult {
        self.run_with(args, &FakePrompter::new().with_value(value))
    }

    /// Stores `HOST_TOKEN` for `host`, unchecked.
    fn host_token(&self, host: &str) {
        let dir = self.dirs.state.join("tokens");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(host);
        gage::sync::remoteauth::save(&self.dirs, host, HOST_TOKEN).unwrap();
        assert!(path.exists());
    }
}

fn granting(token: &str, push: bool) -> HttpRecorder {
    HttpRecorder::start(Answer::Grant {
        token: token.into(),
        push,
    })
}

fn sent(recorder: &HttpRecorder, token: &str) -> bool {
    recorder
        .authorizations()
        .contains(&gittest::basic("gage", token))
}

fn assert_no_token(r: &CliResult) {
    for token in [TOKEN, HOST_TOKEN] {
        assert!(!r.stdout.contains(token), "{}", r.stdout);
        assert!(!r.stderr.contains(token), "{}", r.stderr);
    }
}

// auth login --vault

#[test]
fn login_vault_stores_for_that_vault_whichever_is_current() {
    let env = Env::new();
    let recorder = granting(TOKEN, true);
    let url = recorder.url("me/work.git");
    env.with_origin("work", &url);
    env.init("personal", &[]);
    env.ok(&["vault", "set-default", "personal"]);
    env.host_token(HOST);

    let r = env.answer(&["auth", "login", "--vault", "work"], TOKEN);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert_eq!(
        r.stdout,
        format!(
            "gage: stored a token for vault \"work\" on {HOST}; it can read and push to {url}\n"
        )
    );
    assert_eq!(
        std::fs::read_to_string(env.vault_token_path("work", HOST)).unwrap(),
        TOKEN
    );
    assert_eq!(
        std::fs::read_to_string(env.host_token_path(HOST)).unwrap(),
        HOST_TOKEN
    );
    assert!(sent(&recorder, TOKEN) && !sent(&recorder, HOST_TOKEN));
    assert_no_token(&r);
}

#[test]
fn login_vault_refused_stores_nothing() {
    let env = Env::new();
    let recorder = granting("ghp_another", true);
    env.with_origin("work", &recorder.url("me/work.git"));

    let r = env.answer(&["auth", "login", "--vault", "work"], TOKEN);

    assert_eq!(r.code, ExitCode::LockedOrAuth, "{}", r.stderr);
    for want in [HOST, "refused", "not stored"] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
    assert!(!env.vault_token_path("work", HOST).exists());
    assert_no_token(&r);
}

#[test]
fn login_vault_read_only_warns_and_offline_stores_unchecked() {
    let env = Env::new();
    let recorder = granting(TOKEN, false);
    env.with_origin("work", &recorder.url("me/work.git"));
    let r = env.answer(&["auth", "login", "--vault", "work"], TOKEN);
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(r.stderr.contains("not push"), "{}", r.stderr);
    assert!(env.vault_token_path("work", HOST).exists());

    env.with_origin("away", &gittest::refused_url());
    let r = env.answer(&["auth", "login", "--vault", "away"], TOKEN);
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(r.stderr.contains("unchecked"), "{}", r.stderr);
    assert!(env.vault_token_path("away", HOST).exists());
}

#[test]
fn login_vault_usage_errors() {
    let env = Env::new();
    let remote = gittest::new_bare_remote();
    env.init("bare", &[]);
    env.with_origin("local", remote.path().to_str().unwrap());
    env.with_origin("ssh", "git@github.com:me/v.git");

    // Nothing is asked: the prompter has no answer to give.
    let ask = FakePrompter::new();
    for name in ["bare", "local", "ssh"] {
        let r = env.run_with(&["auth", "login", "--vault", name], &ask);
        assert_eq!(r.code, ExitCode::Usage, "{name}: {}", r.stderr);
        assert!(r.stderr.contains(name), "{}", r.stderr);
    }
    let r = env.run_with(&["auth", "login", "--vault", "nope"], &ask);
    assert_ne!(r.code, ExitCode::Success);
    assert!(r.stderr.contains("nope"), "{}", r.stderr);
    for verb in ["login", "status", "logout"] {
        let r = env.run_with(
            &["auth", verb, "--vault", "bare", "--host", "github.com"],
            &ask,
        );
        assert_eq!(r.code, ExitCode::Usage, "{verb}: {}", r.stderr);
    }
    assert!(!env.dirs.state.join("vault-tokens").exists());
}

#[test]
fn login_uses_the_repositorys_origin_over_a_stale_record() {
    let env = Env::new();
    let recorder = granting(TOKEN, true);
    env.with_origin("work", "https://old.example.com/me/v.git");
    gage::sync::gitrepo::set_remote(&env.entry("work").path, &recorder.url("me/v.git")).unwrap();

    let r = env.answer(&["auth", "login", "--vault", "work"], TOKEN);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(env.vault_token_path("work", HOST).exists());
}

// Plain login when the current vault has its own token: the host's is
// still stored, not checked against a vault that won't send it.
#[test]
fn plain_login_says_when_the_current_vault_wont_use_it() {
    let env = Env::new();
    let recorder = granting(TOKEN, true);
    env.with_origin("work", &recorder.url("me/work.git"));
    env.answer(&["auth", "login", "--vault", "work"], TOKEN);
    let before = recorder.requests().len();

    let r = env.answer(&["auth", "login"], HOST_TOKEN);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    for want in ["work", "its own token", "--vault work"] {
        assert!(r.stdout.contains(want), "{want}: {}", r.stdout);
    }
    assert_eq!(recorder.requests().len(), before);
    assert_eq!(
        std::fs::read_to_string(env.host_token_path(HOST)).unwrap(),
        HOST_TOKEN
    );
    assert_no_token(&r);
}

// auth status

#[test]
fn status_lists_host_tokens_then_vault_tokens_by_name() {
    let env = Env::new();
    env.with_origin("zed", "https://github.com/me/zed.git");
    env.with_origin("alpha", "https://github.com/me/alpha.git");
    env.host_token("github.com");
    let gone = gage::storage::vaultconfig::VaultId::new();
    gage::sync::remoteauth::save_for_vault(&env.dirs, &gone, "github.com", TOKEN).unwrap();
    for name in ["zed", "alpha"] {
        let id = env.entry(name).id.unwrap();
        gage::sync::remoteauth::save_for_vault(&env.dirs, &id, "github.com", TOKEN).unwrap();
    }

    let r = env.ok(&["auth", "status"]);

    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(lines.len(), 4, "{}", r.stdout);
    assert_eq!(lines[0], "github.com  configured");
    let unregistered = format!("{}  github.com  configured (not registered)", gone.as_str());
    let mut rest = [
        "alpha  github.com  configured".to_string(),
        "zed  github.com  configured".to_string(),
        unregistered,
    ];
    rest.sort();
    let rest: Vec<String> = rest.iter().map(|l| format!("vault {l}")).collect();
    assert_eq!(lines[1..], rest);
    assert_no_token(&r);
}

#[test]
fn status_vault_says_which_token_it_uses() {
    let env = Env::new();
    env.with_origin("work", "https://github.com/me/work.git");
    let status = |env: &Env| env.ok(&["auth", "status", "--vault", "work"]).stdout;

    assert_eq!(
        status(&env),
        "work  no token for github.com (run `gage auth login --vault work`)\n"
    );
    env.host_token("github.com");
    assert_eq!(status(&env), "work  uses the host's token for github.com\n");
    let id = env.entry("work").id.unwrap();
    gage::sync::remoteauth::save_for_vault(&env.dirs, &id, "github.com", TOKEN).unwrap();
    assert_eq!(status(&env), "work  uses its own token for github.com\n");

    env.init("bare", &[]);
    let r = env.ok(&["auth", "status", "--vault", "bare"]);
    assert_eq!(r.stdout, "bare  has no remote that takes a token\n");
    let r = env.run(&["auth", "status", "--vault", "nope"]);
    assert_ne!(r.code, ExitCode::Success);
}

// auth logout

#[test]
fn logout_vault_forgets_only_that_vaults_tokens_and_succeeds_twice() {
    let env = Env::new();
    env.with_origin("work", "https://github.com/me/work.git");
    env.with_origin("other", "https://github.com/me/other.git");
    env.host_token("github.com");
    for (name, host) in [
        ("work", "github.com"),
        ("work", "old.example.com"),
        ("other", "github.com"),
    ] {
        let id = env.entry(name).id.unwrap();
        gage::sync::remoteauth::save_for_vault(&env.dirs, &id, host, TOKEN).unwrap();
    }

    let r = env.ok(&["auth", "logout", "--vault", "work"]);

    assert_eq!(
        r.stdout,
        "gage: forgot the token for vault \"work\"; it now uses the host's token for github.com\n"
    );
    assert!(!env.vault_token_path("work", "github.com").exists());
    assert!(!env.vault_token_path("work", "old.example.com").exists());
    assert!(env.vault_token_path("other", "github.com").exists());
    assert!(env.host_token_path("github.com").exists());
    env.ok(&["auth", "logout", "--vault", "work"]);

    env.ok(&["auth", "logout", "--host", "github.com"]);
    let r = env.ok(&["auth", "logout", "--vault", "work"]);
    assert!(r.stdout.contains("no token for github.com"), "{}", r.stdout);
}

#[test]
fn logout_vault_works_with_no_remote() {
    let env = Env::new();
    env.init("bare", &[]);
    let r = env.ok(&["auth", "logout", "--vault", "bare"]);
    assert_eq!(r.stdout, "gage: forgot the token for vault \"bare\"\n");
}

// clone --vault-token

/// A vault published to a bare repository, served over HTTP to whoever
/// holds `TOKEN`.
fn served_vault() -> (Env, BareRemote, HttpRecorder) {
    let env = Env::new();
    let origin = gittest::new_bare_remote();
    env.init("source", &["--remote", origin.path().to_str().unwrap()]);
    let recorder = HttpRecorder::start(Answer::Serve {
        token: TOKEN.into(),
        repo: origin.path().into(),
    });
    (env, origin, recorder)
}

#[test]
fn clone_vault_token_clones_past_the_hosts_and_later_syncs_use_it() {
    let (_source, _origin, recorder) = served_vault();
    let env = Env::new();
    env.host_token(HOST);
    let url = recorder.url("me/vault.git");

    let r = env.answer(&["clone", "--vault-token", &url], TOKEN);

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(
        r.stdout.contains("stored a token for vault \"vault\""),
        "{}",
        r.stdout
    );
    assert_eq!(
        std::fs::read_to_string(env.vault_token_path("vault", HOST)).unwrap(),
        TOKEN
    );
    assert_eq!(
        std::fs::read_to_string(env.host_token_path(HOST)).unwrap(),
        HOST_TOKEN
    );
    assert_no_token(&r);
    assert!(!sent(&recorder, HOST_TOKEN));

    let before = recorder.requests().len();
    let r = env.run(&["pull", "-u", "vault"]);
    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(recorder.requests().len() > before);
    assert!(!sent(&recorder, HOST_TOKEN));
}

#[test]
fn a_refused_clone_token_leaves_nothing() {
    let (_source, _origin, recorder) = served_vault();
    let env = Env::new();
    let url = recorder.url("me/vault.git");

    let r = env.answer(&["clone", "--vault-token", &url], "ghp_wrong");

    assert_eq!(r.code, ExitCode::LockedOrAuth, "{}", r.stderr);
    assert!(r.stderr.contains(HOST), "{}", r.stderr);
    assert!(!r.stderr.contains("auth login"), "{}", r.stderr);
    assert!(!r.stderr.contains("ghp_wrong"), "{}", r.stderr);
    assert!(!env.dirs.data.join("vaults").join("vault").exists());
    assert!(env.global().vaults.is_empty());
    assert!(!env.dirs.state.join("vault-tokens").exists());
}

#[test]
fn a_blank_clone_token_uses_the_hosts() {
    let (_source, _origin, recorder) = served_vault();
    let env = Env::new();
    gage::sync::remoteauth::save(&env.dirs, HOST, TOKEN).unwrap();

    let r = env.answer(
        &["clone", "--vault-token", &recorder.url("me/vault.git")],
        "  ",
    );

    assert_eq!(r.code, ExitCode::Success, "{}", r.stderr);
    assert!(!env.dirs.state.join("vault-tokens").exists());
}

#[test]
fn clone_vault_token_needs_a_remote_that_takes_one() {
    let env = Env::new();
    let origin = gittest::new_bare_remote();
    let ask = FakePrompter::new();
    for url in [
        origin.path().to_str().unwrap(),
        "git@github.com:me/v.git",
        "http://example.com/me/v.git",
    ] {
        let r = env.run_with(&["clone", "--vault-token", "--name", "v", url], &ask);
        assert_eq!(r.code, ExitCode::Usage, "{url}: {}", r.stderr);
    }
    assert!(!env.dirs.data.join("vaults").exists());
}

// init --vault-token

#[test]
fn init_vault_token_asks_even_with_a_host_token_and_stores_for_the_vault() {
    let env = Env::new();
    env.host_token(HOST);
    let recorder = granting(TOKEN, true);
    let url = recorder.url("me/vault.git");
    let prompter = FakePrompter::new()
        .with_passphrase(PASSPHRASE)
        .with_value(TOKEN);

    // The recorder goes no further than the advertisement, so the push
    // itself fails; what is under test is which token it carried.
    let r = env.run_with(
        &[
            "init",
            "work",
            "--no-recovery-key",
            "--remote",
            &url,
            "--vault-token",
        ],
        &prompter,
    );

    assert!(sent(&recorder, TOKEN), "{}", r.stderr);
    assert!(!sent(&recorder, HOST_TOKEN));
    assert_eq!(
        std::fs::read_to_string(env.vault_token_path("work", HOST)).unwrap(),
        TOKEN
    );
    assert_eq!(
        std::fs::read_to_string(env.host_token_path(HOST)).unwrap(),
        HOST_TOKEN
    );
    assert!(
        r.stdout.contains("stored a token for vault \"work\""),
        "{}",
        r.stdout
    );
    assert_no_token(&r);
}

#[test]
fn a_blank_init_vault_token_pushes_with_the_hosts() {
    let env = Env::new();
    env.host_token(HOST);
    let recorder = granting(HOST_TOKEN, true);
    let prompter = FakePrompter::new()
        .with_passphrase(PASSPHRASE)
        .with_value("");

    env.run_with(
        &[
            "init",
            "work",
            "--no-recovery-key",
            "--remote",
            &recorder.url("me/vault.git"),
            "--vault-token",
        ],
        &prompter,
    );

    assert!(sent(&recorder, HOST_TOKEN));
    assert!(!env.dirs.state.join("vault-tokens").exists());
}

#[test]
fn init_vault_token_needs_a_remote_that_takes_one() {
    let env = Env::new();
    let origin = gittest::new_bare_remote();
    let ask = FakePrompter::new();
    let base = ["init", "work", "--no-recovery-key", "--vault-token"];
    for remote in [
        None,
        Some(origin.path().to_str().unwrap()),
        Some("git@github.com:me/v.git"),
    ] {
        let mut args = base.to_vec();
        if let Some(remote) = remote {
            args.extend(["--remote", remote]);
        }
        let r = env.run_with(&args, &ask);
        assert_eq!(r.code, ExitCode::Usage, "{remote:?}: {}", r.stderr);
    }
    assert!(env.global().vaults.is_empty());
    assert!(!env.dirs.data.join("vaults").exists());
}

// vault remove

#[test]
fn vault_remove_deletes_the_vaults_tokens_and_keeps_the_hosts() {
    let env = Env::new();
    env.with_origin("work", "https://github.com/me/work.git");
    env.host_token("github.com");
    let id = env.entry("work").id.unwrap();
    gage::sync::remoteauth::save_for_vault(&env.dirs, &id, "github.com", TOKEN).unwrap();

    env.ok(&["vault", "remove", "work"]);

    assert!(
        !env.dirs
            .state
            .join("vault-tokens")
            .join(id.as_str())
            .exists()
    );
    assert!(env.host_token_path("github.com").exists());
}

#[test]
fn vault_remove_keeps_tokens_another_registration_shares() {
    let env = Env::new();
    env.with_origin("work", "https://github.com/me/work.git");
    let id = env.entry("work").id.unwrap();
    let mut global = env.global();
    let twin = env.entry("work");
    global.register("twin", twin).unwrap();
    env.save_global(&global);
    gage::sync::remoteauth::save_for_vault(&env.dirs, &id, "github.com", TOKEN).unwrap();

    env.ok(&["vault", "remove", "work"]);

    assert!(env.vault_token_path("twin", "github.com").exists());
}
