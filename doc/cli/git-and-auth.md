# Git remotes and authentication

gage never runs a `git` binary. Every git operation goes through the git
library linked into gage (libgit2), and gage cuts that library off from
your git configuration entirely: system, global and XDG git config files
are never read. That has consequences worth knowing up front rather than
discovering by surprise:

- **`~/.ssh/config` is not read.** Host aliases, `IdentityFile`,
  `ProxyCommand`: none of it applies. A remote spelled
  `git@internal:secrets/work-vault.git` that relies on a `Host internal`
  block won't connect.
- **Git credential helpers are not used.** gage has its own token store
  (below).
- **`url.<base>.insteadOf` rewrites are ignored**, as is every other
  setting in your git config. A rewrite in your global config can't
  redirect a vault's push somewhere else.

## Giving a vault a remote

```
gage init <name> --remote <url>
gage git set-remote <name> <url>
gage clone <url> [--name NAME] [--dir DIR] [--device NAME]
```

`init --remote` and `clone` also take
[`--vault-token`](#a-token-for-one-vault).

A URL with credentials in it (`https://user:secret@host/...`, or any
username on `http(s)`) is refused (exit `2`): it would be stored and shown
in the clear. Store a token with `gage auth login` instead. An SSH username,
as in `ssh://git@host/...`, is fine. A vault set up with one before this
keeps working, doesn't show it in `vault info`, and loses it when you run
`git set-remote` with a clean URL.

- **`init --remote`** creates the vault and publishes its first commit
  straight away. gage never creates the repository for you: point it at an
  empty one you made on your git host. If the URL names a repository that
  doesn't exist, init says to create an empty one first; the local vault is
  kept, and `gage push` publishes it once the repository exists. If the
  remote can't be reached at all, init still succeeds, says so, and the
  next successful sync publishes the vault. For an HTTPS remote with no
  token stored for its host, init asks for one (a blank answer skips it,
  for hosts that need none).
- **`git set-remote`** sets or changes the vault repository's `origin`
  and gage's own record of it in your global config, in one step, so
  `gage vault info` never reports a stale remote. It contacts nothing. A
  vault can start local-only and gain a remote this way later.
- **`clone`** copies an existing vault and registers it on this machine.
  `--name` defaults to one inferred from the URL, `--dir` to
  `$GAGE_DATA/vaults/<name>`, and `--device` to this machine's normalized
  hostname. Cloning gets you the vault's files and history; it does not
  grant access to their contents. If this device can't decrypt anything
  yet, clone says so. On a terminal it offers to
  [enroll](enrollment.md) this device straight away (`[Y/n]`); otherwise
  it points at the commands that get you access. A clone that fails leaves
  nothing half-made behind.

Network work gives up after 30 seconds (one window for a whole sync's
fetch and push) rather than hanging a terminal on a dead host.

Enrolling a device needs **write** access to the remote: `gage identity
enroll` commits and pushes its request. `gage auth login` warns about a token
that can read but not write. A token stored some other way is only found out
at the push, and the error names `gage auth login`. A device without write access joins by the manual path
instead (`gage identity add` there, `gage recipient add` here). See
[Adding a device](enrollment.md#enrollment-needs-the-network-and-fails-if-it-cant-reach-it).

## HTTPS with a token: the supported path

```
gage auth login  [--host HOST | --vault NAME]  # store a token
gage auth status [--host HOST | --vault NAME]  # what is stored
gage auth logout [--host HOST | --vault NAME]  # forget it
```

This works the same against GitHub, GitLab, Gitea, Bitbucket or a
self-hosted server. It's not a GitHub feature; it's what follows from SSH
config not being honored. A token is stored for a *host*, and every vault
on that host uses it unless it has [its own](#a-token-for-one-vault).
`--host` defaults to the host of the current vault's `origin`.

- **Scope the token as narrowly as your host allows.** On GitHub, use a
  fine-grained personal access token limited to the vault's repository,
  not a classic `repo`-scoped token that reaches every private repository
  you own. `gage auth login` reminds you at the prompt.
- **You bring the token; gage never issues one.** There is no OAuth
  device flow, on purpose: on GitHub a device-flow grant is scope-based and
  reaches every private repository you own, which is broader than a
  properly scoped token.
- **The token is typed at a prompt, never passed as an argument**, where
  it would land in your shell history and the process list.
- **It is only ever sent to the host it belongs to.** gage hands it over
  when that host asks for credentials, and never to a different host,
  including one a redirect points at: redirects are followed only on the
  first request of an operation. A host that rejects it gets no second
  try; the operation fails.
- **A token is never sent over cleartext `http://`**, except to this
  machine (`localhost` or a loopback address). A remote there that asks for
  credentials fails (exit `5`) and says to use its HTTPS URL. One that
  doesn't ask, such as a public repository, still works.
- **`login` tests the token before storing it** when the current vault's
  remote is on that host. It asks the host for the repository's refs for
  fetching and for pushing, and stops there: nothing is fetched or pushed.
  - A token that can read and push is stored, and `login` says so.
  - A token the host refuses is **not stored** (exit `5`), so a mistyped or
    wrongly scoped token never replaces a working one.
  - A token that can read but not push is stored with a warning: syncing
    pulls, but writes, approvals and enrolling a device will be refused.
  - If the host can't be reached, the token is stored unchecked, with a
    warning.
  - A token for any other host (`--host` naming one no current vault uses)
    is stored without a check, and `login` says it wasn't checked.
- **A rejected or expired token fails legibly** (exit `5`), naming the
  host and `gage auth login` as the fix (`gage auth login --vault NAME`
  for a vault's own token), rather than a bare HTTP 401 or 403.
- **Tokens are stored at `$GAGE_STATE/tokens/<host>`**, mode `0600`, in
  local device state that is never synced (see
  [Configuration](configuration.md)): a token can always be had again by
  logging in. A token file anyone else can read is refused (exit `5`)
  rather than used, with the fix named.

A remote that is a local path (a bare repository on a mounted disk, say)
needs no token.

### A token for one vault

A token limited to one repository can't serve a second vault on the same
host. Give each vault its own instead:

```
gage auth login --vault work
```

- **A vault uses its own token if it has one, then its host's, then none.**
  Fetches, pushes and the check `login` makes all follow that order.
- **The host's token is never tried in place of a refused one.** If the
  vault's token has expired or lacks access, the command fails (exit `5`)
  and names `gage auth login --vault NAME`, even when the host's token would
  have worked. `gage auth logout --vault NAME` returns the vault to the
  host's token.
- **It still belongs to a host.** It is stored for the host of the vault's
  `origin` and only sent there. If `git set-remote` moves the vault to
  another host, the vault uses that host's token.
- **`--vault-token` on `clone` and `init --remote`** prompts for a token,
  uses it, and stores it for that vault only, since both contact the remote
  before `auth login --vault` could name the vault. It takes no value. A
  blank answer stores nothing and uses the host's token. It needs an
  `https://` remote (or `http://` to this machine). A `clone` that fails
  stores nothing.
- **`login --vault` tests the token** against that vault's remote, as
  `login` does for a host.
- **`status`** lists each vault token as `vault NAME  HOST  configured`.
  `status --vault NAME` says whether that vault uses its own token or the
  host's.
- **`logout --vault NAME`** forgets the vault's tokens for every host.
  `gage vault remove` does the same, unless another registration is a clone
  of the same vault.
- **Two registrations of one vault share its token**, so cloning it again
  with another token replaces it for both.

Vault tokens are stored at `$GAGE_STATE/vault-tokens/<vault-id>/<host>`,
with the same permissions and checks as a host's, and are never committed.
An older gage ignores them and uses the host's token.

## SSH remotes

SSH is best-effort. A plain SSH remote (`git@github.com:you/vault.git`,
or an `ssh://` URL) works if `ssh-agent` is running and holds a key the
host accepts. gage asks the agent for credentials and nothing else: it
reads no key files and runs no `ssh` program.

What won't work is anything that needs `~/.ssh/config`. If the remote's
host isn't a resolvable host name, gage assumes it is an alias, refuses
(exit `2`) and says so, pointing you at the HTTPS URL. If ssh-agent can't
be reached, the operation fails (exit `5`) with the same advice.

The iOS and Android builds have no SSH at all
([ADR-0062](../decisions/0062-no-ssh-on-mobile.md)): there an SSH remote is
refused up front (exit `2`) with a pointer to the HTTPS URL.

## What gage doesn't model

For git operations gage has no command for (branches and tags, `gc`,
`fsck`, the reflog and the rest of git's long tail), remember that a vault
is an ordinary git repository at a known path (`gage vault info` shows
it). `cd` there and use the real `git` CLI. There is deliberately no
`gage git -- <args...>` passthrough.
