#!/usr/bin/env bash
# Replaces the contract's settle authority (the game server's key) on devnet,
# or in a local rehearsal (story 3.22: the key moved to AWS KMS).
#
#   deploy/set-settle-authority.sh <devnet|rehearsal> <new address> [rpc url]
#
# The admin key (~/.config/flickball/devnet/deployer.json, never in a repo)
# signs set_settle_authority; the old key stops working at once. The script
# then reads Config back, checks every setting with the new settle authority,
# and updates the deployment record. Mainnet goes through the multisig.
set -euo pipefail

CLUSTER="${1:?usage: deploy/set-settle-authority.sh <devnet|rehearsal> <new address> [rpc url]}"
NEW="${2:?usage: deploy/set-settle-authority.sh <devnet|rehearsal> <new address> [rpc url]}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
case "$CLUSTER" in
  devnet) URL="${3:-https://api.devnet.solana.com}"; RECORD="deployments/devnet.json" ;;
  rehearsal) URL="${3:-http://127.0.0.1:8899}"; RECORD="target/deploy/rehearsal.json" ;;
  *) echo "Only devnet (and a local rehearsal); mainnet goes through the multisig (Phase 4)." >&2; exit 1 ;;
esac
SETTINGS="deployments/devnet.settings.json"
KEYS="${FLICKBALL_KEYS:-$HOME/.config/flickball/devnet}"
[ -f "$RECORD" ] || { echo "No deployment record $RECORD: deploy first." >&2; exit 1; }
ADMIN="$(solana-keygen pubkey "$KEYS/deployer.json")"
TREASURY="$(jq -r .roles.treasury "$RECORD")"
OLD="$(jq -r .roles.settle_authority "$RECORD")"
[ "$NEW" != "$OLD" ] || { echo "$NEW is already the settle authority." >&2; exit 1; }

helper() { cargo run --quiet --release -p flickball-deploy -- "$@"; }
rpc() {
  local body
  body="$(curl -sS --fail -H 'Content-Type: application/json' -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" "$URL")"
  if [ "$(echo "$body" | jq 'has("error")')" = "true" ]; then
    echo "RPC $1 failed: $(echo "$body" | jq -c .error)" >&2
    return 1
  fi
  echo "$body" | jq -c .result
}
CONFIG="$(helper addresses | sed -n 's/^config=//p')"
config_data() { rpc getAccountInfo "[\"$CONFIG\",{\"encoding\":\"base64\",\"commitment\":\"confirmed\"}]" | jq -r '.value.data[0]'; }

echo "== 1. Config must match the record before the change (admin $ADMIN, settle authority $OLD)"
helper check-config --settings "$SETTINGS" --admin "$ADMIN" --settle-authority "$OLD" --treasury "$TREASURY" --config-base64 "$(config_data)"

echo "== 2. set_settle_authority → $NEW"
BLOCKHASH="$(rpc getLatestBlockhash '[{"commitment":"confirmed"}]' | jq -r .value.blockhash)"
TX="$(helper set-settle-authority-tx --admin-key "$KEYS/deployer.json" --new "$NEW" --blockhash "$BLOCKHASH")"
SIG="$(rpc sendTransaction "[\"$TX\",{\"encoding\":\"base64\",\"preflightCommitment\":\"confirmed\"}]" | jq -r .)"
echo "   sent $SIG"
STATUS=null
for _ in $(seq 1 30); do
  STATUS="$(rpc getSignatureStatuses "[[\"$SIG\"]]" | jq -c '.value[0]')"
  if [ "$STATUS" != "null" ] && [ "$(echo "$STATUS" | jq -r .confirmationStatus)" != "processed" ]; then break; fi
  sleep 2
done
[ "$STATUS" != "null" ] && [ "$(echo "$STATUS" | jq -c .err)" = "null" ] || { echo "   failed: $STATUS" >&2; exit 1; }
echo "   confirmed"

echo "== 3. Config must match the settings with the new settle authority"
helper check-config --settings "$SETTINGS" --admin "$ADMIN" --settle-authority "$NEW" --treasury "$TREASURY" --config-base64 "$(config_data)"

echo "== 4. Record"
TMP="$(mktemp)"
jq --arg new "$NEW" --arg old "$OLD" --arg sig "$SIG" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  '.roles.settle_authority = $new | .settle_authority_changes = ((.settle_authority_changes // []) + [{from: $old, to: $new, signature: $sig, at: $date}])' \
  "$RECORD" > "$TMP" && mv "$TMP" "$RECORD"
echo "   wrote $RECORD"
