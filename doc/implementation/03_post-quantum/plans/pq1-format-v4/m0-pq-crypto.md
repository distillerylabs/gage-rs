[index](index.md) · **M0** · [M1](m1-format-v4.md) · [M2](m2-import.md) · [M3](m3-bindings-docs-qa.md) · [#267](https://github.com/distillerylabs/gage-rs/issues/267)

# M0: Post-quantum key type (additive, no format change)

> **Recommended model: Opus.** This milestone changes how a private key is
> parsed, held in locked memory, and wrapped in an identity file. A mistake
> here leaks key material or accepts a key of the wrong kind. None of the
> existing tests would notice either failure.

## Goal

The library can generate, parse, hold, wrap and decrypt with a
post-quantum (`age::pq`) key as well as a classic X25519 one, and it
validates `age1pq1…` recipients. Nothing on disk changes yet: `init` still
writes v3, and no vault holds a post-quantum key. After M0, everything M1
needs exists and is unit-tested on its own.

## Depends on

The parent branch `263-post-quantum-format-v4` (these docs).

## Design references

- [index](index.md): facts and resolved decisions.
- `crates/gage/src/crypto/x25519.rs`: the one module that names the
  deprecated classic types (ADR-0086).
- `crates/gage/src/crypto/crypt.rs`: `Recipient`, `Kind`, `encrypt`,
  `decrypt`, and the error enum.
- `crates/gage/src/crypto/identity.rs`: `SECRET_KEY_PREFIX`,
  `KeyLine::parse`, `Identity::x25519()`, `for_tests`, `parse`.
- `crates/gage/src/crypto/agekey.rs`: the shape-only Bech32 check
  (ADR-0022), with `MAX_LENGTH = 90`.
- `crates/gage/src/storage/identityfile.rs`: `create` (around `:180`),
  `key_line` (`:427`) and `format_identity_file` (`:473`).
- `crates/gage/src/recovery/key.rs`: `new_recovery_key` and
  `verify_recovery_key`.
- `crates/gage/src/crypto/memlock.rs`: `KEY_SIZED`, test only.
- age 0.13: `age::pq::{Identity, Recipient}`. The identity HRP is
  `AGE-SECRET-KEY-PQ-`, the recipient HRP is `age1pq`, and the stanza tag
  is `mlkem768x25519`. The `postquantum` label makes
  `Encryptor::with_recipients` return `IncompatibleRecipients` when a
  file's recipients mix kinds.

## Decisions (resolved 2026-12-07)

1. **Where `KeyKind` lives.** `crypto::KeyKind { Classic, PostQuantum }`,
   re-exported from `lib.rs` because frontends (the CLI's `vault info`, the
   bindings) name it.
2. **The length rules in `agekey`.** The cap depends on the HRP.
   - `age` and plugin HRPs keep 90.
   - `age1pq` must be exactly the X-Wing length, derived once from a
     generated key in a test, then made a `const`.

   The check stays shape-only.
3. **How `Identity` exposes its key.**
   `pub(crate) fn decryptor(&self) -> Box<dyn age::Identity>`, which
   re-parses the locked line for each operation, as `x25519()` did. It
   replaces `x25519()`. The other option, an enum return, would leak the age
   types to every caller.
4. **How `format_identity_file` is called.** It takes
   `(secret_line: &SecretString, recipient: &str)` rather than an
   `&age::x25519::Identity`, so a single writer handles both kinds.
5. **The test constructor.** `Identity::for_tests(&age::x25519::Identity)`
   keeps its signature, since about 40 tests call it. Building either kind
   goes through a new `Identity::generate_for_tests(KeyKind)`. M1 can move
   callers over as it touches them.

## Tasks (tests first)

- [x] **`crypto::pq` and `KeyKind`.**
  - Tests: a generated post-quantum identity round-trips through its string
    form, its recipient parses as `age::pq::Recipient`, and the identity
    decrypts what was sealed to that recipient.
  - Then: add `crypto/pq.rs` with `generate()` and the `Recipient` alias,
    and a `KeyKind` that has `of_secret_line(&[u8])` and
    `of_recipient(&str)` classifiers. The classifiers check
    `AGE-SECRET-KEY-PQ-1` before `AGE-SECRET-KEY-1`.
- [x] **`agekey` accepts post-quantum recipients.**
  - Tests: a real `age1pq1…` passes, and a truncated or overlong one fails
    with `WrongLength`. A classic recipient over 90 characters still
    fails. The existing plugin and classic vectors are unchanged.
  - Then: add per-HRP caps.
- [x] **`agekey::validate_recipient_for(s, KeyKind)`.**
  - Tests: a classic key checked as post-quantum fails with
    `Reason::WrongKind { expected, found }`, and the reverse fails too. A
    plugin key checked as post-quantum is `WrongKind`, and checked as
    classic it is accepted (unchanged).
  - Then: implement it. `validate_recipient` stays as it is. Its callers
    switch over in M1.
- [x] **`crypt` encrypts to post-quantum recipients.**
  - Tests:
    - Round-trip with one post-quantum recipient and with three.
    - Mixing a classic and a post-quantum recipient gives
      `Error::MixedKeyKinds`, not `Encrypt`, and its kind is `Usage`.
    - A post-quantum file isn't readable by a classic identity
      (`NotARecipient`).
  - Then: add `Kind::Pq`, branch `Recipient::parse` on the HRP, and map age's
    `IncompatibleRecipients` to the new variant.
- [x] **`Identity` holds either kind.**
  - Tests:
    - `KeyLine::parse` accepts a post-quantum line and derives its
      `age1pq1…` recipient.
    - `decryptor()` decrypts for both kinds.
    - `Debug` never prints the key, for either kind.
    - `Drop` zeroes the buffer, as the existing test checks for classic
      keys.
    - `generate_for_tests(KeyKind)` builds both kinds (decision 5).
  - Then: add a private `kind` field and `decryptor()`, and remove
    `x25519()`. Document the recorded gap: age expands the ML-KEM secret on
    the unlocked heap for each operation, just as it does with X25519's
    `StaticSecret` today.
- [x] **Identity files with a post-quantum key line.**
  - Tests:
    - `identityfile::create` with `KeyKind::PostQuantum` writes a file whose
      key line starts with `AGE-SECRET-KEY-PQ-1`, and it unwraps with the
      passphrase.
    - `key_line` finds a post-quantum line.
    - An existing classic identity file still opens, so the v3 file is
      unchanged.
  - Then: `create` takes a `KeyKind`, and `format_identity_file` takes
    strings (decision 4). For now, every caller passes `Classic`.
- [x] **Recovery key by kind.**
  - Tests: `new_recovery_key(PostQuantum)` gives a line of about 77
    characters that `verify_recovery_key` accepts and maps to its
    recipient. The classic path is unchanged.
  - Then: add the parameter. Every caller passes `Classic` until M1.
- [x] **A test keypair helper.**
  - Test: `testsupport::keypair(KeyKind)` returns the secret line and the
    recipient for each kind.
  - Then: add the helper. M1 moves the vault-level tests onto it.
- [x] **Memlock with a post-quantum-sized line.** Add a case for a line of
  about 77 bytes next to `KEY_SIZED = 74`. Leave the existing constant
  alone.
- [x] **`crypto::x25519`'s doc comment** says it serves classic (v3) vaults.
  M1 adds the pointer to ADR-0087.

## Definition of done

- Every task above is checked, with its tests green.
- No file gage writes has changed: `format_v3_*` passes unedited, and
  `init` still writes v3.
- `make lint` and `make test` are clean, and CI is green on all three OSes.
