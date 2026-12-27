[index](index.md) · [M0](m0-library.md) · **M1** · [#300](https://github.com/distillerylabs/gage-rs/issues/300)

# M1: CLI, docs and QA

> **Recommended model: Sonnet.** The library does the work. This milestone
> adds two commands that follow `vault import` and `--recovery-key-out`.

## Goal

A person can back a vault up to a file with a passphrase they choose, and
restore that file into a new vault, on this device or another.

## Depends on

M0.

## Design references

- [index](index.md): resolved decisions.
- `crates/gage-cli/src/commands/vault.rs` (`import`) and `recoverykey.rs`
  (`check_recovery_key_out_path`).
- `crates/gage-cli/src/registry.rs` and `commands/mod.rs`.
- `crates/gage-cli/src/commands/approve.rs` (`prompt_for_code`), for reading
  a secret through `Prompter::value`.
- `scripts/qa/tty.exp`, for prompts that need a terminal.

## Decisions to make first (proposed, for review)

1. **Backup's order:** require a terminal, check `--out`, unlock the vault,
   ask for the passphrase twice, encrypt, write.
2. **Restore's order:** require a terminal, `check_restore`, read the file,
   ask for the backup passphrase, unlock the vault, restore.
3. **No terminal is a usage error** (exit `2`), before anything is asked.
   `--out` refusals keep the recovery key's exit codes.
4. **The output-path check is shared with `--recovery-key-out`**, with the
   name of what is being written passed in. The recovery key's messages don't
   change by a byte.
5. **Backup says on stderr** that the file is only as strong as its
   passphrase, that gage can't recover the passphrase, and that the file holds
   every secret in the vault.

## Tasks (tests first)

- [x] **The output-path check**, generalized.
  - Tests: the recovery-key tests pass unedited. `--out` is refused when it is
    empty, exists, is inside a vault (registered or not) or the data
    directory, or has no writable parent.
- [x] **`vault backup`**, in a new `commands/backup.rs`.
  - Tests:
    - With no terminal, or a refused `--out`, no passphrase is asked for.
    - Mismatched passphrases are asked for again, up to 3 times, and an empty
      one is refused.
    - `GAGE_PASSPHRASE` answers neither the vault's prompt nor the backup's.
      (Reworded in review: a one-shot command ignores the variable, and
      these two don't make an exception.)
    - The file's mode is 0600 (Unix), and a failure leaves no file.
    - It prints the entry count and the path.
- [x] **`vault restore`.**
  - Tests:
    - A round trip through `gage_cli::run` keeps what `ls` and `show` print,
      apart from ids.
    - A vault with entries and a missing file are each refused before any
      prompt.
    - Three wrong passphrases exit `5`. A damaged file, one that isn't a gage
      backup, and a newer version fail at once, without asking again.
    - Restoring the same file twice is refused the second time.
- [x] **Availability.** A session refuses both commands with the one-shot
  message.
- [x] **No leaks.** No backup passphrase or entry value appears in either
  command's output.
- [x] **Help.** Add `vault_backup.txt` and `vault_restore.txt`, and update
  `vault.txt`, in `tests/fixtures/help/`.
- [x] **User docs.**
  - `doc/cli/vaults.md`: "Backing up a vault". It says to `gage sync` first,
    what the file leaves out, that removing a recipient or rotating a key
    doesn't affect backups already made, and how to open the file with
    `age -d`.
  - `doc/cli/command-reference.md`, `doc/cli/README.md` if it lists topics.
  - `doc/design/security-model.md`: a backup can be guessed at offline, and it
    outlives any change to the vault.
  - `doc/design/gage-cli-design.md`: the commands, and the "recovery problem,
    not a backup problem" passage.
  - ADR-0032's table: both commands under one-shot only.
- [x] **QA.** `scripts/qa/scenarios/19-backup-restore.sh`: back up, restore
  into a second vault, compare, and see the refusals.

## Definition of done

- Every task above is checked, with its tests green.
- `make lint` and `make test` are clean, `make qa` passes, and CI is green on
  all three OSes.
