#!/usr/bin/env bash
# One access token for a git host, over real HTTPS to the harness's loopback
# host (doc/cli/git-and-auth.md, "HTTPS with a token"): init, clone and
# two-way sync, then a refused, a read-only and a revoked token, and a host
# whose certificate isn't trusted. The host's request log says which token
# each request carried.
source "$(dirname "$0")/../qa-env.sh"
scenario 17-https-host-token
https_host

ALICE_TOKEN="ghp_qaHostAlice0123456789abcdefghijklmno"
BOB_TOKEN="ghp_qaHostBob0123456789abcdefghijklmnopq"
READ_TOKEN="ghp_qaHostReadOnly0123456789abcdefghijkl"
WRONG_TOKEN="ghp_qaHostWrong0123456789abcdefghijklmno"
grant alice-token "$ALICE_TOKEN" '*' rw
grant bob-token "$BOB_TOKEN" '*' rw
grant read-token "$READ_TOKEN" '*' ro

R="$(https_remote team)"
R2="$(https_remote second)"
HOST=127.0.0.1
ALICE_TOK="$(persona_home alice)/state/gage/tokens/$HOST"
BOB_TOK="$(persona_home bob)/state/gage/tokens/$HOST"

step "init asks for the host's token, stores it and publishes"
g alice -i "$(lines "$(pw alice)" "$(pw alice)" "$ALICE_TOKEN")" -- \
    init team --device alice-laptop --no-recovery-key --remote "$R"
expect_exit 0
expect_err "token for $HOST"
expect_out 'published "team"'
expect_true "token file is mode 0600" test "$(file_mode "$ALICE_TOK")" = 600
expect_true "the remote has alice's commit" test "$(git -C "$QA_S/remotes/team.git" rev-parse main)" = "$(head_of alice team)"
expect_request '^alice-token POST team git-receive-pack 200$'

step "a second vault on the host uses the same token without asking"
requests_mark
new_vault alice second "$R2"
expect_no_err "token for $HOST"
expect_out 'published "second"'
expect_request '^alice-token POST second git-receive-pack 200$'

step "a clone with no token is refused, and leaves nothing"
requests_mark
g bob -- clone "$R" --device bob-laptop
expect_exit 5
expect_err "gage auth login --host $HOST"
expect_no_request '^[^a]'
expect_true "no clone left behind" test ! -e "$(vault_dir bob team)"
g bob -- vault list
expect_no_out 'team'

step "auth login --host, and the clone works"
g bob -i "$(lines "$BOB_TOKEN")" -- auth login --host "$HOST"
expect_exit 0
join_by_key bob "$R" alice

step "writes go both ways"
put alice FromAlice a1 -u team
g bob -i "$(unlock bob)" -- show FromAlice
expect_exit 0
expect_out '^a1$'
requests_mark
g bob -i "$(unlock bob)"$'\nb1' -- --yes insert FromBob --value-stdin
expect_exit 0
expect_request '^bob-token POST team git-receive-pack 200$'
g alice -i "$(unlock alice)" -- show FromBob -u team
expect_exit 0
expect_out '^b1$'

step "login refuses a token the host refuses, and keeps the working one"
g bob -i "$(lines "$WRONG_TOKEN")" -- auth login
expect_exit 5
expect_err 'not stored'
expect_true "the working token is still stored" test "$(cat "$BOB_TOK")" = "$BOB_TOKEN"
g bob -- pull
expect_exit 0

step "a token that can read but not push is stored with a warning"
g bob -i "$(lines "$READ_TOKEN")" -- auth login
expect_exit 0
expect_err 'not push'
expect_true "it is stored" test "$(cat "$BOB_TOK")" = "$READ_TOKEN"
g bob -- pull
expect_exit 0
g bob -i "$(unlock bob)"$'\nb2' -- insert Unpushed --value-stdin
expect_exit 0
expect_err 'committed locally but not pushed'
requests_mark
g bob -- push
expect_exit 5
expect_err "gage auth login --host $HOST"
expect_request '^read-token GET team git-receive-pack 403$'

step "logging in with write access publishes what was held back"
g bob -i "$(lines "$BOB_TOKEN")" -- auth login
expect_exit 0
expect_out 'can read and push'
g bob -- push
expect_exit 0
g alice -i "$(unlock alice)" -- show Unpushed -u team
expect_out '^b2$'

step "a host whose certificate isn't trusted never sees a request"
requests_mark
g bob -e SSL_CERT_FILE=/dev/null -- pull
expect_exit 7
expect_err 'certificate'
expect_no_request '.'

step "a revoked token fails legibly, on every vault of the host"
revoke alice-token
for v in team second; do
    g alice -- pull -u "$v"
    expect_exit 5
    expect_err "gage auth login --host $HOST"
done

step "no token leaks"
expect_nowhere "$ALICE_TOKEN" "$BOB_TOKEN" "$READ_TOKEN" "$WRONG_TOKEN"

finish
