# OAuth Account Management

> **Operational Runbook** · [Index](./README.md) · [Deployment](./deployment.md) · [Accounts](./accounts.md) · [Monitoring](./monitoring.md) · [Troubleshooting](./troubleshooting.md) · [Clients](./clients.md) · [Header Parity](./header-parity.md)

Accounts are managed via the admin API on port 9090. The admin port is not exposed via Ingress — access it through `kubectl port-forward`.

## Accessing the Admin API

```bash
kubectl -n anthropic-oauth-proxy port-forward deployment/anthropic-oauth-proxy 9090:9090
```

The admin commands below assume this port-forward is active. The [PKCE flow](#adding-an-account-pkce-flow) opens its own tunnel.

## Adding an Account (PKCE Flow)

Use this checklist to add an account, to replace one before its login expires, or to re-auth one that went `disabled`. Run every step in order, and don't skip the smoke test. Never print `/data/credentials.json` or any token, and never paste an Authentication code into a chat or an issue.

These steps are for macOS and need `kubectl`, `curl`, `jq` and `lsof`. On another system, use [Without macOS](#without-macos) for steps 1, 2 and 4.

1. **Start the sign-in from the repository. Don't approve it in the browser yet:**

   ```bash
   mise run oauth:reauth
   ```

   It opens a loopback-only tunnel to the admin API in your current Kubernetes context, starts a sign-in, and opens the provider's page. It prints the admin URL and the **new** account's ID. The port is different on every run. The task doesn't read or submit the code, remove an account, or restart the proxy. Leave it running until step 7.

2. **Write down the old account's ID.** Run this and all later commands in a second terminal:

   ```bash
   PORT=$(lsof -nP -a -c kubectl -iTCP -sTCP:LISTEN -Fn | sed -n 's/^n127\.0\.0\.1://p'); echo "$PORT"
   curl -sS "http://127.0.0.1:$PORT/admin/accounts" | jq .
   ```

   Expected: one port, the same as in the admin URL, then something like `{"accounts": [{"id": "claude-max-1794024529", "status": "disabled"}]}`. If you renew before the login expires, the old account shows as `available`, so go by its ID and not its status. If you see more than one port, another `kubectl port-forward` is running: close it first.

3. **Paste this command into the second terminal, but don't press Enter yet.** It finds the port and sends the code from your clipboard:

   ```bash
   PORT=$(lsof -nP -a -c kubectl -iTCP -sTCP:LISTEN -Fn | sed -n 's/^n127\.0\.0\.1://p'); pbpaste | tr -d '[:space:]' | jq -Rs '{code:.}' | curl -sS -X POST "http://127.0.0.1:$PORT/admin/accounts/complete-oauth" -H 'Content-Type: application/json' --data-binary @-
   ```

4. **Approve in the browser, copy the code, and press Enter right away.** Sign in with the Claude Max account and copy the whole **Authentication code**, including the `#` and everything after it. Then go back to the second terminal and press Enter.

   Expected: `{"account_id":"<new id>","status":"added"}`. If it fails, see [If the sign-in fails](#if-the-sign-in-fails).

5. **Verify that the pod has the new account:**

   ```bash
   curl -sS "http://127.0.0.1:$PORT/admin/pool" | jq .
   kubectl -n anthropic-oauth-proxy logs deploy/anthropic-oauth-proxy --since=10m \
     | grep -E "account added to pool|OAuth flow completed"
   ```

   Expected: `/admin/pool` lists the new ID as `available`. Both log lines (`OAuth flow completed, account added to pool` and `account added to pool`) appear with the new ID. Don't go on until they do.

6. **Remove the old account** by the ID from step 2, then check the pool. Skip this step if there was no old account.

   ```bash
   curl -sS -X DELETE "http://127.0.0.1:$PORT/admin/accounts/<old id from step 2>" | jq .
   curl -sS "http://127.0.0.1:$PORT/admin/pool" | jq .
   ```

   Expected: `{"account_id": "<old id>", "status": "removed"}`. If no other accounts are `disabled` or cooling down, `/admin/pool` then shows `"accounts_disabled": 0` and `"status": "healthy"`. Otherwise those accounts still count, and the pool can stay degraded.

7. **Smoke test a real request through the proxy, then press Ctrl-C in the first terminal.** This uses Pi with the `anthropic-proxy` provider; [Clients](./clients.md#pi--openclaw-client-semantics) covers Pi setup.

   ```bash
   pi -p \
     --provider anthropic-proxy \
     --model claude-haiku-5-5 \
     --thinking off \
     --no-tools \
     --no-context-files \
     'Reply exactly: ok'
   ```

   Expected: `ok`. A `503` with `pool_exhausted` means no account is usable; follow [Pool Exhausted](./troubleshooting.md#pool-exhausted-oauth-mode). For a fuller read-only check, run `mise run live:validate`, which needs cluster, tailnet, Pi, and Phoenix access.

8. **Update this page** with the new login: [Current Pool Composition](#current-pool-composition) and the next planning window under [Refresh Token Lifetime](#refresh-token-lifetime-and-re-auth).

### If the sign-in fails

Each sign-in allows one try, unless the answer is `missing state`. To retry, press Ctrl-C in the first terminal and start again at step 1. Use the new browser tab and close the old one. The command from step 3 finds the new port by itself. A failed sign-in doesn't touch the accounts already in the pool.

| Response | Meaning |
|---|---|
| Nothing, or `Failed to connect` | The tunnel is closed or the port is wrong. `curl -s` hides this error, so use `curl -sS`. The code wasn't sent |
| `missing state` | The clipboard didn't hold the whole code. Copy it again, including the `#` and everything after it, and run the command from step 3 again. This sign-in still works |
| `no pending OAuth flow for this state` | The code belongs to an earlier sign-in, or the pod has restarted since step 1 |
| `PKCE state expired` | More than 10 minutes passed since step 1 |
| `error code invalid_grant` | Anthropic rejected the code. The likely cause is that it was too old, even within the 10 minutes. On 2027-01-02 a code sent about 8 minutes after the start was rejected, and the next one, sent 17 seconds after its start, was accepted |

If Anthropic rejects the code, the answer is a 502 with the HTTP status and OAuth error code. The proxy leaves out Anthropic's own text, here and in the log.

### Without macOS

- **Instead of step 1,** open the tunnel in the first terminal and leave it running. If you already opened it under [Accessing the Admin API](#accessing-the-admin-api), use that one, because a second tunnel can't take port 9090:

  ```bash
  kubectl -n anthropic-oauth-proxy port-forward deployment/anthropic-oauth-proxy 9090:9090
  ```

- **Instead of the `lsof` line in step 2,** set the port, list the accounts as shown there, and then start the sign-in:

  ```bash
  PORT=9090
  curl -sS -X POST "http://127.0.0.1:$PORT/admin/accounts/init-oauth" | jq .
  ```

  The answer holds the new `account_id` and the `authorization_url` to open in a browser.

- **Instead of steps 3 and 4,** approve in the browser, run this line, paste the code, and press Enter. The code doesn't show on screen:

  ```bash
  read -rs AUTH_CODE
  ```

  Then send it right away:

  ```bash
  printf '%s' "$AUTH_CODE" | tr -d '[:space:]' | jq -Rs '{code:.}' | curl -sS -X POST "http://127.0.0.1:$PORT/admin/accounts/complete-oauth" -H 'Content-Type: application/json' --data-binary @-; unset AUTH_CODE
  ```

### Notes

- The Authentication code is already in `code#state` form, so paste it unchanged. The proxy uses the `state` part to find the pending flow. `complete-oauth` also accepts an optional `account_id`, which must match that flow if given.
- `init-oauth` is a `POST` (`post(init_oauth)` in `services/oauth-proxy/src/admin.rs`). Its response also includes `account_id`, `state`, and `instructions`.
- PKCE is the preferred provisioning path; Keychain Extraction below is the fallback. A PKCE account gets its own refresh-token lineage instead of sharing the local Claude Code login. It does not live longer: PKCE grants have also expired after ~30 days (see [Refresh Token Lifetime](#refresh-token-lifetime-and-re-auth)).
- Worked example (2026-12-06): PKCE run at 23:28Z added `claude-max-1796599710` at 23:33:49Z, and `/v1/messages` returned 200 at 23:43:37Z. The dead `claude-max-1794024529` kept logging `invalid_grant` every 5 minutes until it was removed (builds with the [issue #85](https://github.com/basher83/tailnet-microservices/issues/85) fix ([PR #86](https://github.com/basher83/tailnet-microservices/pull/86)) log it once).
- History: fixed 2026-08-26 (`b883966`, `391a62a`), deployed as `sha-3b30262` (see [Known Issues](./troubleshooting.md#pkce-web-flow-failed-on-request-shape-not-policy-fixed-2026-08-26)).

## Adding an Account (Keychain Extraction)

If the PKCE consent flow fails (see Known Issues), credentials can be extracted from a local Claude Code installation and loaded directly. Use [PKCE](#adding-an-account-pkce-flow) for routine re-auth when an account goes `disabled`; keychain extraction remains a fallback, with a shared lineage and a credential-file overwrite.

**Precondition:** the local Claude Code install must itself be freshly logged in. Run `claude` interactively and confirm it answers a prompt *before* extracting — otherwise you copy a refresh token that is already expired and the pool disables again on the first refresh cycle. If in doubt, `claude /logout` then log in again first.

Step 1 — Extract tokens from the macOS keychain (tokens are not printed):

```bash
CREDS=$(security find-generic-password -s "Claude Code-credentials" -a "$(whoami)" -w)
echo "$CREDS" | python3 -c "
import json, sys
data = json.load(sys.stdin)
oauth = data['claudeAiOauth']
print(json.dumps({
    'claude-max-local': {
        'type': 'oauth',
        'refresh': oauth['refreshToken'],
        'access': oauth['accessToken'],
        'expires': oauth['expiresAt']
    }
}, indent=2))
" > /tmp/credentials.json
```

Step 2 — Copy the credential file into the pod. This **overwrites** `/data/credentials.json`, so a disabled account with the same ID is replaced in place (no separate DELETE needed):

```bash
POD=$(kubectl -n anthropic-oauth-proxy get pods -l app=anthropic-oauth-proxy -o name | head -1)
kubectl cp /tmp/credentials.json anthropic-oauth-proxy/${POD#pod/}:/data/credentials.json -c proxy
```

Step 3 — Restart the pod to load the new credentials:

```bash
kubectl -n anthropic-oauth-proxy rollout restart deployment/anthropic-oauth-proxy
```

Step 4 — Verify the account loaded:

```bash
curl -s http://localhost:9090/admin/pool | jq .
```

Clean up the local temp file after confirming:

```bash
rm -f /tmp/credentials.json
```

The keychain entry name varies by platform. On macOS, Claude Code stores credentials under service `Claude Code-credentials`. The `claudeAiOauth` key contains the tokens for claude.ai OAuth (Max/Pro subscriptions). The `expiresAt` field is already in unix milliseconds, matching the gateway's `expires` field directly.

## Listing Accounts

```bash
curl -s http://localhost:9090/admin/accounts | jq .
```

Response includes account IDs and status (available, cooling_down, disabled). Tokens are never exposed.

## Removing an Account

```bash
curl -s -X DELETE http://localhost:9090/admin/accounts/claude-max-1739059200 | jq .
```

Removes the account from the pool and credential store. Idempotent.

## Pool Status

```bash
curl -s http://localhost:9090/admin/pool | jq .
```

Returns per-account status, cooldown timers, and overall pool health.

## Current Pool Composition

As of 2027-01-02:

| Account | Provisioned via | Refresh-token lineage | Role / observed state |
|---|---|---|---|
| `claude-max-1798864027` | PKCE admin flow, 2027-01-02 04:27:24Z | proxy-owned (its own grant) | sole account; available (Pi smoke test returned `ok`) |

`claude-max-1796599710` (PKCE, 2026-12-06) was replaced before it expired and removed on 2027-01-02 04:27:57Z, so that renewal caused no outage. The expired `claude-max-1794024529` (PKCE, 2026-11-07) was removed on 2026-12-06 after the replacement was confirmed available. Before that, the expired `claude-max-1791092167` (PKCE, 2026-10-04) was removed on 2026-11-07. Earlier, `claude-max-1787733199` (PKCE) and `claude-max-local` (keychain) were removed on 2026-10-04; see the [2026-10-04 recovery audit](../audits/OAUTH_GRANT_EXPIRY_2026-10-04.md). A single-account pool has no account failover when that grant expires; provisioning a second account staggered ~2 weeks apart would avoid a full outage at each expiry.

## Refresh Token Lifetime and Re-auth

Access tokens last ~8 hours and are refreshed proactively by the background task (observed cadence: one successful `background token refresh succeeded` every ~7h45m). The **refresh token** itself also expires, and when it does the account is permanently `disabled` until a human re-auths — there is no auto-recovery path in the proxy.

Observed lifetimes (dated pod-log evidence; older rows retained as history):

| Provisioned / lineage | First `invalid_grant` (UTC) | Lifetime | Anthropic `error_description` |
|---|---|---|---|
| ~2026-06-20 | 2026-08-01 18:36Z | ~6 weeks | `Refresh token expired` |
| (earlier keychain grant) | 2026-06-20 02:12Z | — | `Refresh token not found or invalid` |
| 2026-08-26 / keychain, `claude-max-local` | 2026-09-23 07:26:55Z (inline refresh) | ~28 days | `Refresh token expired` |
| 2026-08-26 / PKCE, `claude-max-1787733199` | 2026-09-24 19:44:37Z (background refresh) | ~29.5 days | `Refresh token expired` |
| 2026-10-04 05:36Z / PKCE, `claude-max-1791092167` | 2026-11-03 03:31:42Z (background refresh) | ~29.9 days | `Refresh token expired` |
| 2026-11-07 04:10Z / PKCE, `claude-max-1794024529` | 2026-12-06 14:13:01Z (background refresh) | ~29.4 days | `Refresh token expired` |

Two distinct descriptions have been seen. The proxy logs them as `reason: expired` and `reason: not found or invalid`, next to the HTTP status and error code, and anything else as `reason: unrecognized`. For a refresh it never logs Anthropic's own text; builds before [PR #223](https://github.com/basher83/tailnet-microservices/pull/223) did. If the reason is `unrecognized`, the log can't say why the refresh failed, so don't assume the login expired. `Refresh token expired` reads as a server-side TTL. `Refresh token not found or invalid` is more consistent with the token having been rotated away by another client (Anthropic rotates the refresh token on every successful refresh; the local Claude Code that the credential was extracted from refreshes the *same* grant independently). Neither cause is confirmed. The September failures at similar ages support a ~30-day server-side grant lifetime as an inference from timing and error text; they do not prove a fixed vendor TTL or that PKCE grants last longer than keychain grants.

Complete pool unavailability lasted from 2026-12-06 14:13:01Z to 2026-12-06 23:33:49Z (~9.3 hours; replacement `claude-max-1796599710` added via PKCE, then a Pi smoke test returned `ok`), earlier from 2026-11-03 03:31:42Z to 2026-11-07 04:10:28Z (~4.0 days; replacement `claude-max-1794024529` added via PKCE, then `live:validate` passed end to end), and earlier from 2026-09-24 19:44:37Z to 2026-10-04 05:38:31Z (~9.4 days); these date credential/pool unavailability, not a count of failed requests. See the [recovery audit](../audits/OAUTH_GRANT_EXPIRY_2026-10-04.md) for per-account evidence and client verification.

Practical guidance:

- Plan for re-auth on roughly a 30-day cycle per account, regardless of PKCE or keychain lineage, and arrange browser consent before the observed expiry window. This is an operational estimate, not a guaranteed lifetime. For the January 2 grant (`claude-max-1798864027`), renew by 2027-01-29: it probably expires around 2027-01-31, and one earlier grant lasted only ~28 days. The December 6 grant was replaced after ~26 days, so its full lifetime is unknown. The two grants before it expired on schedule: the October 4 grant on 2026-11-03 (~29.9 days) and the November 7 grant on 2026-12-06 (~29.4 days). See the proposed `accounts_disabled` alert in [Monitoring](./monitoring.md#key-alerts); the proxy metrics endpoint was not scraped in the October 4 investigation, so this is not an active alerting guarantee.
- Symptom on the client side is `503 … "type":"pool_exhausted"` with `accounts_disabled ≥ 1` in the embedded pool summary ([Troubleshooting](./troubleshooting.md#pool-exhausted-oauth-mode)).
- Re-auth via [PKCE](#adding-an-account-pkce-flow): add the new account, confirm it is available in `/admin/pool`, then remove the old account by its exact ID. Verify `/health` body status and an end-to-end client request; a restart with the same credentials cannot restore an expired grant. Record the first rejection and its logged reason before removing the old account.
- The background task stops refreshing an account while it remains `disabled`, so `refresh token rejected, disabling account` does not repeat for it. It may not appear at all: if an inline refresh rejects the token first, the log shows `inline refresh rejected (permanent), disabling account` instead. Builds predating the [issue #85](https://github.com/basher83/tailnet-microservices/issues/85) fix ([PR #86](https://github.com/basher83/tailnet-microservices/pull/86)) repeat it every 5 minutes (see [Known Issues](./troubleshooting.md#background-refresh-keeps-retrying-disabled-accounts)).

## Credential Persistence

OAuth credentials are stored in `/data/credentials.json` on a PersistentVolumeClaim. Pod restarts preserve tokens, so accounts need no new login afterwards, unless [the last save failed](./monitoring.md#credential-save-failures).

The single-replica constraint exists because PKCE state is held in-memory. Running multiple pods would split the init/complete flow across pods. This does not affect credential persistence (PVC survives pod restarts).

