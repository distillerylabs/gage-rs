[index](index.md) · [M0](m0-pq-crypto.md) · **M1** · [M2](m2-import.md) · [M3](m3-bindings-docs-qa.md) · [#268](https://github.com/distillerylabs/gage-rs/issues/268)

# M1: Format v4, dual-version vaults, kind enforcement

> **Recommended model: Opus.** This is the format change and the
> downgrade defence. A v4 vault has to fail closed against any classic key
> reaching it, whether through add, enrollment, recovery, a merged config
> or a version rollback. Meanwhile v3 has to keep working byte-for-byte.
> The test fallout runs to about 76 sites, and each one needs judging
> rather than a find-and-replace.

## Goal

This build reads and writes both v3 (classic keys) and v4 (post-quantum
keys), and `init` creates v4. The kind of a vault's keys follows from its
`format_version`, and every way a recipient enters a vault refuses the
wrong kind with a typed error. Format v4 has its spec, golden fixture,
`format_v4_*` tests and ADR-0087.

## Depends on

[M0](m0-pq-crypto.md).

## Design references

- [index](index.md): resolved decisions 2–6.
- `doc/format/README.md`: the four things a format change ships with. v3
  takes the "keep reading it" path.
- `doc/format/v3.md`: the base that v4.md copies and amends: §1 (common
  rules), §2.2 (config), §2.7 (pending requests) and §3.3 (identity file).
- `crates/gage/src/storage/vaultconfig/mod.rs`:
  - `CURRENT_FORMAT_VERSION` (`:43`)
  - `VersionSkew` (`:121`)
  - `UnsupportedFormatVersion` (`:160`)
  - the recipient check at load (`:254`)
  - `current_format_version_is_three` (`:477`)
- The call sites of `agekey::validate_recipient`:
  - `trust/recipient/mod.rs:376, 543`
  - `enrollment/seal.rs:99, 221`
  - `recovery/swap.rs:176, 352, 360, 402`
  - `vault/mod.rs:953, 994`
- `crates/gage/src/trust/trustcache.rs`: `known_config` is a full copy of
  the last reviewed `config.toml`. `check_recipient_trust` is at `:425`.
- `crates/gage/src/enrollment/enroll.rs`: the config is loaded before the key
  is generated. `MAX_PENDING_REQUEST_BYTES` is in `enrollment/mod.rs:71`.
- `crates/gage/src/vault/mod.rs`: `CreateSpec` (`:455`), the version
  written at creation (`:1102`), and `Info` (`:392`).
- `crates/gage-cli/src/format_v3_tests.rs`: `write_format_v3_fixture` is
  the generator to copy. `crates/gage/src/testsupport/format_v3.rs` holds
  the constants.
- `crates/gage-cli/src/stderr_golden_tests.rs:171`: the pinned refusal of a
  newer version.

## Decisions (resolved 2026-12-07)

1. **The version API.** `SUPPORTED_FORMAT_VERSIONS: [i64; 2] =
   [3, 4]` and `CREATE_FORMAT_VERSION: i64 = 4`.
   - `VersionSkew::Older` means below 3, and its advice ("re-create it") is
     unchanged.
   - `Newer` means above 4.
   - The message reads "this gage understands 3–4".
2. **Where the kind comes from.**
   `vaultconfig::File::key_kind() -> KeyKind`, where 3 gives `Classic` and 4
   gives `PostQuantum`. Nothing caches it: every write reloads the config
   under the lock, and `Vault` stays stateless.
3. **How a wrong-kind key is reported.** Each module's error enum
   gains a variant that wraps `agekey::Error` with
   `Reason::WrongKind`, mapped to `ErrorKind::Usage`. In config load it is
   the existing `InvalidRecipient` path, with the reason carried. Remedy
   text in the CLI: "this vault uses post-quantum keys (format 4); that key
   is classic", and the reverse.
4. **What the downgrade guard looks like.** A
   `TrustError::FormatVersionChanged { known, found }` raised before any
   recipient prompt whenever the cached `known-config.toml` and the current
   config disagree on `format_version`. It is never offered as a
   confirmable change. Its remedy is `vault remove` and a fresh clone.
5. **How unlock treats a key of the wrong kind.** `Vault::unlock`
   refuses an identity whose kind doesn't match the vault's with a typed
   `UnlockError::KeyKindMismatch`. That is a corrupt or misfiled identity,
   not a wrong passphrase.
6. **ADR-0087's scope.** One ADR, "Format v4: post-quantum recipients",
   covering decisions 1 to 8 of the index. ADR-0086 is marked "Superseded
   by ADR-0087".

### Changes made while implementing

- **The new vault's version follows its device key, not a `CreateSpec`
  field.** `CreateSpec` has no version field. `Vault::create` writes the
  version that matches the kind of `recipients[0]` (this device's key), and
  checks every other key against that kind, so a spec pairing one version
  with the other kind's keys can't be expressed. `InitSpec` gains
  `key_kind: KeyKind`. Frontends pass `vaultconfig::CREATE_KEY_KIND`, and
  tests may pass `Classic` for a v3 vault. This also keeps
  `format_v3_new_vault_writes_the_same_layout` unedited, because a new
  field would have broken its struct literal.
- **One `format_v3_*` line was edited.** `format_v3_reader_rejects_what_the_spec_rejects`
  checked that `format_version = 4` is refused as `Newer`. This build reads
  4, so the case moves to 5, as the stderr golden did. Nothing else in
  `format_v3_*` or `tests/fixtures/format-v3/` changed.
- **`FormatVersionChanged` is a struct** (`trustcache::FormatVersionChanged
  { vault, known, found }`), carried by both `TrustError` and
  `UnlockError`. Unlock and `recover_device` check it before the passphrase
  prompt, `recipient add` checks it before its full-access pre-flight, and
  every blocking trust check runs it first. Its remedy is
  `Remedy::ReRegister`.
- **Wrong-kind remedy.** Every wrong-kind refusal carries a new
  `Remedy::WrongKeyKind { expected, found }`, which the CLI renders as
  "this vault uses post-quantum keys (format 4); that key is classic", or
  the reverse. Enrollment reuses `InvalidPubkey(agekey::Error)` and recipient
  writes reuse `InvalidRecipient(agekey::Error)`. Neither enum needed a new
  variant, because the reason travels in the wrapped error.
- **Reusing an identity file of the other kind** (`identityfile::create`
  finding an existing file) is refused with `KeyKindMismatch` too.
- **Long keys are shortened in error messages**: anything over 90
  characters prints as its first 24 and last 12 characters.

## Tasks (tests first)

- [x] **Dual-version config.**
  - Tests:
    - A v3 config loads with `key_kind() == Classic`, and a v4 config
      with `PostQuantum`.
    - 2 is refused as `Older`, and 5 as `Newer`, with "understands 3–4".
    - `current_format_version_is_three` becomes
      `supported_versions_are_three_and_four` plus
      `new_vaults_are_created_at_four`.
  - Then: implement decision 1. Move the stderr golden to
    `format_version 5`. That edit is deliberate and gets called out in
    review.
- [x] **Kind checked at config load.**
  - Tests: a v4 config holding a classic `pubkey` is refused. A v3 config
    holding an `age1pq1…` key is refused. A v3 config with a plugin key
    still loads.
  - Then: switch `vaultconfig` to `validate_recipient_for(_, key_kind())`.
- [x] **Kind checked at every way in.** Test each refusal on v4, and each
  matching acceptance on v3 and v4:
  - [x] `recipient add` and batch add
  - [x] enrollment seal (the requester's own key is generated by kind, so a
        v4 enroll writes an `age1pq1…` request)
  - [x] enrollment open/approve: a request carrying a classic key is refused
        on a v4 vault
  - [x] recovery enroll, rotate and swap
  - [x] `init --recipient`, `CreateSpec` validation

  Then switch each call site.
- [x] **Encryption fails closed.**
  - Test: a v4 vault whose `.age-recipients` is hand-edited to add a classic
    line fails the write with `MixedKeyKinds`, or with the earlier
    `recipient verify` mismatch. It never produces a file sealed to a mixed
    list.
- [x] **Downgrade guard.**
  - Tests:
    - A v4 clone whose remote rewrites `format_version = 3` and swaps in
      classic keys is refused with `FormatVersionChanged`, before any
      prompt and before any decrypt or encrypt.
    - The same for a v3 clone whose remote rewrites it to 4.
    - An unchanged version still takes the normal recipient-change path.
  - Then: implement decision 4 in `trustcache`.
- [x] **Unlock kind check.**
  - Test: on a v4 vault, an identity file holding a classic key is refused
    with `KeyKindMismatch`.
  - Then: implement decision 5.
- [x] **`init` creates v4.**
  - Tests:
    - A new vault writes `format_version = 4`, an `age1pq1…` device key, a
      post-quantum recovery key, and a `vault-key.age` whose stanzas are
      `mlkem768x25519`.
    - A second device enrolls and reads.
    - `recipient add` re-encrypts on v4.
    - A removal rotates the MAC key on v4 (ADR-0066 holds).
  - Then: give `CreateSpec` a version defaulting to
    `CREATE_FORMAT_VERSION` (tests may ask for 3), and have creation,
    identity and recovery-key generation follow it.
- [x] **v3 still writes.**
  - Test: on a vault created at 3, run insert, edit, remove, `recipient
    add`, enroll/approve and recovery rotate. Each one writes classic keys
    and stanzas, and the vault stays at 3.
- [x] **Enrollment size margin.**
  - Test: a v4 pending request with the longest legal device name is under
    half of `MAX_PENDING_REQUEST_BYTES`.
  - Then: fix that constant's comment.
- [x] **Entry size bound.**
  - Test: a v4 entry with 10 recipients stays under a stated ceiling. This
    pins the per-stanza cost, so a regression shows up.
- [x] **`vault info` shows the format version.**
  - Test: `Info.format_version` is 3 or 4 to match the vault.
  - Then: add the field. The CLI line and the v3 notice come in M2, next to
    `vault import`.
- [x] **Test fallout.** Move the vault-level tests to
  `testsupport::keypair(vault kind)`. These are the roughly 76 hardcoded
  `x25519::generate()`/`age1…` uses across 32 files, for example
  `vault/mod.rs:1426`, `entry/store.rs:307`, `entry/crud.rs:651`,
  `trust/recipient/file.rs:96` and `crypto/vaultkey.rs:311`. To get the
  full list, run `grep -rln 'x25519::\|"age1q' crates`. Pure crypto unit
  tests stay classic. No `format_v3_*` test is edited.
- [x] **Format v4 artifacts.**
  - [x] `doc/format/v4.md`. It is v3 with these changes:
    - recipients are `age1pq1…` and identities `AGE-SECRET-KEY-PQ-1…`
    - `format_version = 4`
    - pending-request `pubkey` is post-quantum
    - a note that the MAC domain tags stay `-v3` (they name the
      construction, not the format)
    - a note that stock `age -R .age-recipients` needs age ≥ 1.3

    Add a row to the version table in `doc/format/README.md` and a link from
    `v3.md`'s header.
  - [x] `tests/fixtures/format-v4/`, written once by an `#[ignore]`d
        `write_format_v4_fixture` in `crates/gage-cli/src/format_v4_tests.rs`.
        Its constants go in `crates/gage/src/testsupport/format_v4.rs`, and
        it gets a `SHA256SUMS` and a README.
  - [x] `format_v4_*` tests in both crates, mirroring `format_v3_*`:
    - the config parses
    - the reader rejects what the spec rejects, including a classic key
    - the identity file unwraps
    - the vault key opens and authenticates every entry
    - the schemas round-trip
    - a pending request opens at a fixed clock
    - the commit layout
    - a new vault writes the same layout
    - the fixture is byte-stable
    - install leaves the fixture alone
    - the CLI unlocks, lists, shows, verifies the trust cache, and lists the
      pending request
  - [x] ADR-0087, filed under "Format and storage" in
        `doc/decisions/README.md`. ADR-0086 is marked superseded.
        `crypto::x25519`'s doc comment points to ADR-0087.

## Definition of done

- Every task above is checked, with its tests green.
- `format_v3_*` and `tests/fixtures/format-v3/` are unedited and green.
- The only golden edited is the stderr version-refusal line.
- `make lint` and `make test` are clean, and CI is green on all three OSes.
