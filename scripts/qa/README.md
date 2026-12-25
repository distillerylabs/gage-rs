# Local QA harness

Black-box tests of the `gage` binary as several people on separate
machines, sharing vaults through git, without leaving the machine. This complements
the in-process suite (`make test`): it runs the real binary with real
prompts, real git remotes and real terminals, the way users do.

```
make qa                       # build, run every scenario, check coverage
make qa ARGS="04 06"          # only scenarios whose names start with these
scripts/qa/run-all.sh 04 06   # the same without make
```

The whole catalog takes a few minutes. The summary reports assertion
counts, which commands in the root help were never run, which exit
codes 0-7 were never asserted, and whether the real `~/.config/gage`,
`~/.local/share/gage` and `~/.local/state/gage` were left untouched. It
exits non-zero if any of those fail.

## How it isolates

- **A persona is a machine.** `alice`, `bob` and so on each get their own
  `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_STATE_HOME` under
  `$QA/s/<scenario>/<persona>/`. Every gage process runs under `env -i`
  with only those, plus `PATH`, `TMPDIR` and a fake `$EDITOR`.
- **Remotes are bare repos on local paths**, which need no token or
  network. An "unreachable" remote is a path that doesn't exist.
- **HTTPS remotes are the same bare repos behind a loopback host** that
  takes access tokens (`https_host`, below). It needs `python3` and
  `openssl`; without them its scenarios fail rather than skip.
- **Prompts are answered from stdin.** With piped stdin, gage reads
  passphrases and confirmations as lines. The few prompts that refuse
  piped input by design run on a real pty through `expect` (`tty.exp`):
  the recipient-change review, the conflict menu, the recovery key shown
  on screen, and the interactive session. Without `expect` installed,
  those assertions are recorded as SKIP.

## Files

| File | What it is |
|---|---|
| `qa-env.sh` | The library: `scenario`, `step`, `g`/`gtty`/`as` runners, `expect_*` assertions, helpers (`new_vault`, `put`, `unlock`, `bare_remote`) |
| `https-git-server.py` | The loopback HTTPS git host: checks a token, then hands the request to `git http-backend` |
| `tty.exp` | Runs a command on a pty and answers a scripted dialogue |
| `editor-sed.sh` | A non-interactive `$EDITOR` driven by `QA_EDIT_EXPR` |
| `scenarios/NN-*.sh` | The catalog. Each runs standalone |
| `run-all.sh` | Runs the catalog and checks the run as a whole |

Each run writes the following under `$QA`, a fresh temp directory unless
you set one:

- `results.tsv`: one row per assertion.
- `coverage.tsv`: one row per command run.
- `summary.txt`
- `s/<scenario>/log/transcript.txt`: every command with its stdin, exit
  code and output.

Passphrases are redacted from transcripts. The throwaway recovery keys and
tokens the scenarios create are not.

## HTTPS remotes and access tokens

`https_host` starts a git host on `127.0.0.1` for the scenario and stops it
when the scenario exits. Fetches and pushes to it are real, over TLS the
unmodified binary verifies: every persona trusts the host's throwaway
certificate through `SSL_CERT_FILE`, which gage's OpenSSL reads. Nothing is
added to the system's trust store.

```bash
https_host
R="$(https_remote team)"                 # https://127.0.0.1:<port>/team.git
grant alice-token "$TOKEN" team rw       # label, token, repo (or '*'), rw|ro
g alice -i "$(lines "$TOKEN")" -- auth login --host 127.0.0.1
requests_mark
g alice -- pull
expect_request '^alice-token GET team git-upload-pack 200$'
revoke alice-token
```

- It answers as GitHub does: `401` for no token, an unknown or a revoked one,
  `404` for a repository the token has no grant for, `403` for a push with
  an `ro` one.
- `expect_request` and `expect_no_request` match the host's request log since
  the last `requests_mark`, as `<label> <method> <repo> <service> <status>`.
  The label is `anonymous` with no credentials and `unknown` for a token with
  no grant. This is how a scenario proves which token was sent, and which
  wasn't.
- libgit2 sends each operation's first request without credentials, so an
  `anonymous ... 401` before each authenticated request is normal.
- `$HTTPS_LOCALHOST_URL` is the same server as `localhost`: another host, as
  far as gage's tokens go.
- `expect_nowhere <token>...`, run last, checks that no token is in any
  persona's config or data directory, or in anything a command printed.

## Adding a scenario

```bash
#!/usr/bin/env bash
source "$(dirname "$0")/../qa-env.sh"
scenario 16-my-flow

R="$(bare_remote team)"
new_vault alice team "$R"
put alice Secret v1

step "bob can't read before he is added"
g bob -- clone "$R" --device bob-laptop
g bob -i "$(unlock bob)" -- show Secret
expect_exit 5

finish
```

- To put something on a remote that gage itself would never write, build it
  and push it as a stranger would. `forge_entry` makes an entry as `mallory`
  does: she runs a vault of her own with the team's public keys (from the
  committed `.age-recipients`) as recipients, so her entry decrypts for the
  team but carries a tag under her key. `stranger_push` puts files on, or
  removes them from, the team's remote with plain `git` in a throwaway
  clone. To show a key rotated, don't parse the key file: save an entry's
  `.age` file, change membership, put the saved file back, and see whether
  it is still accepted (`14-entry-auth-membership.sh`).
- Assert the documented behavior and cite the doc in a comment when it is
  non-obvious. When the docs are silent, pin today's behavior and say so.
- Status lines go to stdout. Prompts, warnings and errors go to stderr.
- With piped stdin, prompts take lines in the order the command asks,
  which is not always unlock first. Read the transcript when a line seems
  ignored.
- To get a divergence, take one persona offline (`git set-remote` to a
  missing path) while both write. Every unlock fetches and fast-forwards.

## CI

`.github/workflows/qa.yml` runs `make qa` on Ubuntu and macOS for PRs
whose base is `main`, and for pushes to `main`. A stack's intermediate PRs
into other branches skip it. It is advisory, not a required check, while
its stability on Linux is established. Windows isn't covered yet (#104).

`make qa` sets `QA_REQUIRE_TTY=1`, so a run where `expect` is missing fails
instead of quietly recording the pty steps as SKIP. The job writes
`summary.txt` into the job summary, and on failure uploads the whole `$QA`
directory as the `qa-Linux`/`qa-macOS` artifact. Start with
`summary.txt`, then the failing scenario's `log/transcript.txt`.

## The QA agent

`.claude/agents/gage-qa.md` defines a Claude Code subagent that runs this
catalog and then explores edge cases in the same sandbox, writing
`$QA/report.md` with findings and repro transcripts. Ask Claude Code to
"use the gage-qa agent" (optionally: "on scenarios 04-06", "focus on
sync"). It never edits product code.
