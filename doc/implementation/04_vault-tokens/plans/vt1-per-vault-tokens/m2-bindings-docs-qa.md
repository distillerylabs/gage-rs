[index](index.md) · [M0](m0-library.md) · [M1](m1-cli.md) · **M2** · [#285](https://github.com/distillerylabs/gage-rs/issues/285)

# M2: Bindings, docs, QA

> **Recommended model: Sonnet.** Additive binding calls over tested library
> functions, and docs for shipped behavior.

## Goal

gage-ios can offer a per-vault token in Settings and when joining a vault, and
the docs describe the feature as it shipped.

## Depends on

M1.

## Design references

- [index](index.md): resolved decisions.
- [ADR-0063](../../../../decisions/0063-what-crosses-the-bindings.md): a token
  goes in and never comes back out.
- `crates/gage-ffi/src/lib.rs`: `save_remote_token`, `check_remote_token`,
  `clone_vault`, `init_vault`.

## Decisions to make first (settled)

1. **`clone_vault` and `init_vault` gain an optional token** rather than
   second functions. gage-ios must change its calls when it takes the release.
2. **`Vault.save_token` doesn't check the token.** The app calls
   `check_remote_token` first, as it does for a host's token.
3. **`init_vault` checks its token before making anything, and stores it
   after.** If the file can't be written then, the call still returns the
   vault and warns with `AuthLoginVault`: an error would lose the recovery
   key.

## Tasks (tests first)

- [x] **`Vault.save_token(token)`, `Vault.remove_token()` and
  `Vault.has_own_token()`.**
  - Tests: a saved token is the one a sync sends, removing it returns to the
    host's, and no call returns a token. A vault with no token-taking remote
    is refused.
- [x] **An optional token on `clone_vault` and `init_vault`.**
  - Tests: it is sent and stored for the vault only, and a failure leaves
    none behind. `None` behaves as before.
- [x] **`remove_vault`** deletes the vault's tokens (a test through the
  bindings).
- [x] **User docs:** `git-and-auth.md`, `configuration.md`, `vaults.md` and
  `command-reference.md` in `doc/cli/`. They no longer say two vaults on a
  host must share a token.
- [x] **Design docs:** the remote authentication section of
  `gage-cli-design.md`, `security-model.md`, and `crates/gage-ffi/README.md`.
- [x] **ADR-0020 and ADR-0082** point to ADR-0088.
- [x] **QA:** `scripts/qa/scenarios/12-auth.sh` covers file modes, status,
  logout and vault removal for a vault token.
- [x] **Issue #187** gets a comment that there are now two kinds of token to
  store.
- [x] **The PR description** lists what gage-ios must change: the new
  `Remedy` case and the two signatures.

## Definition of done

- Every task above is checked, with its tests green.
- `make lint`, `make test` and `make qa` are clean, and CI is green on all
  three OSes.
- The manual GitHub check in the [index](index.md#process-notes) passes.
