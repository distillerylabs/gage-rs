[index](index.md) · [M0](m0-pq-crypto.md) · [M1](m1-format-v4.md) · [M2](m2-import.md) · **M3** · [#270](https://github.com/distillerylabs/gage-rs/issues/270)

# M3: Bindings, docs, security model, QA

> **Recommended model: Sonnet.** This milestone is well specified and
> additive. The library behaviour is settled by M2, and what remains is
> surfacing it in the bindings, describing it in the docs and covering it
> in QA.

## Goal

The mobile bindings create v4 vaults and report a vault's format. The user
docs and security model describe post-quantum keys, the v3 → v4 migration,
and what migration does not protect. `make qa` exercises the migration end
to end.

## Depends on

[M2](m2-import.md).

## Design references

- [index](index.md): "Out of scope" (ciphertext already pushed) and
  decision 7.
- `crates/gage-ffi/src/lib.rs`:
  - `InitializedVault` (`:435`), whose doc comment says
    `AGE-SECRET-KEY-1...`
  - `init_vault` (`:523`)
  - `EnrollmentRequest` (`:471`)
- `crates/gage-ffi/src/tests.rs`: the key-prefix asserts at `:733`, `:792`
  and `:885`.
- `doc/cli/`:
  - `vaults.md`: creating a vault, `--recipient`, the recovery key, "When
    `vault info` refuses"
  - `identities-and-recipients.md`: identity, recovery key, recipients
  - `enrollment.md`: the example keys, and "What a pending request is, on
    disk"
  - `getting-started.md` and `configuration.md`: the example keys
- `doc/design/security-model.md` and `doc/design/gage-cli-design.md`: the
  "Recovery key at `init`" and "Decryption methods are per-device" sections.
- `scripts/qa` and the `gage-qa` agent's scenario catalogue.

## Decisions to make first

Resolved 2026-12-08, as proposed.

1. **How the bindings show the format.** A `format_version: i64` field on
   the vault info record. No `KeyKind` enum crosses FFI, because the app
   only needs to say "classic" or "post-quantum" and can map the number to
   that. The bindings had no vault info record, so this adds one:
   `VaultInfo`, returned by `Vault::info()`, holding only
   `format_version` for now.
2. **Whether the bindings get import.** No. Migration is a CLI job. An app
   that opens a v3 vault keeps working, since the library reads and writes
   v3.

## Tasks (tests first)

- [x] **Bindings.**
  - Tests in `gage-ffi/src/tests.rs`:
    - `init_vault` returns a recovery key starting `AGE-SECRET-KEY-PQ-1`
      and a device pubkey starting `age1pq1`
    - enrollment from the app on a v4 vault produces an `age1pq1` request
    - vault info reports 4 for a new vault and 3 for a v3 vault opened
      through the bindings
  - Then: add the field, fix the doc comments, and update the existing
    prefix asserts.
- [x] **User docs.** Update the `doc/cli/` pages listed above:
  - The example keys become post-quantum. Shorten them with `…`, since a
    real one is about 1,960 characters.
  - Add a "Moving a vault to post-quantum keys" section to `vaults.md`.
    It describes `init`, then `vault import`, then enrolling the other
    devices, then `vault remove` for the old vault. It also covers what
    stays exposed and why to rotate secrets.
  - `vault info`'s format line.
- [x] **Security model.** Add an entry to `security-model.md`:
  - New vaults use post-quantum keys.
  - v3 vaults are classic, and stay exposed to harvest-now-decrypt-later
    until imported.
  - Import doesn't protect ciphertext already pushed.
  - Bigger stanzas make re-encryption slower.
- [x] **Design doc.** In the recovery-key section, the key is post-quantum
  and about 77 characters, so the QR code and re-type are unchanged. In
  "per-device methods", say that a v4 vault can't hold classic or plugin
  keys, and why (age's `postquantum` label).
- [x] **CHANGELOG.** Under Unreleased:
  - format v4
  - post-quantum by default
  - `vault import`
  - v3 still fully supported
  - advice for older builds (they refuse v4 with "upgrade gage")
- [x] **QA.** Add a scenario to `scripts/qa`: Alice runs a v3 vault built
  from the fixture, runs `init` for a v4 vault, runs `vault import`, Bob
  enrolls in the v4 vault and reads an entry, and Alice runs `vault remove`
  on v3. Add a refusal scenario: `recipient add` with a classic key on v4.
  `make qa` passes.

## Definition of done

- Every task above is checked, with its tests green.
- The docs describe only what has shipped.
- `make lint`, `make test` and `make qa` are clean, and CI is green on all
  three OSes.
- [index](index.md)'s status column is all `[x]`, and #263's acceptance
  criteria are met.
