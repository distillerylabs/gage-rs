# The golden version 1 backup

`backup.age` is a vault backup as gage-rs wrote it in version 1 of the
backup file. It is specified by
[`doc/format/backup-v1.md`](../../../doc/format/backup-v1.md).

**Nothing here is a secret.** The passphrase below is public, and it opens
nothing but this file.

## Never edit it

The file was written once by the generator, `write_backup_v1_fixture` in
`crates/gage/src/backup_v1_tests.rs`, and is never regenerated in place.
`backup_v1_fixture_is_byte_stable` checks every file here against
`SHA256SUMS`.

A change to the backup file adds a `backup-v2/` fixture beside this one. This
one stays, as the proof that version 1 still opens. See
[`doc/format/README.md`](../../../doc/format/README.md).

`.gitattributes` marks this tree `-text`, so no checkout rewrites its line
endings.

## What it holds

- **Passphrase:** `backup-v1 fixture passphrase`
- **Wrapped at:** scrypt work factor 10, not the shipped 19. Readers cap the
  factor at 22 and set no floor, so this is the real path, only cheaper.
- **Vault name:** `personal`
- **Entries:** the three in the [golden v4 vault](../format-v4/README.md),
  dates and last writer included:
  - `github`: a description, two `fields`, and two keys this build doesn't
    know (`x-future-plain`, `x-future-map`)
  - `recovery notes`: a multi-line value
  - `wifi`: a title and a value only

Stock `age` opens it too: `age -d backup.age`, then the passphrase.
