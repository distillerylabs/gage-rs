use super::*;

/// A fresh machine's directories.
fn machine() -> (tempfile::TempDir, Dirs) {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: root.path().join("config").join("gage"),
        data: root.path().join("data").join("gage"),
        state: root.path().join("state").join("gage"),
    };
    (root, dirs)
}

#[test]
fn store_writes_the_token_under_state_at_0600() {
    let (_root, dirs) = machine();
    save(&dirs, "github.com", "ghp_example").unwrap();

    let path = paths::token_file_path(&dirs, "github.com").unwrap();
    // Under the state root, not config: dotfile managers sync config by
    // convention, and a token is disposable and machine-local.
    assert_eq!(path, dirs.state.join("tokens").join("github.com"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let dir_mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o700);
    }
    assert_eq!(&*load(&dirs, "github.com").unwrap(), "ghp_example");
}

// Windows doesn't model the mode
// bits (see `load`), so this runs on Unix only.
#[cfg(unix)]
#[test]
fn load_refuses_a_token_others_can_read() {
    use std::os::unix::fs::PermissionsExt;
    let (_root, dirs) = machine();
    save(&dirs, "github.com", "ghp_example").unwrap();
    let path = paths::token_file_path(&dirs, "github.com").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    let err = load(&dirs, "github.com").unwrap_err();
    assert!(
        matches!(err, Error::InsecureToken { mode: 0o644, .. }),
        "{err}"
    );
    assert_eq!(err.kind(), ErrorKind::LockedOrAuth);
    assert!(!err.to_string().contains("ghp_example"), "{err}");
    assert_eq!(
        err.remedy(),
        Some(crate::error::Remedy::AuthLoginAgain {
            host: "github.com".into()
        }),
        "{err}"
    );
}

#[test]
fn logout_forgets_the_token_and_is_safe_twice() {
    let (_root, dirs) = machine();
    save(&dirs, "github.com", "ghp_example").unwrap();
    remove(&dirs, "github.com").unwrap();
    assert!(matches!(
        load(&dirs, "github.com"),
        Err(Error::NoToken { .. })
    ));
    remove(&dirs, "github.com").unwrap();
}

#[test]
fn two_vaults_on_one_host_share_one_token() {
    let (_root, dirs) = machine();
    save(&dirs, "github.com", "ghp_shared").unwrap();

    for url in [
        "https://github.com/me/work-vault.git",
        "https://github.com/me/personal-vault.git",
    ] {
        match method(&dirs, url, None).unwrap() {
            Method::Token {
                host,
                token,
                source,
            } => {
                assert_eq!(host, "github.com");
                assert_eq!(&*token, "ghp_shared");
                assert_eq!(source, TokenSource::Host);
            }
            other => panic!("{url}: {other:?}"),
        }
    }
    // A different host is a different token, and doesn't borrow this one.
    assert_eq!(
        method(&dirs, "https://gitlab.com/me/other.git", None).unwrap(),
        Method::Anonymous {
            host: "gitlab.com".into()
        }
    );
}

#[test]
fn host_reads_both_remote_spellings() {
    for (url, want) in [
        ("https://github.com/me/vault.git", "github.com"),
        (
            "https://git.example.internal:8443/me/vault.git",
            "git.example.internal",
        ),
        ("git@github.com:me/vault.git", "github.com"),
        (
            "ssh://git@git.example.internal/me/vault.git",
            "git.example.internal",
        ),
        // A local path has no host; tests and USB-drive vaults use these.
        ("/tmp/remote.git", ""),
        ("file:///tmp/remote.git", ""),
        (r"C:\vaults\remote.git", ""),
        ("C:/vaults/remote.git", ""),
        ("./relative/remote.git", ""),
    ] {
        assert_eq!(host(url).unwrap(), want, "{url}");
    }
    let err = host("https://").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Usage, "{err}");
}

#[test]
fn token_host_only_names_http_hosts() {
    for (url, want) in [
        ("https://github.com/me/vault.git", "github.com"),
        (
            "https://git.example.internal:8080/me/vault.git",
            "git.example.internal",
        ),
        ("http://127.0.0.1:8080/me/vault.git", "127.0.0.1"),
        // No token will be sent there, so none is worth asking for.
        ("http://git.example.internal:8080/me/vault.git", ""),
        ("git@github.com:me/vault.git", ""),
        ("ssh://git@git.example.internal/me/vault.git", ""),
        ("/tmp/remote.git", ""),
    ] {
        assert_eq!(token_host(url).unwrap(), want, "{url}");
    }
}

#[test]
fn ssh_remote_needing_ssh_config_fails_with_the_real_reason() {
    let (_root, dirs) = machine();
    let err = method(&dirs, "git@internal:secrets/work-vault.git", None).unwrap_err();
    assert!(matches!(err, Error::SshConfigAlias { .. }), "{err}");
    assert_eq!(err.kind(), ErrorKind::Usage);
    let msg = err.to_string();
    assert!(msg.contains("~/.ssh/config"), "{msg}");
    assert_eq!(err.remedy(), Some(crate::error::Remedy::UseHttps), "{msg}");
}

// Whether an agent is running
// differs per machine and CI runner, so this pins which path resolving
// took, never the outcome: an agent credential, or an error naming
// ssh-agent. Never the alias refusal, never "unsupported".
#[test]
fn ssh_remote_with_a_real_host_is_attempted() {
    let (_root, dirs) = machine();
    match method(&dirs, "git@github.com:me/vault.git", None) {
        Ok(Method::SshAgent { host, user }) => {
            assert_eq!((host.as_str(), user.as_str()), ("github.com", "git"));
            // What the credentials callback will hand libgit2.
            git2::Cred::ssh_key_from_agent(&user).unwrap();
        }
        Ok(other) => panic!("an SSH remote resolved to {other:?}"),
        Err(e) => {
            assert!(matches!(e, Error::SshAgent { .. }), "{e}");
            assert!(e.to_string().contains("ssh-agent"), "{e}");
        }
    }
}

#[test]
fn store_refuses_an_empty_token() {
    let (_root, dirs) = machine();
    for token in ["", "   ", "\n"] {
        let err = save(&dirs, "github.com", token).unwrap_err();
        assert!(matches!(err, Error::EmptyToken), "{token:?}");
        assert_eq!(err.kind(), ErrorKind::Usage);
    }
    assert!(!paths::tokens_dir(&dirs).join("github.com").exists());
}

#[test]
fn host_cannot_escape_the_tokens_directory() {
    let (root, dirs) = machine();
    for host in ["../../etc/cron.d/x", "..", "", "a/b", "."] {
        assert!(save(&dirs, host, "tok").is_err(), "{host:?}");
        assert!(load(&dirs, host).is_err(), "{host:?}");
        assert!(remove(&dirs, host).is_err(), "{host:?}");
    }
    assert!(!root.path().join("etc").exists());
}

#[test]
fn an_auth_failure_offers_a_login_for_its_host() {
    use crate::error::{HasKind, Remedy};
    use crate::sync::syncerr;
    let refused = || syncerr::Error::new(syncerr::Kind::Auth, "401");
    assert_eq!(
        refused().annotate_auth("github.com").remedy(),
        Some(Remedy::AuthLogin {
            host: "github.com".into()
        })
    );
    // A local path has no token to be wrong.
    let local = refused().annotate_auth("");
    assert_eq!(local.remedy(), None);
    assert!(local.to_string().contains("path"), "{local}");
}

#[test]
fn hosts_lists_every_stored_host_sorted() {
    let (_root, dirs) = machine();
    assert!(hosts(&dirs).unwrap().is_empty());
    save(&dirs, "gitlab.com", "a").unwrap();
    save(&dirs, "github.com", "b").unwrap();
    assert_eq!(hosts(&dirs).unwrap(), ["github.com", "gitlab.com"]);
}

#[test]
fn a_local_remote_offers_nothing() {
    let (_root, dirs) = machine();
    assert_eq!(
        method(&dirs, "/tmp/remote.git", None).unwrap(),
        Method::Local
    );
}

#[test]
fn a_methods_debug_never_shows_the_token() {
    for source in [
        TokenSource::Host,
        TokenSource::Vault {
            name: "work".into(),
        },
        TokenSource::Candidate,
    ] {
        let m = Method::Token {
            host: "h".into(),
            token: Zeroizing::new("tok_secret".into()),
            source,
        };
        assert!(!format!("{m:?}").contains("tok_secret"));
    }
}

// The refusal is a pure function of the target, so the host's tests drive
// both answers; the real `method` passes `cfg!` for the build target.
#[test]
fn a_mobile_target_refuses_an_ssh_remote_before_any_agent_or_alias_check() {
    let (_root, dirs) = machine();
    for remote in [
        "git@github.com:me/vault.git",
        "ssh://git@git.example.internal/me/vault.git",
        // Would be an alias refusal on a desktop; mobile never gets that far.
        "git@internal:secrets/work-vault.git",
    ] {
        let err = method_for(&dirs, remote, None, false).unwrap_err();
        assert!(
            matches!(err, Error::SshUnsupported { .. }),
            "{remote}: {err}"
        );
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.remedy(), Some(crate::error::Remedy::UseHttps), "{err}");
        assert!(err.to_string().contains("HTTPS"), "{err}");
    }
}

#[test]
fn a_mobile_target_still_resolves_https_and_local_remotes() {
    let (_root, dirs) = machine();
    save(&dirs, "github.com", "ghp_example").unwrap();
    assert!(matches!(
        method_for(&dirs, "https://github.com/me/vault.git", None, false),
        Ok(Method::Token { .. })
    ));
    assert!(matches!(
        method_for(&dirs, "https://gitlab.com/me/vault.git", None, false),
        Ok(Method::Anonymous { .. })
    ));
    assert!(matches!(
        method_for(&dirs, "/tmp/remote.git", None, false),
        Ok(Method::Local)
    ));
}

#[test]
fn a_desktop_target_is_unchanged_by_the_mobile_switch() {
    let (_root, dirs) = machine();
    let err = method_for(&dirs, "git@internal:secrets/work-vault.git", None, true).unwrap_err();
    assert!(matches!(err, Error::SshConfigAlias { .. }), "{err}");
}

#[test]
fn ssh_is_supported_exactly_where_the_build_has_it() {
    assert_eq!(
        SSH_SUPPORTED,
        !cfg!(any(target_os = "ios", target_os = "android"))
    );
}

#[test]
fn a_new_remote_may_not_carry_credentials() {
    for url in [
        "https://me:s3cret@github.com/me/vault.git",
        "https://s3cret@github.com/me/vault.git",
        "http://me:s3cret@git.example.internal/me/vault.git",
        "ssh://git:s3cret@git.example.internal/me/vault.git",
    ] {
        let err = check_new_remote(url).unwrap_err();
        assert!(
            matches!(err, Error::CredentialsInUrl { .. }),
            "{url}: {err}"
        );
        assert_eq!(err.kind(), ErrorKind::Usage, "{url}");
        assert!(!err.to_string().contains("s3cret"), "{err}");
    }
}

#[test]
fn a_new_remote_may_name_an_ssh_user() {
    for url in [
        "https://github.com/me/vault.git",
        "git@github.com:me/vault.git",
        "ssh://git@git.example.internal/me/vault.git",
        "/tmp/remote.git",
    ] {
        check_new_remote(url).unwrap();
    }
}

#[test]
fn a_new_remote_must_parse_and_its_error_hides_credentials() {
    assert!(matches!(
        check_new_remote("https://"),
        Err(Error::BadRemote { .. })
    ));
    let err = check_new_remote("https://me:s3cret@bad host/x").unwrap_err();
    assert!(matches!(err, Error::BadRemote { .. }), "{err}");
    assert!(!err.to_string().contains("s3cret"), "{err}");
}

#[test]
fn a_remote_is_shown_without_its_credentials() {
    for (url, want) in [
        (
            "https://me:s3cret@github.com/me/v.git",
            "https://github.com/me/v.git",
        ),
        (
            "https://s3cret@github.com/me/v.git",
            "https://github.com/me/v.git",
        ),
        (
            "ssh://git:s3cret@host.example/me/v.git",
            "ssh://host.example/me/v.git",
        ),
        (
            "ssh://git@host.example/me/v.git",
            "ssh://git@host.example/me/v.git",
        ),
        ("git@github.com:me/v.git", "git@github.com:me/v.git"),
        ("/tmp/remote.git", "/tmp/remote.git"),
    ] {
        assert_eq!(redacted(url), want);
    }
}

#[test]
fn a_token_travels_only_over_https_or_loopback() {
    for (url, want) in [
        ("https://github.com/me/v.git", true),
        ("http://github.com/me/v.git", false),
        ("HTTP://GitHub.com/me/v.git", false),
        ("http://192.168.1.10/me/v.git", false),
        ("http://127.0.0.1:8080/me/v.git", true),
        ("http://127.8.8.8/me/v.git", true),
        ("http://[::1]:8080/me/v.git", true),
        ("http://localhost:8080/me/v.git", true),
        ("http://localhost.example/me/v.git", false),
        ("not a url", false),
    ] {
        assert_eq!(token_may_travel_to(url), want, "{url}");
    }
}

// --- a vault's own token (ADR-0088) -------------------------------------------

fn scope(name: &str) -> VaultScope {
    VaultScope {
        id: VaultId::new(),
        name: name.into(),
    }
}

const URL: &str = "https://github.com/me/vault.git";

/// The token `method` offers `URL` for `vault`, and whose it is.
fn offered(dirs: &Dirs, vault: &VaultScope) -> (String, TokenSource) {
    match method(dirs, URL, Some(vault)).unwrap() {
        Method::Token { token, source, .. } => (token.to_string(), source),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_vault_token_round_trips_trimmed_in_private_files() {
    let (_root, dirs) = machine();
    let work = scope("work");
    save_for_vault(&dirs, &work.id, "github.com", " tok_work\n").unwrap();

    assert_eq!(
        &*load_for_vault(&dirs, &work, "github.com").unwrap(),
        "tok_work"
    );
    let path = paths::vault_token_file_path(&dirs, &work.id, "github.com").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "tok_work");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&paths::vault_tokens_dir(&dirs, &work.id)), 0o700);
        assert_eq!(mode(&paths::vault_tokens_root(&dirs)), 0o700);
    }
    // It is the vault's, not the host's.
    assert!(matches!(
        load(&dirs, "github.com"),
        Err(Error::NoToken { .. })
    ));
}

#[test]
fn an_empty_vault_token_is_refused() {
    let (_root, dirs) = machine();
    for token in ["", " \n"] {
        let err = save_for_vault(&dirs, &VaultId::new(), "github.com", token).unwrap_err();
        assert!(matches!(err, Error::EmptyToken), "{token:?}");
    }
    assert!(!paths::vault_tokens_root(&dirs).exists());
}

#[test]
fn a_vault_tokens_host_cannot_escape_its_directory() {
    let (root, dirs) = machine();
    let work = scope("work");
    for host in ["../../etc/cron.d/x", "..", "", "a/b", "."] {
        assert!(save_for_vault(&dirs, &work.id, host, "tok").is_err());
        assert!(load_for_vault(&dirs, &work, host).is_err(), "{host:?}");
    }
    assert!(!root.path().join("etc").exists());
}

#[cfg(unix)]
fn loosen(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

// An error from the lookup too, with the host's token there to be fallen
// back to: the vault's token is the one that needs fixing.
#[cfg(unix)]
#[test]
fn a_vault_token_others_can_read_is_an_error_not_a_fallback() {
    let (_root, dirs) = machine();
    let work = scope("work");
    save(&dirs, "github.com", "tok_host").unwrap();
    save_for_vault(&dirs, &work.id, "github.com", "tok_work").unwrap();
    loosen(&paths::vault_token_file_path(&dirs, &work.id, "github.com").unwrap());

    for err in [
        load_for_vault(&dirs, &work, "github.com").unwrap_err(),
        method(&dirs, URL, Some(&work)).unwrap_err(),
    ] {
        assert!(
            matches!(err, Error::InsecureToken { mode: 0o644, .. }),
            "{err}"
        );
        assert_eq!(err.kind(), ErrorKind::LockedOrAuth);
        assert_eq!(
            err.remedy(),
            Some(Remedy::AuthLoginVault {
                vault: "work".into(),
                host: "github.com".into()
            })
        );
        assert!(!format!("{err} {err:?}").contains("tok_work"), "{err:?}");
    }
}

#[test]
fn removing_a_vaults_tokens_takes_every_host_and_nothing_elses() {
    let (_root, dirs) = machine();
    let (work, home) = (scope("work"), scope("home"));
    save(&dirs, "github.com", "tok_host").unwrap();
    save_for_vault(&dirs, &work.id, "github.com", "a").unwrap();
    save_for_vault(&dirs, &work.id, "gitlab.com", "b").unwrap();
    save_for_vault(&dirs, &home.id, "github.com", "tok_home").unwrap();

    remove_for_vault(&dirs, &work.id).unwrap();
    remove_for_vault(&dirs, &work.id).unwrap();

    assert!(!paths::vault_tokens_dir(&dirs, &work.id).exists());
    assert_eq!(
        vault_tokens(&dirs).unwrap(),
        [(home.id.clone(), "github.com".to_string())]
    );
    assert_eq!(&*load(&dirs, "github.com").unwrap(), "tok_host");
}

#[test]
fn the_two_listings_never_mix() {
    let (_root, dirs) = machine();
    assert!(vault_tokens(&dirs).unwrap().is_empty());
    let (a, b) = (VaultId::new(), VaultId::new());
    save(&dirs, "example.com", "tok").unwrap();
    for (id, host) in [(&a, "gitlab.com"), (&a, "github.com"), (&b, "github.com")] {
        save_for_vault(&dirs, id, host, "tok").unwrap();
    }
    // Neither a stray directory nor an interrupted write is a token.
    std::fs::create_dir(paths::vault_tokens_root(&dirs).join("notes")).unwrap();
    std::fs::write(paths::vault_tokens_dir(&dirs, &a).join(".x.tmp-1"), "").unwrap();

    assert_eq!(hosts(&dirs).unwrap(), ["example.com"]);
    let mut want = vec![
        (a.clone(), "github.com".to_string()),
        (a, "gitlab.com".to_string()),
        (b, "github.com".to_string()),
    ];
    want.sort();
    assert_eq!(vault_tokens(&dirs).unwrap(), want);
}

#[test]
fn the_lookup_goes_vault_then_host_then_anonymous() {
    let (_root, dirs) = machine();
    let work = scope("work");
    assert_eq!(
        method(&dirs, URL, Some(&work)).unwrap(),
        Method::Anonymous {
            host: "github.com".into()
        }
    );
    save(&dirs, "github.com", "tok_host").unwrap();
    assert_eq!(
        offered(&dirs, &work),
        ("tok_host".into(), TokenSource::Host)
    );
    save_for_vault(&dirs, &work.id, "github.com", "tok_work").unwrap();
    assert_eq!(
        offered(&dirs, &work),
        (
            "tok_work".into(),
            TokenSource::Vault {
                name: "work".into()
            }
        )
    );
    // Another vault's, or no vault's, lookup never sees it.
    assert_eq!(
        offered(&dirs, &scope("home")),
        ("tok_host".into(), TokenSource::Host)
    );
    assert!(matches!(
        method(&dirs, URL, None).unwrap(),
        Method::Token {
            source: TokenSource::Host,
            ..
        }
    ));
}

#[test]
fn an_empty_vault_token_file_falls_back_to_the_hosts() {
    let (_root, dirs) = machine();
    let work = scope("work");
    save(&dirs, "github.com", "tok_host").unwrap();
    save_for_vault(&dirs, &work.id, "github.com", "tok_work").unwrap();
    // Emptied in place, so its mode stays private.
    let path = paths::vault_token_file_path(&dirs, &work.id, "github.com").unwrap();
    std::fs::write(path, "\n").unwrap();
    assert_eq!(
        offered(&dirs, &work),
        ("tok_host".into(), TokenSource::Host)
    );
}

// A remote moved to another host takes that host's token, not the one the
// vault had for the old host.
#[test]
fn a_vault_token_for_another_host_is_not_used() {
    let (_root, dirs) = machine();
    let work = scope("work");
    save_for_vault(&dirs, &work.id, "gitlab.com", "tok_gitlab").unwrap();
    assert_eq!(
        method(&dirs, URL, Some(&work)).unwrap(),
        Method::Anonymous {
            host: "github.com".into()
        }
    );
    save(&dirs, "github.com", "tok_host").unwrap();
    assert_eq!(
        offered(&dirs, &work),
        ("tok_host".into(), TokenSource::Host)
    );
}

#[test]
fn undoing_a_replaced_token_restores_exactly_what_was_there() {
    let (_root, dirs) = machine();
    let work = scope("work");
    let host = "github.com";

    let first = replace_for_vault(&dirs, &work.id, host, "tok_new").unwrap();
    assert_eq!(&*load_for_vault(&dirs, &work, host).unwrap(), "tok_new");
    first.undo().unwrap();
    assert!(!paths::vault_tokens_dir(&dirs, &work.id).exists());

    save_for_vault(&dirs, &work.id, "gitlab.com", "tok_other").unwrap();
    replace_for_vault(&dirs, &work.id, host, "tok_new")
        .unwrap()
        .undo()
        .unwrap();
    assert_eq!(
        vault_tokens(&dirs).unwrap(),
        [(work.id.clone(), "gitlab.com".to_string())]
    );

    save_for_vault(&dirs, &work.id, host, "tok_old").unwrap();
    #[cfg(unix)]
    loosen(&paths::vault_token_file_path(&dirs, &work.id, host).unwrap());
    replace_for_vault(&dirs, &work.id, host, "tok_new")
        .unwrap()
        .undo()
        .unwrap();
    // The undo doesn't hide that others could read the earlier one.
    #[cfg(unix)]
    assert!(matches!(
        load_for_vault(&dirs, &work, host),
        Err(Error::InsecureToken { mode: 0o644, .. })
    ));
    let path = paths::vault_token_file_path(&dirs, &work.id, host).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "tok_old");
}
