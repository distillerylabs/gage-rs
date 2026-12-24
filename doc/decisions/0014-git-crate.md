# ADR-0014: `git2`, statically vendored

- Status: Accepted
- Origin: Q-GIT-CRATE ([entry](../archive/rust-port/open-questions.md#q-git-crate))

## Context

All git operations run in-process; gage never shells out to `git`. The
candidates were `gix` and `git2`.

## Decision

`git2` 0.22 (libgit2 2.0.0), with `default-features = false` and features
`https`, `vendored-libgit2`, `vendored-openssl`, plus `libz-sys` with
`static`. SSH was added later ([ADR-0015](0015-ssh.md)).

`gix` was rejected because it has no push: nothing in `gix` or
`gix-protocol` implements the receive-pack client, and gage pushes after
every write. Revisit only if the crate grows a push client.

## Consequences

- libgit2 honors the user's git config unless told not to
  ([ADR-0016](0016-git-isolation.md)).
- `deny.toml` allows `Unicode-3.0` (`url` → `idna` → ICU). libgit2's GPLv2
  with linking exception permits static linking into an Apache-2.0 binary.
- A C dependency means following libgit2 and OpenSSL advisories; `make
  audit` covers the `-sys` crates.
- **Status never writes the index.** libgit2 2.0 refreshes stale index
  entries on every status by default. gage reads status without the vault
  lock, so it always passes `update_index(false)`; a refresh could race a
  writer that holds the lock.
- **TLS on macOS and iOS is the vendored OpenSSL**, not Secure Transport
  (since git2 0.22). A chain OpenSSL can't verify is put to the system trust
  store (`GIT_HTTPS_APPLE_SECTRUST`), so a CA in the keychain still counts.
  gage must not set libgit2's certificate locations on Apple targets: that
  turns the system trust store off.
- libgit2's OpenSSL client accepts TLS 1.2 and later only.
- Repo-local config is also pinned at init (`core.autocrlf=false`) as
  defense in depth for a vault opened by stock git.
- Merges never use `merge_trees` ([ADR-0019](0019-file-merge.md)).
