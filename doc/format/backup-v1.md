# gage backup file, version 1

This is the normative specification of the file a vault backup is written
to, and a restore reads. It holds a vault's current entries, encrypted with
a passphrase.

The file is not part of a vault or of a device's local state, and nothing in
either refers to it. So it has its own version, separate from a vault's
`format_version` ([ADR-0089](../decisions/0089-backup-file.md)). How this
document changes is in [README.md](README.md#the-rule).

The [golden version 1 backup](../../tests/fixtures/backup-v1/README.md) is a
complete example.

The key words MUST, MUST NOT, SHOULD and MAY are to be read as in
[RFC 2119](https://www.rfc-editor.org/rfc/rfc2119). "A reader" is any code
that opens a backup. "A writer" is any code that makes one.

**Not part of the format:** the file's name, and the exact bytes of the YAML.
Whitespace, quoting and scalar style are the writer's choice.

## 1. The encryption

The file is a binary [age v1](https://age-encryption.org/v1) file with
exactly one recipient, an scrypt one. Its passphrase is the one the person
chose, as UTF-8, unchanged. Stock `age -d` opens it.

- A writer MUST refuse an empty passphrase.
- A writer uses scrypt work factor 19, as for a device's identity file.
- A reader MUST refuse a claimed work factor above 22 before running any
  KDF.
- A reader does not accept age's ASCII armor.

There is no public-key recipient, so the file needs no device identity to
open, and is as strong as its passphrase.

## 2. The plaintext

The plaintext is UTF-8 text: a stream of YAML documents separated by `---`
lines. The first is the header. Each of the others is one entry.

```yaml
gage_backup: 1
created: 2026-12-27T08:15:00Z
vault: "personal"
entries: 2
---
title: github
created: 2026-01-14T10:32:00Z
updated: 2026-08-20T09:03:00Z
updated_by: laptop-1
value: correcthorsebatterystaple
---
title: wifi
created: 2026-02-01T00:00:00Z
updated: 2026-02-01T00:00:00Z
updated_by: laptop-1
value: hunter2
```

### 2.1 The header

A mapping. Every key below is required.

| Key | Type | Meaning |
|---|---|---|
| `gage_backup` | integer | The version of this format: `1` |
| `created` | timestamp | When the backup was made: RFC 3339, written in UTC with a `Z`, whole seconds |
| `vault` | string | The vault's name on the device that made the backup |
| `entries` | integer | How many entry documents follow, at least 1 |

- The integers are unquoted decimal digits.
- `vault` is informational. A reader MUST NOT decide anything from it, and
  treats it as untrusted text.
- **`gage_backup` stays in the first document in every later version.** A
  reader MUST check it before reading the rest of the header or anything
  after it.

### 2.2 The entries

Each entry document is the body of an entry payload, as
[version 4, section 2.6](v4.md#26-the-entry-payload) specifies it, without
the `auth` line. Unknown keys are included.

- An entry's id is left out. So are the vault's id, its recipients, keys,
  remote and history.
- The order of the entries means nothing.
- A writer MUST parse its finished plaintext and compare every entry with its
  source, and refuse to make the file if any differs.
- A writer MUST NOT leave out an entry it can't read. It refuses to make the
  file.

## 3. Reading

A reader MUST tell these apart, and take nothing from a file it refuses:

| The file | Refused as |
|---|---|
| does not begin as an age file, or is empty | not a backup |
| has no passphrase recipient | not a backup |
| decrypts, but its first document is not a mapping with a `gage_backup` key | not a backup |
| does not open with the passphrase given | a wrong passphrase |
| claims a work factor above 22 | too much work |
| has a `gage_backup` above 1 | a newer version |
| is an age file that is cut short or altered | damaged |
| has a header key that is missing or of the wrong type, or a version of 0 | damaged |
| holds a document that is not a valid entry, or that has an `auth` key | damaged |
| holds a number of entries other than `entries`, or none | damaged |

- Damage to the line of the age header that holds the wrapped file key can't
  be told from a wrong passphrase
  ([ADR-0022](../decisions/0022-age-crate.md)).
- A reader ignores header keys it doesn't know. Anything a reader has to
  understand to read the file correctly takes a new version.

## 4. Restoring

- A reader restores only into a vault with no entries, and writes every entry
  or none, in one commit. Its message is `gage: vault import`
  ([version 4, section 2.8](v4.md#28-git-branch-remote-author-commits)).
- Each entry gets a fresh id and the destination's own `auth` tag.
- Each entry keeps everything in its document, `created`, `updated` and
  `updated_by` included.
- The version of the vault a backup came from, or goes to, does not matter.

Defined in: `crates/gage/src/vault/backup.rs`,
`crates/gage/src/entry/yaml.rs` (`documents`, `first_document`,
`join_documents`), `crates/gage/src/crypto/crypt.rs`
(`SHIPPED_SCRYPT_WORK_FACTOR`, `SCRYPT_MAX_WORK_FACTOR`).
