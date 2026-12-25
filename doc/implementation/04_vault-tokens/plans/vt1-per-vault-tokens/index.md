# Per-vault access tokens

Parent issue: [#282](https://github.com/distillerylabs/gage-rs/issues/282). Extends
[ADR-0020](../../../../decisions/0020-remote-auth.md).

Status legend: `[ ]` not started, `[~]` in progress, `[x]` done.

## Why

gage stores one HTTPS token per host (`$GAGE_STATE/tokens/<host>`), so every
vault on a host shares it. That works against gage's own advice to use a
fine-grained token limited to the vault's repository: a second vault on
github.com needs a broader token, or overwrites the first.

After this phase a vault can have its own token. A vault without one uses the
host's token, exactly as today.

## Resolved decisions (2026-12-24)

1. **Storage is `$GAGE_STATE/vault-tokens/<vault-id>/<host>`**, mode 0600 in
   0700 directories. It is keyed by vault id
   ([ADR-0006](../../../../decisions/0006-vault-id-keying.md)), so a rename
   keeps it, and it is never committed.
2. **The host stays part of the key.** A token is only sent to the host it was
   stored for. After `git set-remote` to another host, the vault uses that
   host's token.
3. **Lookup order: vault token, then host token, then anonymous.**
4. **Fallback happens only when the vault token is absent or empty.** One the
   host refuses, or that others can read, is an error. Retrying with the
   host's token would hide an expired token and send a broader credential than
   the person chose for this vault.
5. **The CLI flag is `gage auth login|status|logout --vault NAME`.** Plain
   `auth login` still stores the host's token. `--vault` conflicts with
   `--host`.
6. **`gage clone` and `gage init --remote` take `--vault-token`.** Both
   contact the remote before `auth login --vault` can name the vault. The
   flag prompts for a token, uses it, and stores it for that vault only. It
   takes no value.
7. **Removing a vault deletes its tokens**, unless another registration has
   the same vault id. Host tokens are left alone
   ([ADR-0082](../../../../decisions/0082-removing-a-vault-from-a-device.md)).
8. **Format v4 is amended, not bumped.** The new file is device-local, and no
   vault reader depends on it. ADR-0088 records this, and
   [the format README](../../../../format/README.md) gains the exception. The
   `format_v*` tests and fixtures are unedited.
9. **The bindings are included.**

## Milestones

| # | Doc | Model | Depends on | Status |
|---|---|---|---|---|
| M0 [#283](https://github.com/distillerylabs/gage-rs/issues/283) | [m0-library.md](m0-library.md): storage, lookup, clone, removal, ADR and spec | **Opus** | parent branch | `[~]` |
| M1 [#284](https://github.com/distillerylabs/gage-rs/issues/284) | [m1-cli.md](m1-cli.md): `auth --vault`, `--vault-token`, `vault remove` | Sonnet | M0 | `[~]` |
| M2 [#285](https://github.com/distillerylabs/gage-rs/issues/285) | [m2-bindings-docs-qa.md](m2-bindings-docs-qa.md): bindings, user docs, QA | Sonnet | M1 | `[~]` |
| M3 [#294](https://github.com/distillerylabs/gage-rs/issues/294) | [m3-qa-https.md](m3-qa-https.md): QA against an HTTPS host with tokens | Sonnet | M2 | `[~]` |

Opus for M0: it decides which credential goes to which host, and undoes a
stored credential when a clone fails. M1 to M3 follow existing patterns.

## Acceptance criteria (overall)

- Two vaults on one host each sync with their own token.
- A vault with no token of its own behaves exactly as before.
- A refused vault token never causes the host's token to be sent.
- No token value appears in output, history, `Debug` or a vault.
- `format_v*` tests and fixtures are unedited.
- `make lint` and `make test` are clean, and CI is green on all three OSes.

## Process notes

- Branches form a stack that merges into `main`: `main` ←
  `282-per-vault-tokens` (these docs) ← M0 ← M1 ← M2 ← M3.
- Each milestone is written tests-first and stops for review. Its doc's test
  list is its definition of done.
- After M3, check by hand on GitHub with two private repositories and a
  fine-grained token for each: log in to each vault and sync both; log one
  out and see `status` report the host's token; clone with `--vault-token`
  when the host's token can't read that repository.

## Out of scope

- Keychain-backed token storage on mobile ([#187](https://github.com/distillerylabs/gage-rs/issues/187)).
- More than one host-wide token per host.
- Issuing or refreshing tokens.
