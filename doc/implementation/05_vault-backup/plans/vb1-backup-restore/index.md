# Vault backup and restore

Parent issue: [#298](https://github.com/distillerylabs/gage-rs/issues/298).

Status legend: `[ ]` not started, `[~]` in progress, `[x]` done.

## Why

A vault can only be opened by a device identity or its recovery key. The
[security model](../../../../design/security-model.md) tells people to keep
independent backups, but gage has no way to make one that doesn't depend on
those keys.

After this phase, one passphrase-encrypted file can hold a vault's entries,
and an empty vault can be filled from it:

```
gage vault backup  [NAME] --out FILE
gage vault restore [NAME] --in FILE
```

`NAME` defaults to the current vault, as in `vault info`.

## Resolved decisions (2026-12-27)

1. **Restore goes into an empty vault only**, in one commit, as
   `vault import` does. No merging.
2. **The file holds current entries only:** no history, recipients, keys or
   remote.
3. **The commands are `vault backup` and `vault restore`.** `vault import`
   keeps its one meaning.
4. **The passphrase is typed at a terminal:** twice for backup, once for
   restore, with 3 tries. `GAGE_PASSPHRASE` unlocks vaults and never answers
   it. The library takes it as an argument, as it does the enrollment code
   ([ADR-0038](../../../../decisions/0038-enroll-prompter.md)), so
   `Prompter` and the bindings don't change.
5. **The file is a standard age file** with one scrypt recipient, at the
   identity file's work factor
   ([ADR-0024](../../../../decisions/0024-scrypt-hook.md)) and read under
   the same cap. `age -d` opens it without gage. It has no public-key layer,
   so it doesn't weaken a v4 vault's post-quantum protection.
6. **The plaintext is a YAML stream:** a header document with the file's own
   version, then one document per entry, exactly as `Entry::to_yaml` writes
   it. Entry ids and `auth` tags are left out.
7. **Backup checks itself.** It parses its plaintext back and compares every
   entry before encrypting. One unreadable entry fails the whole backup.
8. **Restored entries keep `created`, `updated` and `updated_by`.** Each gets
   a fresh id and the destination's MAC stamp
   ([ADR-0065](../../../../decisions/0065-entry-authentication.md)).
9. **Formats 3 and 4 both work, on either side.**
10. **No `format_version` bump.** The file is never part of a vault and
    carries its own version. Restore reuses the commit message
    `gage: vault import`, because a new message shape is a format change.
    ADR-0089 records this, and
    [the format README](../../../../format/README.md) gains the exception.
11. **`--out` never overwrites**
    ([ADR-0028](../../../../decisions/0028-recovery-noclobber.md)), and is
    refused inside any vault or gage's data directory
    ([ADR-0051](../../../../decisions/0051-recovery-key-out-refusals.md)).
    The file's mode is 0600.
12. **Both commands are one-shot only.** Widening that later is additive
    ([ADR-0032](../../../../decisions/0032-command-availability.md)).
13. **An empty vault can't be backed up.** It is almost certainly a mistake.

## Milestones

| # | Doc | Model | Depends on | Status |
|---|---|---|---|---|
| M0 [#299](https://github.com/distillerylabs/gage-rs/issues/299) | [m0-library.md](m0-library.md): file format, backup, restore, spec, fixture, ADR | **Opus** | parent branch | `[ ]` |
| M1 [#300](https://github.com/distillerylabs/gage-rs/issues/300) | [m1-cli-docs-qa.md](m1-cli-docs-qa.md): commands, user docs, QA | Sonnet | M0 | `[ ]` |

Opus for M0: it puts every secret in a vault into one file, and must leave a
destination untouched when a restore fails. M1 follows existing patterns.

## Acceptance criteria (overall)

- A vault backed up and restored into an empty one has the same entries:
  title, description, value, fields, unknown fields, dates and last writer.
- Stock `age -d` opens the file with the passphrase.
- A failed or refused restore leaves the destination as it was, and a failed
  backup leaves no file.
- A wrong passphrase, a damaged file, a file that isn't a gage backup, and a
  newer version are told apart.
- No passphrase or entry value appears in an error or `Debug`.
- `format_v*` tests and fixtures are unedited.
- `make lint` and `make test` are clean, and CI is green on all three OSes.

## Process notes

- Branches form a stack that merges into `main`: `main` ←
  `298-vault-backup` (these docs) ← M0 ← M1.
- Each milestone is written tests-first and stops for review. Its doc's test
  list is its definition of done.
- After M1, check by hand with a throwaway home directory: back up a vault
  with a multi-line value and fields, restore it into a second vault, compare
  `ls` and `show`, open the file with stock `age -d`, and see a second
  restore refused.

## Out of scope

- Git history in the file.
- Restoring into a vault that has entries.
- Unattended backups: no passphrase from the environment or a file. Adding
  one later doesn't change the file.
- The mobile bindings.
