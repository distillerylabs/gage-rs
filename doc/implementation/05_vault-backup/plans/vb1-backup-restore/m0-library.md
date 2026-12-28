[index](index.md) · **M0** · [M1](m1-cli-docs-qa.md) · [#299](https://github.com/distillerylabs/gage-rs/issues/299)

# M0: library, file format spec and ADR-0089

> **Recommended model: Opus.** Every secret in a vault passes through one
> buffer and one file, and a failed restore must leave no trace.

## Goal

The library turns a vault's entries into passphrase-encrypted bytes, opens
such bytes, and fills an empty vault from them. The file format is specified
and pinned by a golden fixture.

## Depends on

The parent branch, `298-vault-backup`.

## Design references

- [index](index.md): resolved decisions.
- `crates/gage/src/vault/import.rs`: the order that makes a bulk write safe.
- `crates/gage/src/entry/yaml.rs` and `store.rs`: the codec, `entry_reader`
  and `write_entry_to`.
- `crates/gage/src/crypto/crypt.rs`: `Recipient::passphrase`,
  `scrypt_identity`, `decrypt_with`.
- `crates/gage/src/storage/identityfile.rs`: `is_wrong_passphrase`.
- [The format rule](../../../../format/README.md#the-rule), and
  [ADR-0088](../../../../decisions/0088-per-vault-tokens.md) for its existing
  exception.

## Decisions to make first (proposed, for review)

1. **API**, in a new `crates/gage/src/vault/backup.rs`:
   - `Vault::backup(&self, identity, passphrase)` returns the encrypted bytes
     and the entry count. The frontend writes the file.
   - `backup::open(bytes, passphrase)` returns an `OpenedBackup` and needs no
     vault, so a frontend can retry a passphrase before unlocking anything.
   - `Vault::check_restore()` refuses a vault with entries, so a frontend can
     run it before any prompt. `restore` runs it again under the lock.
   - `Vault::restore(&OpenedBackup, identity, prompter)`.
2. **The header document** has four keys: `gage_backup` (the version, `1`),
   `created` (RFC 3339, UTC, seconds), `vault` (the name on the device that
   made it; informational only) and `entries` (the count).
3. **What a reader accepts.** A version above 1 is refused as newer than this
   build. A version 1 file whose entry count differs from its header is
   refused as damaged. Unknown header keys are ignored; anything a reader
   must understand takes a new version.
4. **Backup holds the source's write lock but doesn't reset the tree.** The
   lock gives one consistent snapshot, since a re-encryption rewrites every
   entry. Not resetting matches how `import` treats its source.
5. **An empty passphrase is refused by the library**, not only by a frontend.
   There is no other strength check.
6. **Import and restore share one private helper** for reset, empty check,
   trust check, write, commit, roll back on failure, and push. Import's
   behavior and tests don't change.

## Tasks (tests first)

- [ ] **The YAML stream.** Split `Entry::from_yaml`'s per-document half out so
  a stream can use it.
  - Tests: many entries round-trip, including unknown fields, absent dates,
    and hostile strings (`---` and `...` lines, tabs, leading and trailing
    newlines, a byte-order mark). `from_yaml` still refuses a second document.
- [ ] **`Vault::backup`.**
  - Tests:
    - The bytes open with stock `age` types, given only the passphrase, and
      hold no entry id and no `auth` line.
    - An empty vault and an empty passphrase are each refused.
    - One unreadable entry fails the backup and names its id.
    - The source's `HEAD` and working tree are unchanged, an uncommitted stray
      file included.
    - It waits for the write lock.
    - The shipped scrypt work factor reaches a real backup's header.
- [ ] **`backup::open`.**
  - Tests: each of these gives its own variant or the documented one: wrong
    passphrase, truncated file, flipped payload byte, bytes that aren't age,
    an age file sealed to a public key, an identity file, a wrong entry
    count, a newer version, and a work factor over the cap (refused before
    any key derivation).
- [ ] **The shared write helper.** Move `import_from`'s locked body into it.
  - Tests: every existing import test passes unedited.
- [ ] **`Vault::restore`.**
  - Tests:
    - v4 to v4, v3 to v4, and v3 to v3 keep every part of every entry.
    - Ids are fresh, every entry authenticates, and there is exactly one new
      commit, `gage: vault import`.
    - A vault with entries is refused with nothing written, including one that
      gained an entry after `check_restore`.
    - A failure partway, and a declined recipient change, each leave `HEAD`
      and the working tree as they were.
    - A failed push warns and the commit stands.
- [ ] **No leaks.** `Debug` of `OpenedBackup` and the text of every error show
  no value, field value or passphrase. Plaintext buffers are `Zeroizing`.
- [ ] **Errors.** `BackupError` and `RestoreError` have a kind for every
  variant and carry remedies through, and `no_cli_text` passes.
- [ ] **The spec and fixture.**
  - `doc/format/backup-v1.md`, linked from the format README.
  - `tests/fixtures/backup-v1/`, with a README and an `#[ignore]`d generator.
  - Tests: the golden file opens to its expected contents and is byte-stable.
- [ ] **ADR-0089**, linked from the index, and the format README's second
  exception: a file that is never part of a vault and carries its own version
  gets its own spec and fixture instead of a `format_version` bump.

## Definition of done

- Every task above is checked, with its tests green.
- `format_v*` tests and fixtures are unedited.
- `make lint`, `make lint-selftest` and `make test` are clean, and CI is green
  on all three OSes.
