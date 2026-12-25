[index](index.md) · **M0** · [M1](m1-cli.md) · [M2](m2-bindings-docs-qa.md) · [#283](https://github.com/distillerylabs/gage-rs/issues/283)

# M0: Library, ADR and spec

> **Recommended model: Opus.** This milestone decides which credential is sent
> to which host. A mistake sends the wrong token or hides an expired one, and
> the existing tests would not notice.

## Goal

The library can store a token for one vault, and every fetch, push and access
check for that vault uses it, falling back to the host's token when it has
none. A clone can take a token and store it for the new vault. No frontend
sets a vault token yet, so behavior is unchanged for users.

## Depends on

The parent branch `282-per-vault-tokens` (these docs).

## Design references

- [index](index.md): resolved decisions.
- ADRs [0006](../../../../decisions/0006-vault-id-keying.md),
  [0020](../../../../decisions/0020-remote-auth.md),
  [0075](../../../../decisions/0075-token-over-https-only.md),
  [0078](../../../../decisions/0078-failed-registration-rollback.md),
  [0079](../../../../decisions/0079-access-remedy-is-never-shadowed.md),
  [0080](../../../../decisions/0080-remote-access-check.md) and
  [0082](../../../../decisions/0082-removing-a-vault-from-a-device.md).
- `crates/gage/src/sync/remoteauth.rs`: `save`, `load`, `remove`, `hosts`,
  `method`, `Method`.
- `crates/gage/src/sync/gitrepo/remote.rs`: `RemoteOptions`, `Op::fail`.
- `crates/gage/src/sync/remotesync.rs`: `GitSyncer`.
- `crates/gage/src/gittest`: `HttpRecorder`, which records what was sent.

## Decisions to make first (settled)

1. **How the vault reaches the lookup.** `RemoteOptions::for_vault(id, name)`
   sets an optional scope, which `fetch` and `push` pass to
   `remoteauth::method`. The name is only for the remedy. `GitSyncer` carries
   both.
2. **How a refusal names its fix.** `Method::Token` records whether its token
   is the vault's, the host's or a candidate being tried. A refused or loose
   vault token gives the new `Remedy::AuthLoginVault { vault, host }`, which
   counts in `Remedy::fixes_remote_access`.
3. **How a clone takes a token.** A separate `Vault::clone_remote_with_token`
   takes `Option<&str>`, and `clone_remote` calls it with `None`. The token
   stays out of `CloneSpec`, whose `Debug` would print it.
4. **When a clone stores it.** After the cloned config gives the vault id and
   before the registration is saved, under the registry's lock. If
   registering fails, the token that was there before is put back, or the
   new one is removed.
5. **Shared vault ids.** Two registrations of one vault id share its token.
   One helper answers "does another registration have this id?" for both
   `remove_from_device` and the CLI's `vault remove`.

## Tasks (tests first)

- [x] **Paths.**
  - Tests: `vault_token_file_path` gives
    `vault-tokens/<vault-id>/<host>`; every host `token_file_path` refuses is
    refused here too.
  - Then: add `vault_tokens_dir` and `vault_token_file_path` to
    `storage/paths.rs`, reusing `check_host`.
- [x] **The store.**
  - Tests:
    - Save, load and remove round-trip, trimmed; the file is 0600 and its
      directories 0700.
    - An empty token is refused, and a 0644 file is `InsecureToken`.
    - Removing twice succeeds, and removing one vault's tokens keeps another
      vault's and the host's.
    - `hosts` still lists only host tokens, and the vault listing returns id
      and host pairs.
  - Then: move the file work in `save`, `load` and `remove` into path-based
    helpers, and add `save_for_vault`, `load_for_vault`, `remove_for_vault`
    and the listing.
- [x] **The lookup.**
  - Tests:
    - Vault token first, then the host's, then anonymous.
    - An empty vault token falls back; a loose one is an error.
    - A vault token for another host isn't used.
    - `Debug` never prints a token.
  - Then: give `method` the optional scope.
- [x] **On the wire.**
  - Tests, with `HttpRecorder`:
    - Two vaults on one host each send their own token. Two recorders share a
      host, because the port isn't part of the key.
    - A vault without a token sends the host's.
    - A refused vault token fails as auth with `AuthLoginVault`, and the
      recorder never sees the host's token.
    - `Vault::check_remote(None)` tests the token a sync would send.
  - Then: `RemoteOptions::for_vault`, `GitSyncer`, `remotecheck`, and the
    remedy with its arms in `gage-cli/src/remedy.rs` and `gage-ffi`.
- [x] **Clone with a token.**
  - Tests:
    - The token is sent, and stored for the new vault only.
    - It replaces the host's token for that clone.
    - A refused token, an unsupported `format_version` and a failed
      registration each leave no new token and keep an earlier one.
    - A local or SSH URL with a token is refused before anything is made.
    - A refused candidate offers no "log in to the host" remedy.
  - Then: add `clone_remote_with_token`.
- [x] **Removal.**
  - Tests: `remove_from_device` deletes the vault's tokens and keeps the
    host's. It keeps them when another registration has the same id, and when
    the removal is refused.
  - Then: delete them before unregistering, so a failure can be retried.
- [x] **ADR-0088** and its index entry. It covers the lookup order, the rule
  against falling back from a refused token, and why v4 is amended.
- [x] **`doc/format/v4.md` §3.5** describes the file, and
  `doc/format/README.md` states the exception for new device-local files.

## Definition of done

- Every task above is checked, with its tests green.
- `format_v*` tests and fixtures are unedited.
- `make lint`, `make lint-selftest` and `make test` are clean, and CI is
  green on all three OSes.
