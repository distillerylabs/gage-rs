# Post-quantum recipients (format v4)

Parent issue: [#263](https://github.com/distillerylabs/gage-rs/issues/263).
Supersedes the deferral in
[ADR-0086](../../../../decisions/0086-age-0-13-stays-on-x25519.md).

Status legend: `[ ]` not started, `[~]` in progress, `[x]` done.

## Why

Every key gage uses today is classic X25519 (format v3): device identity
files, the recovery key, every `.age-recipients` line, and so the file key of
every entry and of `.gage/vault-key.age`. An attacker can record vault
ciphertext now (from a git remote, a backup or a stolen clone) and decrypt it
later with a cryptographically relevant quantum computer.

`age` 0.13 ships hybrid post-quantum recipients: ML-KEM-768 combined with
X25519 (`age::pq`, `age1pq1…` recipients, `AGE-SECRET-KEY-PQ-1…`
identities). It also deprecates the classic types. ADR-0086 took 0.13 but
stayed on X25519, because switching changes what the files hold. This phase
is that switch.

## Facts that shape the design

Checked against the `age` 0.13.0 source and this repo:

- **A file can't mix post-quantum and classic recipients.**
  `pq::Recipient` labels its stanza `postquantum`, and
  `Encryptor::with_recipients` refuses a label mismatch with
  `IncompatibleRecipients`. Every entry and the MAC key are sealed to
  *every* recipient, so a vault is entirely post-quantum or entirely
  classic. There is no mixed state, so there is no weakest-recipient
  policy to design.
- **`age::pq` is always compiled in.** No Cargo feature is needed.
- **Sizes.**
  - An `age1pq1…` recipient is about 1,960 characters (a 1,216-byte X-Wing
    public key).
  - A post-quantum identity is a 32-byte seed, about 77 characters. So the
    recovery key's paper copy, QR code and re-type check barely change.
  - A stanza is about 1.1 KB per recipient per entry.
- **`crypto::agekey` would refuse the new keys.** It caps a recipient at
  Bech32's 90 characters (`MAX_LENGTH`).
- **Plugin recipients don't constrain anything new.** This build can't
  encrypt to `age1yubikey1…` keys (`crypt::Error::InvalidRecipient`), and
  `init` already refuses them (ADR-0065).
- **Older builds already refuse v4 cleanly.** An older build reading
  `format_version = 4` reports "…this gage understands 3 — upgrade gage"
  (the `UnsupportedFormatVersion` path, pinned in `stderr_golden_tests.rs`).

## Approach (resolved)

**Moving to v4 means a new vault plus an import, not changing a vault in
place.**

- `gage init` creates a v4 vault, with post-quantum keys for the device and
  for a fresh recovery key.
- `gage vault import --from <v3-vault>` copies every entry from a v3 vault
  into it.
- The v3 vault is left untouched. The user retires it with `vault remove`
  once they're satisfied.
- Other devices join the v4 vault through normal enrollment.

This build keeps **full read and write support for v3**, so each person can
upgrade gage and migrate on their own schedule.

### Resolved decisions (2026-12-07)

1. **New vault plus import.** Nothing is rekeyed in place. Git history and
   the vault id don't carry over to the v4 vault.
2. **v3 stays fully supported, for reading and writing.** `init` always
   creates v4. `crypto::x25519` stays, documented as v3-only.
3. **Key kind comes from the vault's `format_version`:** 3 is classic, 4 is
   post-quantum. It is derived from the loaded config and never stored on
   `Vault`, which stays stateless.
4. **Wrong-kind recipients are refused at the boundary, with typed errors.**
   - The check runs through one choke point,
     `agekey::validate_recipient_for(s, KeyKind)`.
   - Config load is the authoritative guard: a committed or merged config
     carrying a wrong-kind key fails closed.
   - age's `IncompatibleRecipients` maps to a typed
     `crypt::Error::MixedKeyKinds` as a second line of defence.
   - This is also the downgrade guard: a v4 vault refuses classic keys from
     `recipient add`, enrollment approval, recovery and `init --recipient`.
5. **A `format_version` change in place is refused without a prompt.** The
   trust check refuses a vault whose `format_version` differs from the one
   recorded in `known-config.toml` (typed `FormatVersionChanged`). Moving
   between versions is always a new vault, so an in-place change is never
   legitimate.
6. **The MAC domain tags are not retagged.** `gage-entry-auth-v3` and
   `gage-vault-key-fingerprint-v3` name the version of the MAC
   construction, not the format version. A v4 vault's MAC key is always
   fresh and belongs to that vault alone.
7. **What import keeps and changes.**
   - It keeps each entry's `created`, `updated` and `updated_by`.
   - Each entry gets a fresh id and is stamped with the v4 vault's MAC key.
   - Entry history is not carried over.
8. **Import makes one commit and refuses a destination that already has
   entries.** Any failure resets the destination tree. There is no
   `--force`: to start again, re-init the destination.

## Milestones

| # | Doc | Model | Depends on | Status |
|---|---|---|---|---|
| M0 [#267](https://github.com/distillerylabs/gage-rs/issues/267) | [m0-pq-crypto.md](m0-pq-crypto.md): post-quantum key type, additive, no format change | **Opus** | parent branch | `[x]` |
| M1 [#268](https://github.com/distillerylabs/gage-rs/issues/268) | [m1-format-v4.md](m1-format-v4.md): dual-version vaults, kind enforcement, spec, fixture, ADR | **Opus** | M0 | `[x]` |
| M2 [#269](https://github.com/distillerylabs/gage-rs/issues/269) | [m2-import.md](m2-import.md): `vault import`, library then CLI | **Opus** | M1 | `[x]` |
| M3 [#270](https://github.com/distillerylabs/gage-rs/issues/270) | [m3-bindings-docs-qa.md](m3-bindings-docs-qa.md): bindings, user docs, security model, QA | Sonnet | M2 | `[ ]` |

Opus for M0 to M2: they handle key material, the downgrade refusal, and a
cross-vault write that must be all-or-nothing. M3 is well-specified and
additive.

## Acceptance criteria (overall)

- New vaults are post-quantum by default.
- Existing v3 vaults have a documented, tested migration path: `vault
  import`.
- The `format_v3_*` tests and `tests/fixtures/format-v3/` are unedited and
  green. v3 vaults stay readable and writable.
- `crypto::x25519` and its `#[allow(deprecated)]` stay only for v3, with
  the reason recorded in ADR-0087.
- `make lint`, `make test` and `make audit` are clean, and CI is green on
  all three OSes.

## Process notes

- This is a format change (CLAUDE.md, "Format stability"). M1 lands all of
  these together:
  - the `format_version` change
  - `doc/format/v4.md`
  - `tests/fixtures/format-v4/`, written once by a generator kept in the
    tree
  - ADR-0087

  The v3 fixture and the `format_v3_*` tests are not touched. v3 takes the
  README's "keep reading it" path.
- One golden edit is deliberate: the stderr golden that pins the
  newer-version refusal moves from `format_version 4` to `5`. It is a stderr
  golden, not a format test.
- Branches form a stack that merges into `main`: `main` ←
  `263-post-quantum-format-v4` (these docs) ← M0 ← M1 ← M2 ← M3.
- Each milestone is written tests-first, ends green on `make lint` and
  `make test`, and stops for review. Each milestone doc's test list is its
  definition of done.

## Out of scope

- **Ciphertext already pushed under v3.** Old commits on a v3 remote stay
  open to harvest-now-decrypt-later. Import can't fix that. The docs advise
  rotating the secrets that matter and deleting the v3 remote where
  possible.
- **In-place rekeying of a vault** (staged per-device rekey, then a
  cutover). It was set aside in favour of import.
- **Post-quantum plugin recipients.** This build has no plugin encryption
  path today.
- **Removing v3 support.** That is a later decision with its own ADR.
