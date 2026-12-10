#!/usr/bin/env bash
# Moving a vault to post-quantum keys, as doc/cli/vaults.md ("Moving a vault
# to post-quantum keys") describes it. alice runs a classic (format 3) vault,
# the golden fixture's. She inits a post-quantum (format 4) vault, imports
# into it, bob enrolls in the new vault and reads an imported entry, and
# alice forgets the old vault. Then a classic key is refused by the new one.
source "$(dirname "$0")/../qa-env.sh"
scenario 16-pq-migration

FIXTURE="$QA_REPO/tests/fixtures/format-v3"
# The fixture's public passphrase and its device's identity file: see
# tests/fixtures/format-v3/README.md.
V3_PW="format-v3 fixture passphrase"
V3_ID="9acc298b-a964-494d-94ed-9a84413baada"
# A classic key: the fixture's own device key.
CLASSIC_KEY="$(git -C "$FIXTURE/vault.git" show main:.age-recipients | head -1)"

OLD_R="$QA_S/remotes/personal.git"
cp -R "$FIXTURE/vault.git" "$OLD_R"
NEW_R="$(bare_remote personal-pq)"

step "alice has a classic (format 3) vault, from the fixture"
g alice -- clone "$OLD_R" --name personal --device laptop-1
expect_exit 0
# Her identity file for it, put in place as a restored backup would be.
IDS="$(persona_home alice)/data/gage/identities/$V3_ID"
mkdir -p "$IDS"
cp "$FIXTURE/data/identities/$V3_ID/laptop-1.age" "$IDS/laptop-1.age"
chmod 700 "$IDS" && chmod 600 "$IDS/laptop-1.age"
g alice -- vault info personal
expect_exit 0
expect_out '^format: 3 \(classic keys'
g alice -i "$(lines "$V3_PW")" -- show github -u personal
expect_exit 0
expect_out '^fixture-not-a-secret$'
OLD_V="$(vault_dir alice personal)"
OLD_HEAD="$(head_of alice personal)"

step "alice inits a post-quantum (format 4) vault"
new_vault alice personal-pq "$NEW_R" --recovery-key-out "$QA_S/alice-pq.rk"
expect_out 'public key age1pq1'
expect_true "the recovery key is post-quantum" grep -q '^AGE-SECRET-KEY-PQ-1' "$QA_S/alice-pq.rk"
g alice -- vault info personal-pq
expect_out '^format: 4 \(post-quantum keys\)'

step "import refuses a wrong pair before asking for any passphrase"
g alice -- vault import --from personal-pq --to personal
expect_exit 2
expect_err 'format 3'
expect_no_err 'passphrase'
g alice -- vault import --from personal --to personal
expect_exit 2
expect_err 'same vault'

step "alice imports every entry in one commit; the old vault is unchanged"
g alice -i "$(lines "$V3_PW" "$(pw alice)")" -- vault import --from personal --to personal-pq
expect_exit 0
expect_out 'imported 3 entries from personal into personal-pq'
expect_err 'vault remove personal'
expect_err 'rotate the secrets'
expect_true "the old vault's HEAD didn't move" test "$(head_of alice personal)" = "$OLD_HEAD"
expect_true "the old vault's tree is clean" test -z "$(git -C "$OLD_V" status --porcelain)"
expect_true "the import is one commit on the new remote" \
    test "$(git -C "$NEW_R" log -1 --format=%s main)" = "gage: vault import"
g alice -i "$(unlock alice)" -- show github -u personal-pq
expect_exit 0
expect_out '^fixture-not-a-secret$'

step "a second import into the now non-empty vault is refused"
g alice -i "$(lines "$V3_PW" "$(pw alice)")" -- vault import --from personal --to personal-pq
expect_exit 1
expect_err 'already holds 3 entries'

step "bob enrolls in the new vault with a post-quantum key and reads an entry"
g bob -- clone "$NEW_R" --device bob-laptop
expect_exit 0
g bob -i "$(lines "$(pw bob)" "$(pw bob)")" -- identity enroll --device bob-laptop
expect_exit 0
BOB_CODE="$(grep -oE 'GAGE(-[A-Z0-9]{4}){4}' <<<"$OUT$ERR" | head -1)"
expect_true "bob's key is post-quantum" grep -q 'public key age1pq1' <<<"$OUT$ERR"
g alice -- pull -u personal-pq
expect_exit 0
g alice -i "$(lines y "$(pw alice)")" -- recipient approve --code "$BOB_CODE" -u personal-pq
expect_exit 0
expect_out 'approved "bob-laptop"'
g bob -- sync
expect_exit 0
g bob -i "$(unlock bob)" -- show github
expect_exit 0
expect_out '^fixture-not-a-secret$'

step "alice forgets the old vault and makes the new one her default"
g alice -- vault remove personal
expect_exit 0
g alice -- vault list
expect_no_out '^\*? *personal$'
expect_out 'personal-pq'
g alice -- vault set-default personal-pq
expect_exit 0
g alice -i "$(unlock alice)" -- show wifi
expect_exit 0
expect_out '^fixture-psk$'

step "a classic key is refused by the post-quantum vault"
g alice -i "$(unlock alice)" -- recipient add "$CLASSIC_KEY" --device old-laptop
expect_exit 2
expect_err 'post-quantum'
g alice -- recipient list
expect_no_out 'old-laptop'

finish
