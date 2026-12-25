# ADR-0088: A vault's own token comes before its host's, and is never replaced by it

- Status: Accepted
- Origin: [#282](https://github.com/distillerylabs/gage-rs/issues/282) (plan:
  [vt1-per-vault-tokens](../implementation/04_vault-tokens/plans/vt1-per-vault-tokens/index.md)),
  implemented in [#283](https://github.com/distillerylabs/gage-rs/issues/283)
- Extends: [ADR-0020](0020-remote-auth.md) and
  [ADR-0082](0082-removing-a-vault-from-a-device.md)

## Context

A token was stored per host, so every vault on a host shared one. gage also
advises a fine-grained token limited to the vault's repository. With two
vaults on github.com those two rules conflict: the second vault needs a
broader token, or overwrites the first one's.

## Decision

**A vault can have its own token, at
`$GAGE_STATE/vault-tokens/<vault-id>/<host>`.** It is keyed by vault id
([ADR-0006](0006-vault-id-keying.md)), so a rename keeps it. The host stays
part of the key, so a token still goes only to the host it was stored for,
and a vault whose remote moves doesn't take its token along.

**The lookup is the vault's token, then the host's, then anonymous.** Every
fetch, push and access check of a vault uses it, through
`RemoteOptions::for_vault`.

**Only an absent or empty vault token falls back.** One the host refuses, or
that others can read, is an error. Trying the host's token next would hide
an expired token, and would send a broader credential than the person chose
for this vault. The error's remedy is `AuthLoginVault { vault, host }`. It
is an access remedy, so no wrapper shadows it
([ADR-0079](0079-access-remedy-is-never-shadowed.md)).

**A clone can take a token, and stores it for the new vault only.**
`Vault::clone_remote_with_token` offers it in place of the host's. The vault
id is known only once the vault is cloned, so the token is stored in the
step that registers the clone, just before the registration is saved. If
that step fails, the token that was there before is put back. A refusal
carries no remedy, because logging in to the host would not change it. The
token is an argument, not a `CloneSpec` field, because `CloneSpec` has a
`Debug`.

**The bindings' `init_vault` checks its token before making anything and
stores it after.** A new vault's id exists only once it is made. If the
token can't be written then, the call returns the vault and warns with
`AuthLoginVault`: an error would lose the recovery key, which is returned
nowhere else.

**Removing a vault from a device deletes its tokens**, unless another
registration has the same vault id. The host's token is still left alone.

**Format v4 is amended, not bumped.** The file is device-local, no vault
refers to it, and a gage that doesn't know it still reads every vault
correctly. `format_version` belongs to a vault, so a bump would refuse
vaults that haven't changed. The
[format README](../format/README.md#the-rule) states the exception and its
conditions.

## Consequences

- Two registrations of one vault id share its token. Cloning a vault again
  with another token replaces it for both. The id comes from the cloned
  config, so whoever controls a repository can choose the id its token is
  stored under. The worst they can do is replace another vault's token on
  the same host, whose next sync is then refused and names that vault.
- An older gage ignores the file and uses the host's token.
- A vault whose own token has expired stops syncing even when the host's
  token would work. Logging out of the vault returns it to the host's.
- `Vault::check_remote(None)` tests what a sync would send. A candidate
  token passed to a check still reports a refusal with `AuthLogin`
  ([ADR-0080](0080-remote-access-check.md)).
