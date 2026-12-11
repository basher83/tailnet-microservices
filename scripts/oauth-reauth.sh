#!/usr/bin/env bash
# Launch the existing operator flow. Never read or submit an authorization code.
set +x
set -euo pipefail

die() { printf '%s\n' "$*" >&2; exit 1; }

for tool in kubectl curl jq open; do
  command -v "$tool" >/dev/null || die "Required command not found: $tool"
done

context=$(kubectl config current-context)
[[ -n "$context" ]] || die "No active Kubernetes context."
forward_log=$(mktemp)
forward_pid=
# shellcheck disable=SC2329 # Invoked by the EXIT trap.
cleanup() {
  if [[ -n "$forward_pid" ]]; then
    kill "$forward_pid" 2>/dev/null || true
    wait "$forward_pid" 2>/dev/null || true
  fi
  rm -f "$forward_log"
}
trap 'cleanup' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf 'Opening a loopback-only admin tunnel in context %s.\n' "$context"
kubectl --context "$context" -n anthropic-oauth-proxy port-forward \
  --address 127.0.0.1 deployment/anthropic-oauth-proxy :9090 >"$forward_log" 2>&1 &
forward_pid=$!

port=
for ((attempt = 0; attempt < 50; attempt++)); do
  kill -0 "$forward_pid" 2>/dev/null || die "Admin port-forward failed. Check the context, RBAC, and pod readiness."
  port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9][0-9]*\) -> 9090$/\1/p' "$forward_log")
  [[ "$port" =~ ^[0-9]+$ ]] && break
  sleep 0.2
done
[[ "$port" =~ ^[0-9]+$ ]] || die "Timed out waiting for the admin port-forward."

admin_url="http://127.0.0.1:$port"
if ! response=$(curl --disable --noproxy '*' --fail --silent --show-error --max-time 5 \
    -X POST "$admin_url/admin/accounts/init-oauth"); then
  die "Could not start reauthorization."
fi
if ! auth_url=$(jq -er '.authorization_url | strings | select(test("^https://claude\\.ai/oauth/authorize[?][^[:space:][:cntrl:]]+$"))' <<<"$response") ||
   ! account_id=$(jq -er '.account_id | strings | select(test("^claude-max-[0-9]+$"))' <<<"$response"); then
  die "Unexpected OAuth start response. Use the manual runbook instead."
fi
unset response

open "$auth_url" || die "Could not open the sign-in page. Use the manual runbook instead."
unset auth_url
printf 'Admin URL: %s\nNew account ID: %s\n' "$admin_url" "$account_id"
printf '%s\n' \
  'Approve in your browser, then finish in a second terminal (docs/runbook/accounts.md).' \
  'This task does not read your code, remove accounts, or restart the service.' \
  'Leave this tunnel open until verification is done, then press Ctrl-C.'

wait "$forward_pid" || die "Admin tunnel stopped before you closed it."
die "Admin tunnel ended. Re-run the task to start a fresh flow."
