[index](index.md) · [M0](m0-library.md) · [M1](m1-cli.md) · [M2](m2-bindings-docs-qa.md) · **M3** · [#294](https://github.com/distillerylabs/gage-rs/issues/294)

# M3: QA over HTTPS

> **Recommended model: Sonnet.** Test tooling and scenarios for shipped,
> documented behavior. No product code changes.

## Goal

The QA harness proves, from outside the binary, which access token reaches a
real HTTPS git host: with one token for the host, and with one per vault.

## Depends on

M2.

## Design references

- [index](index.md): resolved decisions 2 to 4.
- [ADR-0088](../../../../decisions/0088-per-vault-tokens.md) and
  [git-and-auth.md](../../../../cli/git-and-auth.md).
- [ADR-0014](../../../../decisions/0014-git-crate.md): TLS is the vendored
  OpenSSL on macOS too.

## Decisions to make first (settled)

1. **Trust comes from `SSL_CERT_FILE`**, which the vendored OpenSSL reads. gage
   gains no way to turn certificate checks off, and no trust store changes.
2. **The host is Python's standard library in front of `git http-backend`**, so
   fetches and pushes are real.
3. **It answers as GitHub does**: `401` for a bad token, `404` for a repository
   the token can't see, `403` for a push with a read-only one.
4. **Its log names tokens by label**, never by value.
5. **A missing `python3` or `openssl` fails** the scenario rather than skipping.

## Tasks (tests first)

- [x] **The host** (`scripts/qa/https-git-server.py`) and its helpers in
  `qa-env.sh`.
- [x] **`17-https-host-token.sh`**: `init` asks for the token and publishes; a
  second vault reuses it; a clone without one is refused and leaves nothing;
  two people sync; refused, read-only and revoked tokens; an untrusted
  certificate gets no request.
- [x] **`18-https-vault-tokens.sh`**: two vaults each send only their own token;
  a vault without one uses the host's; a revoked one never causes the host's to
  be sent; `logout --vault` returns to the host's; a token for another
  repository isn't stored; `clone --vault-token`, accepted and refused; a token
  isn't sent to another host name.
- [x] **Both** check that no token is in config, data or output.
- [x] **Docs**: the QA README and the gage-qa agent.

## Definition of done

- Every task above is checked, and the assertions are shown to fail against a
  host that takes any token and a log that shows the host's token sent.
- `make qa`, `make lint` and `make test` are clean, and the QA workflow is green
  on Linux and macOS.
