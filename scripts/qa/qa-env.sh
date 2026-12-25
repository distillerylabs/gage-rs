# shellcheck shell=bash
# The QA harness: personas, a gage runner that records what it ran, and
# assertions. Sourced by every scenario under scenarios/, and by hand:
#
#   source scripts/qa/qa-env.sh
#   scenario scratch
#   g alice -i "$(pw alice)"$'\n'"$(pw alice)"$'\n' -- init team --device alice-laptop --no-recovery-key
#   expect_exit 0
#
# A persona is a person on their own machine: its own HOME and XDG roots,
# so its config, identities, trust cache and locks are its own. Personas
# share vaults only through bare git repositories under $QA_S/remotes, by
# local path, or over HTTPS from a loopback host that takes access tokens
# (https_host). Nothing leaves the machine.
#
# Nothing here reads or writes the real ~/.config/gage, ~/.local/share/gage
# or ~/.local/state/gage. Every gage process gets the persona's roots.

QA_REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
QA_DIR="$QA_REPO/scripts/qa"
GAGE="${GAGE:-$QA_REPO/target/debug/gage}"

# The run's root. run-all.sh sets it once for every scenario; a scenario run
# on its own gets a fresh one.
if [[ -z "${QA:-}" ]]; then
    QA="$(mktemp -d "${TMPDIR:-/tmp}/gage-qa.XXXXXX")"
fi
export QA
mkdir -p "$QA"

QA_RESULTS="$QA/results.tsv"
QA_COVERAGE="$QA/coverage.tsv"

# The scenario's state: its root ($QA_S), name, current step, counters.
QA_SCENARIO=""
QA_S=""
QA_STEP=""
QA_STEP_SKIPPED=0
QA_N=0
QA_FAILS=0
QA_PASSES=0

# The certificate personas trust, set by https_host.
QA_CERT=""

# What the last `g`/`as` produced.
OUT=""
ERR=""
CODE=""

if [[ ! -x "$GAGE" ]]; then
    echo "qa: no gage binary at $GAGE (run 'make build', or set GAGE)" >&2
    return 1 2>/dev/null || exit 1
fi

# scenario <name>: start a scenario with its own personas and remotes, so a
# scenario never depends on another having run.
scenario() {
    QA_SCENARIO="$1"
    QA_S="$QA/s/$1"
    rm -rf "$QA_S"
    mkdir -p "$QA_S/remotes" "$QA_S/log" "$QA_S/out"
    QA_N=0 QA_FAILS=0 QA_PASSES=0 QA_STEP=""
    : >"$QA_S/log/transcript.txt"
    echo "== scenario $1 ($QA_S)"
}

# step <description>: name what the next commands and assertions prove.
step() {
    QA_STEP="$*"
    QA_STEP_SKIPPED=0
    printf '\n## %s\n' "$QA_STEP" >>"$QA_S/log/transcript.txt"
}

# pw <persona>: the persona's passphrase. Fixed per persona so a transcript
# can be replayed, and redacted from the logs anyway.
pw() { printf 'pw-%s-correct-horse' "$1"; }

# lines <s>...: each argument followed by a newline, for stdin.
lines() { printf '%s\n' "$@"; }

# persona_home <persona>: the root of that persona's machine.
persona_home() { printf '%s/%s' "$QA_S" "$1"; }

# _persona_env <persona>: the environment of that persona's machine. PATH
# and TMPDIR pass through; nothing else from the caller does, so a real
# EDITOR, GAGE_PASSPHRASE or XDG_* can't leak in.
_persona_env() {
    local h
    h="$(persona_home "$1")"
    mkdir -p "$h/home" "$h/config" "$h/data" "$h/state"
    printf '%s\n' \
        "HOME=$h/home" \
        "XDG_CONFIG_HOME=$h/config" \
        "XDG_DATA_HOME=$h/data" \
        "XDG_STATE_HOME=$h/state" \
        "PATH=$PATH" \
        "TMPDIR=${TMPDIR:-/tmp}" \
        "LANG=C.UTF-8" \
        "TERM=dumb" \
        "EDITOR=$QA_DIR/editor-sed.sh"
    if [[ -n "$QA_CERT" ]]; then printf 'SSL_CERT_FILE=%s\n' "$QA_CERT"; fi
}

# _redact <text>: the text with every persona passphrase masked.
_redact() {
    printf '%s' "$1" | sed -E 's/pw-([A-Za-z0-9]+)-correct-horse/<pw:\1>/g'
}

# _command_name <args...>: which registered command the args name, for the
# coverage table. Two-word groups first, then the bare word.
_command_name() {
    local a b skip=0 words=()
    for a in "$@"; do
        if ((skip)); then skip=0; continue; fi
        case "$a" in
        --script|-u|--use) skip=1; words+=("$a"); continue ;;
        --stdin|--yes) words+=("$a"); continue ;;
        -*) continue ;;
        esac
        words+=("$a")
        ((${#words[@]} >= 3)) && break
    done
    a="${words[0]:-}" b="${words[1]:-}"
    case "$a" in
    --script|--stdin) printf 'session(%s)' "$a"; return ;;
    --yes) _command_name "${@:2}"; return ;;
    vault|identity|recipient|recovery|auth) printf '%s %s' "$a" "$b" ;;
    git) printf 'git %s' "$b" ;;
    help) printf 'help' ;;
    "") printf 'session' ;;
    *) printf '%s' "$a" ;;
    esac
}

# g <persona> [-i STDIN] [-e K=V]... [--] <gage args...>
#
# Runs one gage command as <persona>, with STDIN (default: empty, never the
# caller's terminal) and any extra environment. Sets OUT, ERR and CODE, and
# appends the full exchange to the scenario's transcript.
g() {
    local who="$1" input="" extra=()
    shift
    while (($#)); do
        case "$1" in
        -i) input="$2"; shift 2 ;;
        -e) extra+=("$2"); shift 2 ;;
        --) shift; break ;;
        *) break ;;
        esac
    done
    _run "$who" "$input" "${extra[@]+"${extra[@]}"}" -- "$GAGE" "$@"
    printf '%s\t%s\t%s\n' "$QA_SCENARIO" "$(_command_name "$@")" "$CODE" >>"$QA_COVERAGE"
}

# gtty <persona> <dialogue> [-e K=V]... [--] <gage args...>
#
# Runs one gage command on a real terminal through tty.exp, answering the
# prompts in <dialogue> ("<regex>\t<reply>" per line; see dialogue below).
# For the paths that refuse piped stdin by design. OUT is everything the
# terminal showed (stdout and stderr together). Without expect installed,
# CODE is "skip" and the step's remaining assertions record SKIP, not FAIL.
gtty() {
    local who="$1" dlg="$2" extra=()
    shift 2
    while (($#)); do
        case "$1" in
        -e) extra+=("$2"); shift 2 ;;
        --) shift; break ;;
        *) break ;;
        esac
    done
    if ! command -v expect >/dev/null 2>&1; then
        CODE=skip OUT="" ERR=""
        # The rest of this step builds on what didn't run: skip it too.
        QA_STEP_SKIPPED=1
        printf '\n[skip] %s$ gage %s (no expect)\n' "$who" "$*" >>"$QA_S/log/transcript.txt"
        return 0
    fi
    _run "$who" "" "QA_DIALOGUE=$dlg" "TERM=xterm" "${extra[@]+"${extra[@]}"}" -- expect -f "$QA_DIR/tty.exp" "$GAGE" "$@"
    OUT="$(tr -d '\r' <<<"$OUT")"
    printf '%s\t%s\t%s\n' "$QA_SCENARIO" "$(_command_name "$@")" "$CODE" >>"$QA_COVERAGE"
}

# dialogue <regex> <reply> [<regex> <reply>]...: a gtty dialogue.
dialogue() {
    while (($# >= 2)); do
        printf '%s\t%s\n' "$1" "$2"
        shift 2
    done
}

# PROMPT_PW: the regex every unlock prompt matches.
PROMPT_PW='Enter passphrase[^:]*: '

# as <persona> [-i STDIN] [-e K=V]... [--] <cmd...>: any other program
# (git, ls, expect) on that persona's machine. Sets OUT, ERR and CODE.
as() {
    local who="$1" input="" extra=()
    shift
    while (($#)); do
        case "$1" in
        -i) input="$2"; shift 2 ;;
        -e) extra+=("$2"); shift 2 ;;
        --) shift; break ;;
        *) break ;;
        esac
    done
    _run "$who" "$input" "${extra[@]+"${extra[@]}"}" -- "$@"
}

_run() {
    local who="$1" input="$2" env=() e
    shift 2
    while [[ "$1" != "--" ]]; do env+=("$1"); shift; done
    shift
    local base=()
    while IFS= read -r e; do base+=("$e"); done < <(_persona_env "$who")
    QA_N=$((QA_N + 1))
    local o="$QA_S/out/$QA_N.out" r="$QA_S/out/$QA_N.err"
    (cd "$(persona_home "$who")/home" &&
        printf '%s' "$input" | env -i "${base[@]}" "${env[@]+"${env[@]}"}" "$@" >"$o" 2>"$r")
    CODE=$?
    OUT="$(cat "$o")"
    ERR="$(cat "$r")"
    {
        local shown=("$@")
        [[ "${shown[0]}" == "$GAGE" ]] && shown[0]=gage
        printf '\n[%d] %s$ %s\n' "$QA_N" "$who" "$(_redact "${shown[*]}")"
        ((${#env[@]})) && printf '    env: %s\n' "$(_redact "${env[*]}")"
        [[ -n "$input" ]] && printf '    stdin: %q\n' "$(_redact "$input")"
        printf '    exit: %s\n' "$CODE"
        [[ -n "$OUT" ]] && printf '%s\n' "$(_redact "$OUT")" | sed 's/^/    out| /'
        [[ -n "$ERR" ]] && printf '%s\n' "$(_redact "$ERR")" | sed 's/^/    err| /'
    } >>"$QA_S/log/transcript.txt"
    return 0
}

# _record <ok:0|1> <assertion> [detail]
_record() {
    local status=PASS
    if [[ "$CODE" == skip || "$QA_STEP_SKIPPED" == 1 ]]; then
        status=SKIP
    elif (($1)); then
        status=FAIL
        QA_FAILS=$((QA_FAILS + 1))
        printf '  FAIL [%s] %s\n' "$QA_STEP" "$2" >&2
        [[ -n "${3:-}" ]] && printf '%s\n' "$3" | sed 's/^/       /' >&2
    elif [[ "$status" == PASS ]]; then
        QA_PASSES=$((QA_PASSES + 1))
    fi
    printf '%s\t%s\t%s\t%s\t%s\n' "$QA_SCENARIO" "$QA_STEP" "$2" "$status" "[$QA_N]" >>"$QA_RESULTS"
    printf '    %s: %s\n' "$status" "$2" >>"$QA_S/log/transcript.txt"
}

_last() {
    printf 'exit %s\nstdout: %s\nstderr: %s' "$CODE" "$(_redact "$OUT" | head -c 600)" "$(_redact "$ERR" | head -c 600)"
}

# expect_exit <code>: the last command exited <code>.
expect_exit() {
    [[ "$CODE" == "$1" ]]
    _record $? "exit $1 (got $CODE)" "$(_last)"
}

# expect_out / expect_err <ERE>: stdout / stderr matches.
expect_out() {
    grep -Eq -- "$1" <<<"$OUT"
    _record $? "stdout ~ /$1/" "$(_last)"
}
expect_err() {
    grep -Eq -- "$1" <<<"$ERR"
    _record $? "stderr ~ /$1/" "$(_last)"
}

# expect_no_out / expect_no_err <ERE>: stdout / stderr does not match.
expect_no_out() {
    ! grep -Eq -- "$1" <<<"$OUT"
    _record $? "stdout !~ /$1/" "$(_last)"
}
expect_no_err() {
    ! grep -Eq -- "$1" <<<"$ERR"
    _record $? "stderr !~ /$1/" "$(_last)"
}

# expect_true <description> <cmd...>: an arbitrary check, for files and
# repositories rather than gage's output.
expect_true() {
    local d="$1"
    shift
    "$@" >/dev/null 2>&1
    _record $? "$d"
}

# file_mode <path>: the octal permission bits, e.g. 600. GNU stat first:
# GNU's `stat -f` means filesystem status and succeeds with other output.
file_mode() { stat -c %a "$1" 2>/dev/null || stat -f %Lp "$1"; }

# bare_remote <name>: an empty bare repo on branch main, echoing its path.
bare_remote() {
    local r="$QA_S/remotes/$1.git"
    git init -q --bare -b main "$r"
    printf '%s' "$r"
}

# https_host: start this scenario's HTTPS git host (https-git-server.py). It
# serves the bare repos under $QA_S/remotes to tokens given a grant, and
# every persona trusts its throwaway certificate from here on, through
# SSL_CERT_FILE. Sets HTTPS_URL, and HTTPS_LOCALHOST_URL for the same server
# under another host name. Not for a subshell: it stops when the scenario
# exits. A host that can't start ends the scenario as a failure.
https_host() {
    local d="$QA_S/https" i
    mkdir -p "$d"
    : >"$d/grants.tsv"
    : >"$d/requests.log"
    # A config file rather than -addext, which older LibreSSL lacks.
    printf '%s\n' '[req]' 'distinguished_name = dn' 'x509_extensions = ext' 'prompt = no' \
        '[dn]' 'CN = gage QA' '[ext]' 'subjectAltName = IP:127.0.0.1, DNS:localhost' \
        'basicConstraints = critical, CA:TRUE' >"$d/cert.cnf"
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -config "$d/cert.cnf" \
        -keyout "$d/key.pem" -out "$d/cert.pem" 2>"$d/openssl.log" ||
        _https_failed "making a certificate failed (is openssl installed?)" "$d/openssl.log"
    python3 "$QA_DIR/https-git-server.py" "$QA_S/remotes" "$d" "$d/cert.pem" "$d/key.pem" \
        >"$d/server.log" 2>&1 </dev/null &
    QA_HTTPS_PID=$!
    trap 'kill "$QA_HTTPS_PID" 2>/dev/null' EXIT
    for ((i = 0; i < 300; i++)); do
        [[ -s "$d/port" ]] && break
        kill -0 "$QA_HTTPS_PID" 2>/dev/null || break
        sleep 0.1
    done
    if [[ ! -s "$d/port" ]]; then
        kill -0 "$QA_HTTPS_PID" 2>/dev/null &&
            _https_failed "the HTTPS git host was not listening after 30s" "$d/server.log"
        _https_failed "the HTTPS git host exited (is python3 installed?)" "$d/server.log"
    fi
    QA_CERT="$d/cert.pem"
    HTTPS_URL="https://127.0.0.1:$(cat "$d/port")"
    HTTPS_LOCALHOST_URL="https://localhost:$(cat "$d/port")"
    requests_mark
}

_https_failed() {
    _record 1 "$1" "$(cat "$2")"
    finish
    exit 1
}

# https_remote <name>: an empty bare repo on the HTTPS host, echoing its URL.
# Its path is still $QA_S/remotes/<name>.git.
https_remote() {
    bare_remote "$1" >/dev/null
    printf '%s/%s.git' "$HTTPS_URL" "$1"
}

# grant <label> <token> <repo|*> <rw|ro>: let a token at a repository. The
# label is what the request log calls it.
grant() { printf '%s\t%s\t%s\t%s\n' "$@" >>"$QA_S/https/grants.tsv"; }

# revoke <label>: the host refuses that token from now on.
revoke() {
    local f="$QA_S/https/grants.tsv"
    awk -F'\t' -v OFS='\t' -v l="$1" '$1 == l { $4 = "revoked" } 1' "$f" >"$f.new" && mv "$f.new" "$f"
}

# requests_mark: expect_request and expect_no_request look only at requests
# made after this.
requests_mark() { QA_REQUESTS_FROM=$(($(wc -l <"$QA_S/https/requests.log") + 1)); }

_requests() { tail -n "+$QA_REQUESTS_FROM" "$QA_S/https/requests.log"; }

# expect_request / expect_no_request <ERE>: a request since the mark matches,
# as "<label> <method> <repo> <service> <status>".
expect_request() {
    grep -Eq -- "$1" <<<"$(_requests)"
    _record $? "a request ~ /$1/" "$(_requests)"
}
expect_no_request() {
    ! grep -Eq -- "$1" <<<"$(_requests)"
    _record $? "no request ~ /$1/" "$(_requests)"
}

# expect_nowhere <token>...: no token is in any persona's config or data
# (vaults and their history included), or in anything a command printed.
# Run it last: it looks at the whole scenario.
expect_nowhere() {
    local t d dirs=("$QA_S/out")
    for d in "$QA_S"/*/config "$QA_S"/*/data; do [[ -d "$d" ]] && dirs+=("$d"); done
    for t in "$@"; do
        ! grep -rqF -- "$t" "${dirs[@]}"
        _record $? "token ...${t: -6} is in no config, data or output" "$(grep -rlF -- "$t" "${dirs[@]}")"
    done
}

# vault_dir <persona> <vault>: where gage put that persona's clone.
vault_dir() { printf '%s/data/gage/vaults/%s' "$(persona_home "$1")" "$2"; }

# entry_id <title>: the id of the entry titled <title> in the last `ls`.
entry_id() {
    awk -v t="$1" '$0 ~ t { for (i = 1; i <= NF; i++) if ($i ~ /^[0-9a-f]{8}(-|$)/) { print $i; exit } }' <<<"$OUT"
}

# new_vault <persona> <vault> <remote-or-""> [extra init args...]: init a
# vault as that persona, with its fixed passphrase and no recovery key
# unless the extra args ask for one. Asserts it worked.
new_vault() {
    local who="$1" v="$2" remote="$3" args=()
    shift 3
    [[ -n "$remote" ]] && args+=(--remote "$remote")
    local rk=(--no-recovery-key)
    local a
    for a in "$@"; do [[ "$a" == --recovery-key-out ]] && rk=(); done
    g "$who" -i "$(lines "$(pw "$who")" "$(pw "$who")")" -- \
        init "$v" --device "$who-laptop" "${args[@]+"${args[@]}"}" "${rk[@]+"${rk[@]}"}" "$@"
    expect_exit 0
}

# put <persona> <title> <value> [-u vault]: insert an entry, asserting it.
put() {
    local who="$1" t="$2" v="$3"
    shift 3
    g "$who" -i "$(pw "$who")"$'\n'"$v" -- insert "$t" --value-stdin "$@"
    expect_exit 0
}

# unlock <persona> [more lines...]: stdin that answers one unlock prompt,
# then whatever else the command will ask.
unlock() {
    local who="$1"
    shift
    lines "$(pw "$who")" "$@"
}

# entry_file <persona> <vault> <id>: that entry's file in the persona's clone.
entry_file() { printf '%s/entries/%s.age' "$(vault_dir "$1" "$2")" "$3"; }

# full_id <persona> <vault> <title>: the entry's whole UUID, found by running
# `ls` as that persona and matching the short id against its entries/ files.
full_id() {
    local short f
    g "$1" -i "$(unlock "$1")" -- ls -u "$2"
    short="$(entry_id "$3")"
    for f in "$(vault_dir "$1" "$2")"/entries/"$short"*.age; do
        basename "$f" .age
    done
}

# head_of <persona> <vault>: the vault clone's HEAD commit.
head_of() { git -C "$(vault_dir "$1" "$2")" rev-parse HEAD; }

# forge_entry <remote> <title> <value>: build an entry as a stranger would.
# mallory runs a vault of her own, adds the team's public keys (from the
# committed .age-recipients) as recipients, and writes one entry. The file is
# well-formed and decrypts for the team, but its tag is under her key, not
# the team's. Sets FORGED_ID, FORGED_FILE and FORGED_KEY (her vault-key.age, sealed to the
# team's public keys, which proves nothing about who wrote it); nothing reaches the remote
# until stranger_push.
FORGE_N=0
forge_entry() {
    local remote="$1" title="$2" value="$3" v key i=0
    FORGE_N=$((FORGE_N + 1))
    v="forge$FORGE_N"
    new_vault mallory "$v" ""
    while read -r key; do
        [[ -z "$key" ]] && continue
        i=$((i + 1))
        g mallory -i "$(unlock mallory)" -- recipient add "$key" --device "victim-$i" -u "$v"
        expect_exit 0
    done < <(git -C "$remote" show main:.age-recipients)
    put mallory "$title" "$value" -u "$v"
    FORGED_FILE="$(ls "$(vault_dir mallory "$v")"/entries/*.age | head -1)"
    FORGED_ID="$(basename "$FORGED_FILE" .age)"
    FORGED_KEY="$(vault_dir mallory "$v")/.gage/vault-key.age"
}

# stranger_push <remote> <message> <op>...: someone with push access and no
# vault key changes the remote with plain git, in a throwaway clone. Each op
# is "put:<src>:<dst>" (copy a local file to a path in the repo) or
# "rm:<dst>". Paths in the repo are relative to its root.
stranger_push() {
    local remote="$1" msg="$2" w="$QA_S/stranger-work" op
    shift 2
    rm -rf "$w"
    as mallory -- git clone -q "$remote" "$w"
    for op in "$@"; do
        case "$op" in
        put:*)
            local rest="${op#put:}"
            mkdir -p "$w/$(dirname "${rest#*:}")"
            cp "${rest%%:*}" "$w/${rest#*:}"
            as mallory -- git -C "$w" add -A
            ;;
        rm:*) as mallory -- git -C "$w" rm -q "${op#rm:}" ;;
        esac
    done
    as mallory -- git -C "$w" -c user.name=mallory -c user.email=mallory@example.invalid commit -q -m "$msg"
    as mallory -- git -C "$w" push -q origin HEAD:main
}

# join_by_key <who> <remote> <admin> [admin-args...]: <who> clones the
# (JOINED_KEY is the key they registered)
# remote under their own name, registers a key, and <admin> adds it as a
# recipient. The vault is named after the remote. Asserts each step, and
# leaves the admin's HEAD at the add commit.
join_by_key() {
    local who="$1" remote="$2" admin="$3" v key
    shift 3
    v="$(basename "$remote" .git)"
    g "$who" -- clone "$remote" --device "$who-laptop"
    expect_exit 0
    g "$who" -i "$(lines "$(pw "$who")" "$(pw "$who")")" -- identity add --device "$who-laptop" -u "$v"
    expect_exit 0
    key="$(grep -oE 'age1[0-9a-z]{58,}' <<<"$OUT$ERR" | head -1)"
    JOINED_KEY="$key"
    g "$admin" -i "$(unlock "$admin")" -- recipient add "$key" --device "$who-laptop" -u "$v" "$@"
    expect_exit 0
    g "$who" -- pull -u "$v"
    expect_exit 0
}

# finish: summarise and exit non-zero if anything failed.
finish() {
    printf '   %d passed, %d failed  (transcript: %s)\n' "$QA_PASSES" "$QA_FAILS" "$QA_S/log/transcript.txt"
    ((QA_FAILS == 0))
}
