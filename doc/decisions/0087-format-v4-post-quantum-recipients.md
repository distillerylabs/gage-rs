# ADR-0087: Format v4: post-quantum recipients

- Status: Accepted
- Origin: [#263](https://github.com/distillerylabs/gage-rs/issues/263) (plan:
  [pq1-format-v4](../implementation/03_post-quantum/plans/pq1-format-v4/index.md)),
  implemented in [#267](https://github.com/distillerylabs/gage-rs/issues/267)
  and [#268](https://github.com/distillerylabs/gage-rs/issues/268)
- Supersedes: [ADR-0086](0086-age-0-13-stays-on-x25519.md)

## Context

Format v3 is X25519 throughout: device identity files, the recovery key,
every `.age-recipients` line, and so the file key of every entry and of
`.gage/vault-key.age`. Ciphertext recorded today (from a remote, a backup or
a stolen clone) could be decrypted later by a cryptographically relevant
quantum computer. ADR-0086 took `age` 0.13 but deferred its hybrid
post-quantum recipients (ML-KEM-768 with X25519, `age::pq`) because
switching changes what the files hold.

Two facts shape the design. age refuses to seal one file to both
post-quantum and classic recipients (`IncompatibleRecipients`), and every
entry and the MAC key are sealed to every recipient, so a vault is either
all post-quantum or all classic. And an older gage already refuses an
unknown `format_version` with "upgrade gage".

## Decision

1. **A new format, v4, and a new vault plus an import.** `init` creates v4.
   Moving a v3 vault means a new v4 vault and `vault import`; nothing is
   rekeyed in place. Git history and the vault id don't carry over.
2. **v3 stays fully supported, for reading and writing.** This build
   understands formats 3 and 4 (`SUPPORTED_FORMAT_VERSIONS`), and creates 4
   (`CREATE_FORMAT_VERSION`). `crypto::x25519` and its one
   `#[allow(deprecated)]` stay, for v3 vaults only. Dropping v3 is a later
   decision with its own ADR.
3. **The kind of key follows `format_version`:** 3 is classic, 4 is
   post-quantum (`vaultconfig::key_kind_for`). It is derived from the
   config each time it is needed and never stored on `Vault`, which stays
   stateless. A new vault's version follows the kind of its device key, so
   a spec can't pair one version with the other kind's keys.
4. **Wrong-kind keys are refused at the boundary, with typed errors,**
   through one check, `agekey::validate_recipient_for`, giving
   `Reason::WrongKind` (a usage error, with `Remedy::WrongKeyKind`). It
   guards `recipient add` and its batch form, enrollment sealing and
   opening, every recovery verb, and `init --recipient`. Loading the config
   is the authoritative guard: a committed or merged config carrying a key
   of the other kind fails closed. age's `IncompatibleRecipients`
   (`crypt::Error::MixedKeyKinds`) is the second line. Unlock refuses an
   identity of the other kind (`UnlockError::KeyKindMismatch`), as a
   misfiled identity rather than a wrong passphrase, and so does reusing an
   identity file of the other kind.
5. **A `format_version` change in place is refused without a prompt.**
   When the committed version differs from the one in this device's
   `known-config.toml`, unlock, recovery and every blocking trust check
   refuse with `FormatVersionChanged`, before a passphrase is asked for and
   before anything is decrypted or encrypted. It is never offered as a
   change to confirm; the remedy is `vault remove` and a fresh clone.
   This is the downgrade guard: a remote that rewrites a v4 vault to v3
   with classic keys of its own can't get a device to encrypt to them.
6. **The MAC domain tags are not retagged.** `gage-entry-auth-v3` and
   `gage-vault-key-fingerprint-v3` name the MAC construction's version,
   which is unchanged. A v4 vault's MAC key is fresh and its own.
7. **What import keeps:** each entry's `created`, `updated` and
   `updated_by`. Each gets a fresh id and the v4 vault's MAC stamp. History
   is not carried over.
8. **Import makes one commit and refuses a destination that already has
   entries.** Any failure resets the destination. There is no `--force`.

The format itself is [doc/format/v4.md](../format/v4.md), with the golden
vault in `tests/fixtures/format-v4/`.

## Consequences

- New vaults resist harvest-now-decrypt-later. Ciphertext already pushed
  under v3 does not: import can't reach old commits, and the docs advise
  rotating the secrets that matter and retiring the v3 remote.
- Post-quantum keys are large. A recipient is 1,959 characters, and each
  stanza costs about 1.55 KB per entry per recipient (an entry for ten
  recipients is about 16 KB). A pending request is about 2.4 KB, under the
  16 KiB read cap. The identity and recovery secrets stay short (about 77
  characters), so the paper key barely changes. Errors abbreviate a key
  longer than 90 characters.
- Stock `age -R .age-recipients` needs age 1.3 (or rage 0.13) for a v4
  vault.
- An older gage refuses a v4 vault with "upgrade gage", as it refuses any
  newer version; the refusal now reads "understands 3–4".
- A device that clones a v4 vault trusts its first `format_version` on
  first use, as it trusts the first recipient list.
