# gage's on-disk format

gage-rs's on-disk format is its own contract, specified here and guarded by
tests. It does not follow any other program's format.

| Version | Spec | Golden fixture |
|---|---|---|
| 4 (current, [ADR-0087](../decisions/0087-format-v4-post-quantum-recipients.md)) | [v4.md](v4.md) | [`tests/fixtures/format-v4/`](../../tests/fixtures/format-v4/README.md) |
| 3 (read and written) | [v3.md](v3.md) | [`tests/fixtures/format-v3/`](../../tests/fixtures/format-v3/README.md) |
| 2 (refused, [ADR-0065](../decisions/0065-entry-authentication.md)) | [v2.md](v2.md) | [`tests/fixtures/format-v2/`](../../tests/fixtures/format-v2/README.md) |

The version is `[vault].format_version` in each vault's
`.gage/config.toml`. A reader refuses any version it doesn't implement.
This build implements 3 and 4, and creates 4.

A vault backup is a separate file with a version of its own, `gage_backup`
in its header ([ADR-0089](../decisions/0089-backup-file.md)):

| Backup version | Spec | Golden fixture |
|---|---|---|
| 1 (current) | [backup-v1.md](backup-v1.md) | [`tests/fixtures/backup-v1/`](../../tests/fixtures/backup-v1/README.md) |

## The rule

A change to any artifact in the current spec is a **format change**. That
covers adding, removing, renaming or retyping a field, changing a file's
name or location, changing what a reader accepts or refuses, and changing
a commit-message shape. A format change needs all four of these, in the
same change:

1. **A `format_version` bump** (`SUPPORTED_FORMAT_VERSIONS` and
   `CREATE_FORMAT_VERSION` in `crates/gage/src/storage/vaultconfig/mod.rs`).
2. **A new spec, `v<N>.md`**, beside the old one. The old spec is not
   edited, except to link the new one.
3. **A new fixture, `tests/fixtures/format-v<N>/`**, written once by a
   generator kept in the tree, and its own `format_v<N>_*` tests.
4. **An ADR** that records the change and its migration.

There are two exceptions.

**A new kind of file in this device's local state.** It
amends the current spec in place, with an ADR and no bump, when all of these
hold ([ADR-0088](../decisions/0088-per-vault-tokens.md)):

- The file is never committed, and nothing in a vault refers to it.
- No existing artifact changes, in a vault or in local state.
- A gage that doesn't know the file still reads and writes every vault
  correctly, and a gage that does behaves as before when it is absent.

`format_version` is a property of a vault, so a bump for such a file would
refuse vaults that haven't changed. The `format_v<N>_*` tests and fixtures
stay unedited.

**A file that is never part of a vault and carries its own version.** It gets
its own spec and its own golden fixture, with an ADR and no bump, when all of
these hold ([ADR-0089](../decisions/0089-backup-file.md)):

- The file is never in a vault or in a device's local state, and nothing in
  either refers to it.
- No existing artifact changes, commit-message shapes included.
- The file states its version where every reader checks it first.

From then on the file follows this rule by itself: a change to what it holds,
or to what its reader accepts, takes a new version of the file, a new spec
and a new fixture beside the old ones, and an ADR.

Some things are never format changes: help text, error wording, exit
codes, and the writer's choice of TOML or YAML whitespace, quoting or
scalar style. [v3.md](v3.md) lists them.

## Old fixtures stay

Every committed fixture stays on disk, unedited, forever:

- `format-v2/`, `format-v3/` and `format-v4/` are never regenerated or
  edited.
  `format_v<N>_fixture_is_byte_stable` fails on any change to either.
- `backup-v1/` is kept the same way, guarded by the `backup_v1_*` tests.
- After a bump, the old fixture's tests do one of three things: keep
  reading it as they are; are replaced by tests that migrate it and read
  the result; or, when the bump's ADR refuses the old format outright, are
  replaced by tests that prove every way in refuses it, with nothing
  read. v3 takes the first path: this build still reads and writes it
  ([ADR-0087](../decisions/0087-format-v4-post-quantum-recipients.md)).
  v2 takes the third path: format v3 authenticates entries and keeps
  no unauthenticated read path
  ([ADR-0065](../decisions/0065-entry-authentication.md)).
- The `format_v<N>_*` tests may not be edited to make a change pass. A
  change that needs them edited is a format change, and takes the four
  steps above.

## Where the tests are

- `crates/gage/src/format_v3_tests.rs` and `format_v3_bytes_tests.rs`
  cover the library. Every schema parses from the committed bytes and
  round-trips, byte for byte, and unknown entry keys survive. The MAC key
  opens for every recipient and every entry authenticates. Readers refuse
  what the spec refuses. The commit history has the specified shape. A
  vault created today has the fixture's layout. The fixture is
  byte-stable.
- `crates/gage-cli/src/format_v3_tests.rs` covers the CLI, end to end and
  in process: `ls`, `show`, `cat`, `recipient verify` and `recipient
  pending` against the installed fixture, plus the global config's
  `[shell]` durations. It also holds the `#[ignore]`d generator that
  wrote the fixture.
- `crates/gage/src/format_v2_tests.rs`, `format_v2_bytes_tests.rs` and
  `crates/gage-cli/src/format_v2_tests.rs` prove a v2 vault is refused by
  the library and by every command, that the v2 schemas v3 kept still
  re-serialize byte for byte, and that the v2 fixture is byte-stable. The
  generator that wrote it is in the history, at the commit that added it.
- `crates/gage/src/format_v4_tests.rs` and
  `crates/gage-cli/src/format_v4_tests.rs` do the same for v4, and the
  CLI file holds v4's `#[ignore]`d generator.
- `gage::testsupport::format_v2`, `format_v3` and `format_v4` hold each fixture's
  expected contents and the helper that installs a copy of it into a
  temp directory.
- `crates/gage/src/backup_v1_tests.rs` covers the golden backup and holds its
  `#[ignore]`d generator. `gage::testsupport::backup_v1` holds its passphrase
  and path. `crates/gage/src/vault/backup_tests.rs` covers what a reader
  refuses.
