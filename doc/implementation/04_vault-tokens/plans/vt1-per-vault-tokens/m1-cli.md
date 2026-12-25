[index](index.md) · [M0](m0-library.md) · **M1** · [M2](m2-bindings-docs-qa.md) · [#284](https://github.com/distillerylabs/gage-rs/issues/284)

# M1: CLI

> **Recommended model: Sonnet.** The library does the work. This milestone
> adds flags and messages that follow the existing `auth` commands.

## Goal

A person can give a vault its own token, see which token a vault uses, and
forget it, and can clone or create a vault with its own token in one command.

## Depends on

M0.

## Design references

- [index](index.md): resolved decisions.
- `crates/gage-cli/src/commands/auth.rs`, `clone.rs`, `init.rs`
  (`ensure_remote_token`) and `vault.rs` (`remove`).
- `crates/gage-cli/src/remedy.rs`, and the `--use` value completion.
- ADR-0080 for how `login` treats refused, read-only and offline checks.

## Decisions to make first (proposed, for review)

1. **`logout --vault NAME` forgets all of the vault's tokens**, on every
   host, so changing the remote can't leave one behind unseen.
2. **`login --vault NAME` needs a remote that takes a token.** With no
   remote, or a local or SSH one, it is a usage error (exit `2`).
3. **A blank answer to `--vault-token` stores nothing** and carries on with
   the host's token, as `init`'s prompt does today.
4. **`--vault-token` without a token-taking remote is a usage error**, before
   anything is created or asked.

## Tasks (tests first)

- [ ] **`auth login --vault NAME`.**
  - Tests:
    - It stores the token for that vault, whichever vault is current, and
      leaves the host's token alone.
    - It checks against that vault's origin. A refused token is not stored
      (exit `5`), a read-only one warns, and an unreachable host stores it
      unchecked.
    - An unknown vault, no remote, a local or SSH remote, and `--vault` with
      `--host` each fail with exit `2` or the registry's own code.
    - Plain `login` still stores the host's token, and says so when the
      current vault has its own and won't use it.
  - Then: let `current_origin` take a name, and share the check.
- [ ] **`auth status`.**
  - Tests: it lists host tokens, then vault tokens by vault name, and shows
    the id for a vault no longer registered. `--vault NAME` says whether the
    vault uses its own token, the host's, or none. With no vault tokens the
    output is unchanged.
- [ ] **`auth logout --vault NAME`.**
  - Tests: it forgets only that vault's tokens, says which token the vault
    uses now, and succeeds twice.
- [ ] **`clone --vault-token`.**
  - Tests: it clones with the prompted token when the host's token is refused,
    and later syncs use it. A refused token leaves no directory, registration
    or token, and the message doesn't suggest `auth login --host`.
- [ ] **`init --remote --vault-token`.**
  - Tests: it asks even when a host token is stored, publishes with the new
    token, and stores it for the vault only. Without the flag, `init` is
    unchanged.
- [ ] **`vault remove`** deletes the vault's tokens.
  - Tests: the host's token stays, and so do the vault's when another
    registration has the same id.
- [ ] **Remedies.** `AuthLoginVault` renders
  `gage auth login --vault NAME`. The host remedy also mentions `--vault`.
  Update the stderr goldens.
- [ ] **Completion** offers vault names after `--vault`.
- [ ] **No leaks.** Extend `no_token_value_ever_appears_in_output` to the new
  commands, one-shot and in a session, including the history file.
- [ ] **Help.** Update the snapshots in `tests/fixtures/help/` and add the
  new flags to `doc/cli/command-reference.md` (its test checks command names,
  not flags).

## Definition of done

- Every task above is checked, with its tests green.
- `make lint` and `make test` are clean, and CI is green on all three OSes.
