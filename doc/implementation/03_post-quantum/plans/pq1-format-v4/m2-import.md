[index](index.md) · [M0](m0-pq-crypto.md) · [M1](m1-format-v4.md) · **M2** · [M3](m3-bindings-docs-qa.md) · [#269](https://github.com/distillerylabs/gage-rs/issues/269)

# M2: `vault import` (v3 → v4)

> **Recommended model: Opus.** Import writes every secret a user has into
> a second vault under two locks. It must be all-or-nothing:
>
> - It must never leave a half-imported destination.
> - It must never touch the source.
> - It must never encrypt before the destination's recipient list has been
>   confirmed.
>
> The ordering is the risk, not the API.

## Goal

`gage vault import --from <v3-vault> [--to <v4-vault>]` copies every entry
of a v3 vault into a v4 vault in one commit. It keeps each entry's fields
and timestamps, and the source is left byte-identical. With `init`, this is
the whole migration path.

## Depends on

[M1](m1-format-v4.md).

## Design references

- [index](index.md): resolved decisions 1, 7 and 8, plus "Out of scope"
  (ciphertext already pushed).
- `crates/gage/src/entry/movecopy.rs`: `move_or_copy`, the model to follow.
  Import is its bulk, timestamp-keeping cousin.
- `crates/gage/src/entry/crud.rs`:
  - `with_two_vault_locks` (`:466`), which takes the locks in vault-id
    order (ADR-0047)
  - `reset_dirty_work_tree` (`:552`)
- `crates/gage/src/vault/mod.rs`: `after_dest_committed` (`:777`) and `Info`.
- `crates/gage/src/sync/remotesync.rs`: `push_after_write` (`:558`).
- `crates/gage-cli/src/commands/vault.rs` and `movecopy.rs` show how the CLI
  unlocks two vaults. `crates/gage-cli/src/registry.rs` is the command
  registry, and `tests/fixtures/help/` holds the help snapshots.

## Decisions to make first

Resolved 2026-12-08: all five as proposed below, with these refinements,
which came out of the code:

- **`ImportError` has `Config`, not `Io`.** The version checks read each
  vault's committed config (`Vault::key_kind`), which fails with
  `vaultconfig::Error`. Import removes no files itself, so an `Io`
  variant would have nothing to carry.
- **The source is read, never reset.** `mv`/`cp` reset both working trees
  under the locks. Import resets only the destination's: a reset discards
  files, and the source must stay byte-identical. Both locks are still
  taken in vault-id order (ADR-0047), so nothing writes the source
  mid-import. The source is read as `ls` and `show` read it, from the
  working tree.
- **The commit message is `gage: vault import`**, added to the commit
  table in `doc/format/v4.md` §2.8. It names no entry. A source with no
  entries imports nothing and makes no commit.
- **A pending push is reported as other writes report it:** a warning
  through the prompter. The commit stands. `ImportResult` holds no push
  state.

1. **The library signature.** Proposed: `Vault::import_from(&self, source:
   &Vault, source_identity: &Identity, identity: &Identity, prompter: &dyn
   Prompter) -> Result<ImportResult, ImportError>`, with `self` as the
   destination. `ImportResult` holds `{ imported: Vec<(Uuid, Uuid)> }`
   (source id to destination id).
2. **`ImportError` variants.** Proposed:
   - `NotClassicSource { name }`
   - `NotPostQuantumDest { name }`
   - `SameVault`
   - `DestNotEmpty { entries }`
   - `UnreadableSourceEntry { id, source }`
   - `#[from]` conversions for `Lock`, `Git`, `Trust`, `Entry` and `Io`

   Each variant maps to an `ErrorKind` and a `Remedy` the same way
   `MoveError` does.
3. **Failure cleanup.** Proposed: on any error after the first destination
   write, call `reset_dirty_work_tree` on the destination before the error
   is returned. This removes untracked new entry files too. The test pins
   that `gitrepo::reset_hard` clears them; if it doesn't, add a clean step.
   Don't leave the cleanup to the next write.
4. **Whether only v3 → v4 is allowed.** Proposed: yes. `cp`/`mv` already
   cover copying between any two vaults. `import` exists to migrate, and
   holding it to v3 → v4 keeps its error messages sharp.
5. **CLI shape.** Proposed:
   - one-shot only, not available in session mode
   - `--from` is required, and `--to` defaults to the active vault
   - one summary line, "imported N entries from <from> into <to>"
   - a closing note pointing at `vault remove <from>` and at the advice to
     rotate secrets (M3 writes the doc that note links to)

## Tasks (tests first)

### Library (`crates/gage`)

- [x] **Happy path.**
  - Test: a v3 source with five entries, one carrying extra fields and a
    multi-line value, imports into an empty v4 destination.
    - Each destination entry has the same title, description, value,
      fields, `created`, `updated` and `updated_by`.
    - Each destination entry has a fresh id and authenticates under the
      destination's MAC key.
    - There is one new commit in the destination, and it is pushed.
  - Then: implement `import_from`.
- [x] **The source is untouched.**
  - Test: every file in the source tree and its `HEAD` are byte-identical
    afterwards, and nothing was pushed to the source's remote.
- [x] **Wrong versions are refused**, before any lock: v4 to v4, v3 to v3,
  v4 to v3, and the same vault. Each returns its typed error.
- [x] **A destination with entries is refused** with `DestNotEmpty`, and
  nothing is written.
- [x] **The destination's trust is confirmed first.**
  - Test: if the destination's recipient list changed since this device
    last reviewed it, the prompter is asked before any entry is written.
    Declining writes nothing.
- [x] **A failure partway through leaves the destination as it was.**
  - Test: inject a failure at entry k of n (through `Prompter` or an
    unreadable source entry k). The destination's tree and `HEAD` are
    byte-identical to before, with no untracked files.
- [x] **One unreadable source entry aborts the whole import.**
  - Test: a source entry with a bad `auth` line gives
    `UnreadableSourceEntry { id }`, and the destination is unchanged.
- [x] **A failed push doesn't fail the import.**
  - Test: with an injected `RemoteSyncer` failure, the destination commit
    is still made, and the result reports the push as pending, as other
    writes do.
- [x] **`cp`/`mv` across versions.**
  - Test: copying a single entry from v3 to v4 and from v4 to v3 works,
    because each vault enforces only its own kind of key. This needs no new
    code. The test pins it.

### CLI (`crates/gage-cli`)

- [x] **`vault import` is registered** in `registry.rs` with
  `takes_entry_query = false` and one-shot only. Refresh the help snapshots
  deliberately.
- [x] **In-process CLI tests:**
  - the success output and exit code 0
  - each `ImportError` mapped to its exit code and remedy text
  - in session mode, the command is refused as not available
- [x] **`vault info`** prints `format: 4 (post-quantum keys)` or
  `format: 3 (classic keys; see \`gage vault import\`)`. Refresh the
  goldens.

## Definition of done

- Every task above is checked, with its tests green.
- No `format_v3_*` or `format_v4_*` test is edited.
- The help snapshot changes are visible in review.
- `make lint` and `make test` are clean, and CI is green on all three OSes.
