#!/usr/bin/env bash
# Deploys the FlickBall program to a cluster and initializes it (story 3.20).
#
#   deploy/deploy.sh devnet                 # verifiable build, deploy, initialize
#   deploy/deploy.sh rehearsal <rpc-url>    # same steps against a local validator
#
# Keys live outside the repository, in $FLICKBALL_KEYS (default
# ~/.config/flickball/<cluster>/), and are never committed:
#   program-keypair.json   the program's address (324Vg…); needed to deploy it
#   deployer.json          pays, and is the upgrade authority and the admin on
#                          devnet (decision D5: a plain key on devnet)
#   settle-authority.json  the game server's key (only its address is used here)
#   treasury.json          receives collected fees (only its address is used)
#
# Steps, each checked before the next:
#   1. Verifiable build in Docker (solana-verify), so anyone can rebuild the
#      same program from the public source and compare hashes.
#   2. Upload with room for upgrades (twice the program's size).
#   3. The hash of the program on chain must equal the local build's hash.
#   4. initialize with deployments/<cluster>.settings.json, once (skipped
#      when Config already exists).
#   5. Config read back from the chain must match the settings exactly.
#   6. deployments/<cluster>.json records what was deployed.
#
# Mainnet is refused here: its upgrade authority is the Squads multisig with
# a 7-day time lock (decision D5), set up in Phase 4.
set -euo pipefail

CLUSTER="${1:?usage: deploy/deploy.sh <devnet|rehearsal> [rpc-url]}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

SOLANA_VERSION="4.4.2"
BUILD_IMAGE="solanafoundation/solana-verifiable-build:${SOLANA_VERSION}"

case "$CLUSTER" in
  devnet)
    URL="${2:-https://api.devnet.solana.com}"
    SETTINGS="deployments/devnet.settings.json"
    RECORD="deployments/devnet.json"
    ;;
  rehearsal)
    # A local solana-test-validator: same steps, devnet settings, nothing kept.
    URL="${2:-http://127.0.0.1:8899}"
    SETTINGS="deployments/devnet.settings.json"
    RECORD="target/deploy/rehearsal.json"
    ;;
  *)
    echo "Only devnet (and a local rehearsal) deploy from this script; mainnet goes through the multisig (Phase 4)." >&2
    exit 1
    ;;
esac

KEYS="${FLICKBALL_KEYS:-$HOME/.config/flickball/$([ "$CLUSTER" = rehearsal ] && echo devnet || echo "$CLUSTER")}"
for key in program-keypair deployer settle-authority treasury; do
  [ -f "$KEYS/$key.json" ] || { echo "Missing $KEYS/$key.json (see the header of this script)." >&2; exit 1; }
done

PROGRAM_ID="$(solana-keygen pubkey "$KEYS/program-keypair.json")"
DEPLOYER="$(solana-keygen pubkey "$KEYS/deployer.json")"
# The settle authority is the one in the record when there is one: after
# set-settle-authority.sh (story 3.22: the key moved to AWS KMS) it is no
# longer the key file's.
if [ -f "$RECORD" ] && [ "$(jq -r '.roles.settle_authority // ""' "$RECORD")" != "" ]; then
  SETTLE="$(jq -r .roles.settle_authority "$RECORD")"
else
  SETTLE="$(solana-keygen pubkey "$KEYS/settle-authority.json")"
fi
TREASURY="$(solana-keygen pubkey "$KEYS/treasury.json")"
DECLARED="$(grep -o 'declare_id!("[^"]*")' flickball/src/lib.rs | cut -d'"' -f2)"
[ "$PROGRAM_ID" = "$DECLARED" ] || { echo "program-keypair.json is $PROGRAM_ID but the source declares $DECLARED." >&2; exit 1; }

# Runs the offline helper (built once, release, from this workspace).
helper() { cargo run --quiet --release -p flickball-deploy -- "$@"; }

# One JSON-RPC call; prints the "result" member, fails on an RPC error.
rpc() {
  local body
  body="$(curl -sS --fail -H 'Content-Type: application/json' -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" "$URL")"
  if [ "$(echo "$body" | jq 'has("error")')" = "true" ]; then
    echo "RPC $1 failed: $(echo "$body" | jq -c .error)" >&2
    return 1
  fi
  echo "$body" | jq -c .result
}

echo "== Deploying $PROGRAM_ID to $CLUSTER ($URL) from deployer $DEPLOYER"
echo "   deployer balance: $(solana balance "$DEPLOYER" --url "$URL")"

echo "== 1. Verifiable build ($BUILD_IMAGE)"
if [ "${SKIP_VERIFIABLE_BUILD:-}" = "1" ] && [ "$CLUSTER" = rehearsal ]; then
  echo "   skipped (rehearsal); using target/deploy/flickball.so as built"
else
  # The build image exists only for x86-64; ARM machines (Apple silicon) run
  # it under emulation, which gives the same bytes, only more slowly.
  DOCKER_DEFAULT_PLATFORM=linux/amd64 solana-verify build --library-name flickball --base-image "$BUILD_IMAGE"
fi
SO="target/deploy/flickball.so"
LOCAL_HASH="$(solana-verify get-executable-hash "$SO")"
SIZE="$(wc -c < "$SO" | tr -d ' ')"
echo "   $SO: $SIZE bytes, hash $LOCAL_HASH"

echo "== 2. Upload (room for upgrades: $((SIZE * 2)) bytes)"
if rpc getAccountInfo "[\"$PROGRAM_ID\",{\"encoding\":\"base64\"}]" | jq -e '.value != null' >/dev/null; then
  echo "   the program already exists: upgrading it in place"
  solana program deploy "$SO" --program-id "$PROGRAM_ID" --keypair "$KEYS/deployer.json" \
    --upgrade-authority "$KEYS/deployer.json" --url "$URL"
else
  solana program deploy "$SO" --program-id "$KEYS/program-keypair.json" --keypair "$KEYS/deployer.json" \
    --upgrade-authority "$KEYS/deployer.json" --max-len "$((SIZE * 2))" --url "$URL"
fi

echo "== 3. On-chain program must match the build"
# solana-verify reads finalized state, which trails the upload by a few seconds.
CHAIN_HASH=""
for _ in $(seq 1 30); do
  CHAIN_HASH="$(solana-verify get-program-hash --url "$URL" "$PROGRAM_ID" 2>/dev/null | tail -1)" && [ -n "$CHAIN_HASH" ] && break
  sleep 2
done
[ "$CHAIN_HASH" = "$LOCAL_HASH" ] || { echo "   MISMATCH: chain $CHAIN_HASH, build $LOCAL_HASH" >&2; exit 1; }
echo "   match: $CHAIN_HASH"
AUTHORITY="$(solana program show "$PROGRAM_ID" --url "$URL" --keypair "$KEYS/deployer.json" --output json | jq -r .authority)"
[ "$AUTHORITY" = "$DEPLOYER" ] || { echo "   upgrade authority is $AUTHORITY, expected $DEPLOYER" >&2; exit 1; }

ROLES=(--settings "$SETTINGS" --admin "$DEPLOYER" --settle-authority "$SETTLE" --treasury "$TREASURY")
CONFIG="$(helper addresses | sed -n 's/^config=//p')"

echo "== 4. initialize"
INIT_SIG=""
if rpc getAccountInfo "[\"$CONFIG\",{\"encoding\":\"base64\"}]" | jq -e '.value != null' >/dev/null; then
  echo "   Config already exists: not initializing again"
else
  BLOCKHASH="$(rpc getLatestBlockhash '[{"commitment":"confirmed"}]' | jq -r .value.blockhash)"
  TX="$(helper initialize-tx "${ROLES[@]}" --deployer "$KEYS/deployer.json" --blockhash "$BLOCKHASH")"
  INIT_SIG="$(rpc sendTransaction "[\"$TX\",{\"encoding\":\"base64\",\"preflightCommitment\":\"confirmed\"}]" | jq -r .)"
  echo "   sent $INIT_SIG"
  for _ in $(seq 1 30); do
    STATUS="$(rpc getSignatureStatuses "[[\"$INIT_SIG\"]]" | jq -c '.value[0]')"
    if [ "$STATUS" != "null" ] && [ "$(echo "$STATUS" | jq -r .confirmationStatus)" != "processed" ]; then break; fi
    sleep 2
  done
  [ "$(echo "$STATUS" | jq -c .err)" = "null" ] || { echo "   initialize failed: $STATUS" >&2; exit 1; }
  echo "   confirmed"
fi

echo "== 5. Config must match the settings"
CONFIG_DATA="$(rpc getAccountInfo "[\"$CONFIG\",{\"encoding\":\"base64\",\"commitment\":\"confirmed\"}]" | jq -r '.value.data[0]')"
helper check-config "${ROLES[@]}" --config-base64 "$CONFIG_DATA"

echo "== 6. Record"
# An upgrade does not initialize again: keep the signature of the one-time setup.
if [ -z "$INIT_SIG" ] && [ -f "$RECORD" ]; then
  INIT_SIG="$(jq -r '.initialize_signature // ""' "$RECORD")"
fi
# Keep the history of settle authority changes (set-settle-authority.sh) too.
CHANGES="[]"
[ -f "$RECORD" ] && CHANGES="$(jq -c '.settle_authority_changes // []' "$RECORD")"
jq -n --arg cluster "$CLUSTER" --arg program "$PROGRAM_ID" --arg authority "$AUTHORITY" \
  --arg hash "$CHAIN_HASH" --arg image "$BUILD_IMAGE" --arg commit "$(git rev-parse HEAD 2>/dev/null || echo unknown)" \
  --arg admin "$DEPLOYER" --arg settle "$SETTLE" --arg treasury "$TREASURY" --arg config "$CONFIG" \
  --arg init "$INIT_SIG" --argjson changes "$CHANGES" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" --slurpfile settings "$SETTINGS" \
  '{cluster: $cluster, program_id: $program, upgrade_authority: $authority, executable_hash: $hash,
    build_image: $image, source_commit: $commit, deployed_at: $date,
    roles: {admin: $admin, settle_authority: $settle, treasury: $treasury},
    config: $config, initialize_signature: (if $init == "" then null else $init end),
    settings: $settings[0]}
   + (if ($changes | length) > 0 then {settle_authority_changes: $changes} else {} end)' > "$RECORD"
echo "   wrote $RECORD"
