#!/usr/bin/env bash
# Backup and restore: alice backs a vault up to a passphrase-encrypted file
# and carries it to another machine, where it fills a new vault. Both
# commands ask for the file's passphrase and so run on a real terminal;
# everything they refuse before asking is checked with piped stdin.
source "$(dirname "$0")/../qa-env.sh"
scenario 19-backup-restore

BK="$QA_S/alice.backup.age"
BKPW="pw-backup-correct-horse"

new_vault alice team ""
put alice Secret s1
g alice -i "$(pw alice)"$'\n'$'line one\nline two' -- insert Notes -m --description "two lines"
expect_exit 0
g alice -i "$(pw alice)"$'\n'x -- insert Api --value-stdin --field token=t0k3n
expect_exit 0

step "without a terminal, both commands are usage errors and ask nothing"
g alice -i "$(unlock alice)" -- vault backup --out "$BK"
expect_exit 2
expect_err 'needs a terminal'
expect_no_err 'Enter passphrase'
expect_true "no file was written" test ! -e "$BK"
g alice -- vault restore --in "$BK"
expect_exit 2
expect_err 'needs a terminal'

step "backup asks for the vault's passphrase, then the file's twice"
gtty alice "$(dialogue 'Enter passphrase[^:]*: ' "$(pw alice)" \
    'Value for "backup passphrase": ' "$BKPW" 'Value for "backup passphrase again": ' "$BKPW")" \
    -- vault backup --out "$BK"
expect_exit 0
expect_out 'backed up 3 entries of team'
expect_out 'only as strong as'
expect_no_out "$BKPW|t0k3n|line two"

if [[ "$CODE" == skip ]]; then
    finish
    exit
fi
expect_true "the file is readable by its owner only" test "$(file_mode "$BK")" = 600
expect_true "the file is an age file" grep -q '^age-encryption.org/v1' "$BK"

step "an existing file, or a path inside a vault, is refused before any prompt"
gtty alice "" -- vault backup --out "$BK"
expect_exit 2
expect_out 'already exists'
expect_no_out 'passphrase'
gtty alice "" -- vault backup --out "$(vault_dir alice team)/b.age"
expect_exit 2
expect_out 'inside the vault'
expect_no_out 'passphrase'

step "a new machine restores it into a new vault"
new_vault alice2 copy ""
gtty alice2 "$(dialogue 'Value for "backup passphrase": ' wrong \
    'Value for "backup passphrase": ' "$BKPW" 'Enter passphrase[^:]*: ' "$(pw alice2)")" \
    -- vault restore --in "$BK"
expect_exit 0
expect_out 'try again'
expect_out 'restored 3 entries into copy'

step "what ls and show print is the same, apart from ids"
# Title, dates and last writer: everything in a row but the id.
rows() { awk '{ $2 = ""; print }' <<<"$OUT" | sort; }
g alice -i "$(unlock alice)" -- ls
BEFORE="$(rows)"
g alice2 -i "$(unlock alice2)" -- ls
expect_true "ls matches" test "$(rows)" = "$BEFORE"
for t in Secret Notes Api; do
    g alice -i "$(unlock alice)" -- cat "$t"
    WANT="$(grep -v '^id ' <<<"$OUT")"
    g alice2 -i "$(unlock alice2)" -- cat "$t"
    expect_exit 0
    expect_true "cat $t matches" test "$(grep -v '^id ' <<<"$OUT")" = "$WANT"
done

step "a second restore, three wrong passphrases and a bad file are refused"
gtty alice2 "" -- vault restore --in "$BK"
expect_exit 1
expect_out 'already holds 3 entries'
expect_no_out 'passphrase'
new_vault alice3 other ""
gtty alice3 "$(dialogue 'Value for "backup passphrase": ' a \
    'Value for "backup passphrase": ' b 'Value for "backup passphrase": ' c)" \
    -- vault restore --in "$BK"
expect_exit 5
printf 'not a backup\n' >"$QA_S/notes.txt"
gtty alice3 "$(dialogue 'Value for "backup passphrase": ' "$BKPW")" \
    -- vault restore --in "$QA_S/notes.txt"
expect_exit 2
expect_out 'not a vault backup'
gtty alice3 "" -- vault restore --in "$QA_S/no-such.age"
expect_exit 3

step "stock age opens the file, when it is installed"
if command -v age >/dev/null 2>&1 && command -v expect >/dev/null 2>&1; then
    expect_true "age -d prints the entries" env BKPW="$BKPW" BK="$BK" expect -c '
        spawn -noecho age -d -o $env(BK).yaml $env(BK)
        expect -re {passphrase}
        send -- "$env(BKPW)\r"
        expect eof
        exit [lindex [wait] 3]
    '
    expect_true "the plaintext holds a value" grep -q s1 "$BK.yaml"
fi

finish
