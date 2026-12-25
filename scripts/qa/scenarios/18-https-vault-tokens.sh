#!/usr/bin/env bash
# A token for one vault (ADR-0088, doc/cli/git-and-auth.md, "A token for one
# vault"), over real HTTPS to the harness's loopback host. Each token is
# limited to one repository, as a fine-grained one is. The host's request log
# says which token each request carried: above all, that the host's token is
# never sent in place of a vault's own.
source "$(dirname "$0")/../qa-env.sh"
scenario 18-https-vault-tokens
https_host

WORK_TOKEN="ghp_qaVaultWork0123456789abcdefghijklmno"
HOME_TOKEN="ghp_qaVaultHome0123456789abcdefghijklmno"
HOST_TOKEN="ghp_qaWholeHost0123456789abcdefghijklmno"
BOB_TOKEN="ghp_qaVaultBob0123456789abcdefghijklmnop"
WRONG_TOKEN="ghp_qaVaultWrong0123456789abcdefghijklmn"
grant work-token "$WORK_TOKEN" work rw
grant home-token "$HOME_TOKEN" home rw
grant host-token "$HOST_TOKEN" '*' rw
grant bob-token "$BOB_TOKEN" work ro

WORK="$(https_remote work)"
HOME_R="$(https_remote home)"
SHARED="$(https_remote shared)"
HOST=127.0.0.1

vault_id() { sed -n 's/^id = "\(.*\)"$/\1/p' "$(vault_dir "$1" "$2")/.gage/config.toml"; }
vault_tok() { printf '%s/state/gage/vault-tokens/%s/%s' "$(persona_home "$1")" "$(vault_id "$1" "$2")" "$HOST"; }
host_tok() { printf '%s/state/gage/tokens/%s' "$(persona_home "$1")" "$HOST"; }

# init_with_token <vault> <url> <token>
init_with_token() {
    g alice -i "$(lines "$(pw alice)" "$(pw alice)" "$3")" -- \
        init "$1" --device alice-laptop --no-recovery-key --remote "$2" --vault-token
    expect_exit 0
    expect_out "published \"$1\""
}

step "two vaults on one host, each with its own token"
init_with_token work "$WORK" "$WORK_TOKEN"
init_with_token home "$HOME_R" "$HOME_TOKEN"
expect_true "work's token file is mode 0600" test "$(file_mode "$(vault_tok alice work)")" = 600
expect_true "home's token file is mode 0600" test "$(file_mode "$(vault_tok alice home)")" = 600
expect_true "no host token was stored" test ! -e "$(host_tok alice)"

step "each syncs, and each repository sees only its own token"
put alice Work w1 -u work
put alice Home h1 -u home
for v in work home; do
    g alice -- pull -u "$v"
    expect_exit 0
    expect_true "$v is published" test "$(git -C "$QA_S/remotes/$v.git" rev-parse main)" = "$(head_of alice "$v")"
    expect_request "^$v-token POST $v git-receive-pack 200\$"
done
expect_no_request '^(work-token [A-Z]+ home|home-token [A-Z]+ work|unknown) '

step "a vault with no token of its own uses the host's"
g alice -i "$(lines "$HOST_TOKEN")" -- auth login --host "$HOST"
expect_exit 0
requests_mark
new_vault alice shared "$SHARED"
expect_request '^host-token POST shared git-receive-pack 200$'
expect_no_request '^(work|home)-token '

step "a vault still sends its own token when the host has one"
requests_mark
g alice -- pull -u work
expect_exit 0
expect_request '^work-token GET work git-upload-pack 200$'
expect_no_request '^host-token '

step "login refuses a token for another repository, and keeps the vault's"
requests_mark
g alice -i "$(lines "$HOME_TOKEN")" -- auth login --vault work
expect_exit 5
expect_err 'not stored'
expect_request '^home-token GET work git-upload-pack 404$'
expect_true "work's token is unchanged" test "$(cat "$(vault_tok alice work)")" = "$WORK_TOKEN"

step "a clone with a token of its own"
requests_mark
g bob -i "$(lines "$BOB_TOKEN")" -- clone "$WORK" --device bob-laptop --vault-token
expect_exit 0
expect_true "bob's token is stored for the vault" test "$(cat "$(vault_tok bob work)")" = "$BOB_TOKEN"
expect_true "and not for the host" test ! -e "$(host_tok bob)"
expect_request '^bob-token POST work git-upload-pack 200$'
g bob -- pull -u work
expect_exit 0

step "a clone with a refused token leaves nothing"
g carol -i "$(lines "$WRONG_TOKEN")" -- clone "$WORK" --device carol-laptop --vault-token
expect_exit 5
expect_true "no clone left behind" test ! -e "$(vault_dir carol work)"
expect_true "no token left behind" bash -c "! find '$(persona_home carol)/state' -type f | xargs grep -lF '$WRONG_TOKEN' | grep -q ."
g carol -- vault list
expect_no_out 'work'

step "a vault's token stays with its host"
requests_mark
g alice -- git set-remote work "$HTTPS_LOCALHOST_URL/work.git"
expect_exit 0
g alice -- pull -u work
expect_exit 5
expect_request '^anonymous GET work git-upload-pack 401$'
expect_no_request '^[a-z]+-token '
g alice -- git set-remote work "$WORK"
expect_exit 0

step "a revoked vault token is an error: the host's is never sent instead"
revoke work-token
requests_mark
g alice -- pull -u work
expect_exit 5
expect_err 'gage auth login --vault work'
g alice -i "$(unlock alice)"$'\nw2' -- insert HeldBack --value-stdin -u work
expect_exit 0
expect_err 'committed locally but not pushed'
g alice -- push -u work
expect_exit 5
expect_err 'gage auth login --vault work'
expect_request '^work-token GET work git-upload-pack 401$'
expect_no_request '^host-token '
g alice -- pull -u home
expect_exit 0

step "auth logout --vault goes back to the host's token"
g alice -- auth logout --vault work
expect_exit 0
requests_mark
g alice -- push -u work
expect_exit 0
expect_request '^host-token POST work git-receive-pack 200$'
expect_no_request '^work-token '

step "auth login --vault gives it one again"
g alice -i "$(lines "$HOME_TOKEN")" -- auth login --vault home
expect_exit 0
expect_out 'can read and push'
requests_mark
g alice -- pull -u home
expect_exit 0
expect_request '^home-token GET home git-upload-pack 200$'
expect_no_request '^host-token '

step "no token leaks"
expect_nowhere "$WORK_TOKEN" "$HOME_TOKEN" "$HOST_TOKEN" "$BOB_TOKEN" "$WRONG_TOKEN"

finish
