---
type: runtime concept
title: Account Selection, Refresh, and Persistence
description: Explains account selection, quota cooldowns, permanent refresh rejection, and the boundary between runtime pool status and persisted OAuth tokens.
tags: [OAuth, account pool, quota, token refresh, persistence]
verified:
  - by: openwiki/0.9.0
    at: 2026-12-20T15:04:56.471Z
sources:
  - id: openwiki-source-ec4f1f87f5041613a707a769
    resource: repo://crates/anthropic-auth/src/constants.rs
  - id: openwiki-source-a68657f2e9f62ccb5e5dd7d1
    resource: repo://crates/anthropic-auth/src/credentials.rs
  - id: openwiki-source-b1d6d4c402655017c5a9b1e7
    resource: repo://crates/anthropic-auth/src/token.rs
  - id: openwiki-source-b43b73a616ed93f754de4d78
    resource: repo://crates/anthropic-pool/src/mock_token_endpoint.rs
  - id: openwiki-source-ec887a3675112afd94d6663b
    resource: repo://crates/anthropic-pool/src/pool.rs
  - id: openwiki-source-3c94ab1e83420e982583204a
    resource: repo://crates/anthropic-pool/src/quota.rs
  - id: openwiki-source-1b45624694f39f2a3c659d33
    resource: repo://crates/anthropic-pool/src/refresh.rs
  - id: openwiki-source-56b66945b623519874389001
    resource: repo://k8s/config.toml
  - id: openwiki-source-7384af88823ba80150ef7049
    resource: repo://k8s/deployment.yaml
  - id: openwiki-source-ec26d539ccd071cf5ec74a8f
    resource: repo://k8s/pvc.yaml
  - id: openwiki-source-12c638addc0c5618eddcb3ee
    resource: repo://services/oauth-proxy/src/admin.rs
  - id: openwiki-source-c0563a6d9ba77c0a588dd047
    resource: repo://services/oauth-proxy/src/bodyless_and_rejection_tests.rs
  - id: openwiki-source-4d1e56cae3ae14999c81b6cd
    resource: repo://services/oauth-proxy/src/config.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-40df2f7564b01a441385749e
    resource: repo://services/oauth-proxy/src/provider_impl.rs
  - id: openwiki-source-d4f0ea705063a137812f11b7
    resource: repo://services/oauth-proxy/src/proxy.rs
generated: { by: "openwiki/0.9.0", at: "2026-12-20T15:04:56.471Z" }
---

The pool decides **which account can serve a request**; the credential store supplies **which tokens that account uses**. The proxy constructs the pool only in `[oauth]` mode. `AnthropicOAuthProvider` calls `Pool::select` during request preparation, replaces client `Authorization` and `x-api-key` headers with the selected OAuth Bearer credential, and returns the account ID so the proxy can attribute upstream errors. Passthrough mode does not use the pool. See the [proxy request workflow](../workflows/proxy-request.md) for the rest of the forwarding path.

## Startup and pod replacement

| State | What happens when the pod is replaced |
| --- | --- |
| Credential JSON | With the same PVC, the new process loads the last successfully written JSON at `/data/credentials.json` in the [shipped config](../../k8s/config.toml). The map is keyed by account ID and stores `type` (`oauth`), `access`, `refresh`, and `expires`. `expires` is an absolute Unix timestamp in **milliseconds**, computed from a clock reading plus `expires_in * 1000`, not a seconds delta. |
| Pool membership and status | Startup takes `[oauth].providers` if nonempty; otherwise it uses all stored IDs. This is an initial list, not a filter on live enrollment. Each member starts `Available`, and the round-robin cursor starts over. Cooldown deadlines and `Disabled` status do **not** survive replacement. With explicit providers, a newly enrolled ID not in the list won't rejoin on restart, and a deleted ID still listed in config is initially included even if its credential is gone. |
| Pending PKCE enrollment | The admin server stores the pending account ID and verifier in memory by OAuth `state`. Completion consumes the entry before exchanging the code; the entry is subject to a 10-minute age check. If the pod is replaced mid-flow, start [enrollment](../workflows/oauth-enrollment.md) again. |

On a cold start, a missing credential file is created as `{}`. With the shipped empty `providers` list, that means zero members: pool health is `unhealthy` and selection fails until an account is added. An existing unreadable or malformed file fails startup rather than being treated as empty. `CREDENTIAL_FILE` can override the path; replacement only preserves credentials if the effective path is on persistent storage that the new pod mounts. The Kubernetes deployment uses one replica with `Recreate` and mounts the [`ReadWriteOnce` credential claim](../../k8s/pvc.yaml) at `/data`. See [deploy and roll back](../operations/deploy-and-roll-back.md).

## Selection and account status

```mermaid
stateDiagram-v2
    state "Cooling down" as CoolingDown
    [*] --> Available: startup or enrollment
    Available --> CoolingDown: inference quota exhausted
    CoolingDown --> Available: selection reaches expired cooldown
    Available --> Disabled: missing credential or permanent error
    CoolingDown --> Disabled: permanent refresh rejection
    Disabled --> Available: add account again
```
*Figure: Normal transitions for an account in the running pool. Deletion removes the member rather than changing its status.*

`Pool::select` advances an atomic cursor once per call and scans at most one lap from that starting position. It skips disabled members, missing status entries, and unexpired cooldowns. When it reaches an expired cooldown, it marks the account available and continues evaluating it. It reads the current credential from the store; a missing credential disables that member and the scan moves on. If no candidate can supply a token, selection returns `PoolExhausted` with counts, which the proxy surfaces as HTTP 503.

Health reports status, not token usability. `/health` returns HTTP 200 even when its JSON says `unhealthy`; `/admin/pool` exposes the same pool summary. All members available means `healthy` for a nonempty pool, some means `degraded`, and none means `unhealthy`. Health does not promote an expired cooldown: it can still show `cooling_down` with zero seconds remaining until selection visits the member. Exhaustion counts, unlike health, count elapsed cooldowns as available without changing status. An `available` count is not proof that selection can obtain a token.

### Inference responses: quota versus throttling

The OAuth provider's inference classifier checks a 429 body for case-insensitive substrings such as `5-hour`, `5 hour`, `rolling window`, `usage limit for your plan`, or `subscription usage limit`. A match is `QuotaExceeded`: the pool sets a local cooldown of `cooldown_secs` (7,200 seconds as shipped), and the proxy can select again and resend. This delay is configured, not derived from an upstream reset time. A generic 429 is transient and is returned without cooldown, account failover, or a retry of that response. Inference 401/403 disables the account and returns the error immediately, without trying another account on that request.

The inference-attempt budget for quota failover is the **startup** membership count, at least one; admin changes don't resize it. If the final attempt gets a quota 429, that response is returned. If another attempt is allowed but cannot select an account, the response is 503 instead.

This is a budget of selection/forwarding rounds, **not a guarantee that each live account is tried exactly once**. Every round calls selection against the shared cursor and mutable statuses; there is no request-local set of tried IDs. Concurrent requests also advance that cursor, and quota failures make accounts ineligible until their cooldown expires. Hot-added accounts are immediately live members but can remain untried when a request runs out of its original budget. For example, starting with one account fixes the budget at one: a quota 429 ends that request even if another account was subsequently enrolled. Later requests can select the new member. Restart recalculates the budget, loading all persisted IDs when `oauth.providers = []`; with explicit providers, add the new ID to that list before restarting.

`Transient` is a classification, not a retry instruction: inference HTTP 408, 5xx, and other non-quota/non-auth errors are also returned immediately without account failover or pool-state changes. Separately, the proxy retries an elapsed upstream response timeout up to three sends, with 100 ms between sends, using the same prepared account, headers, and body. A request-send error returns 502 rather than entering that retry path; exhausted response-timeout attempts return 504. See [service runtime](../architecture/service-runtime.md) for the surrounding timeout boundaries.

## Two paths to the token endpoint

Both paths POST a refresh-token grant to `https://platform.claude.com/v1/oauth/token`, separate from the inference upstream. The thresholds answer different questions:

| Path | When it refreshes | On a transient refresh failure |
| --- | --- | --- |
| Request-time selection | A selectable account's access token is expired or expires within a hard-coded **60 seconds**. Selection waits for the refresh and uses the new access token if it succeeds. | Skip this candidate for this scan, without disabling it or falling back to its old access token. |
| Background task | After skipping the immediate first tick, scan a snapshot of **current pool IDs**, not every ID in the credential file. Refresh available and cooling members, but skip disabled members and missing status entries. Skip missing credentials and tokens outside `refresh_threshold_secs`. The shipped interval is **300 seconds** and the threshold is **900 seconds**. | Leave status unchanged; an eligible account can be retried on a later cycle. |

For a non-success refresh response, HTTP 401/403 or a top-level JSON `error` of `invalid_grant` (including HTTP 400) becomes `InvalidCredentials`. Both pool paths use the shared `refresh_failure_is_permanent` classifier to mark that account `Disabled`; inline selection continues scanning. Other failures, such as transport errors, ordinary 429/5xx without `invalid_grant`, and malformed success responses, are transient and preserve status. A token-endpoint 429 does not go through inference quota classification.

Both paths update access, returned refresh token, and expiry together on success. Background refresh keeps cooling accounts' tokens fresh without clearing their cooldown. Disabled accounts are skipped, not repaired by the periodic task; `add_account` with the same ID resets status to `Available` without duplicating membership and allows refresh to resume. For permanently rejected credentials, follow [OAuth enrollment and account replacement](../workflows/oauth-enrollment.md), rather than waiting for background refresh to restore availability.

`pool_token_refreshes_total{account_id,result}` counts **background** refresh outcomes (`success` or `failure`), not inline refreshes. Inline refresh logs success, permanent rejection, or transient failure without incrementing this counter. Once an account is disabled, subsequent background scans skip it without another attempt or failure increment; a refresh already in flight can still finish. A flat counter therefore does not establish token usability. See [diagnose the proxy](../operations/diagnose-the-proxy.md) for recovery and metric interpretation.

## What a successful refresh saves

Both paths update the credential store with the returned access token, returned refresh token (including rotation), and recomputed expiry. The [store](../../crates/anthropic-auth/src/credentials.rs) holds a process-local mutex over the map mutation and full-file write. `write_atomic` serializes the full map, then performs this sequence:

1. `create_private_file` creates or truncates `.credentials.tmp.<pid>` in the target's directory. On Unix, new files are created with mode `0600`; the helper also explicitly sets `0600` on the opened file **before writing any token bytes**.
2. Write the serialized JSON, then flush the file to wait for Tokio's pending writes.
3. Close the file, then atomically rename it over the credential file.

The explicit permission reset also handles a stale temporary file at that same path: opening truncates it, and any older, more permissive Unix mode is replaced before new token bytes are written. Failed writes can leave a temporary file behind; this is reuse of that path, not a general cleanup of other processes' temporary files. Flush is **not `fsync` durability**: the code does not sync the file or directory to stable storage.

Reads also take the mutex to snapshot credentials. This serializes access through the shared store, **not refresh HTTP calls**: requests and the background task can read the same refresh token and call the endpoint concurrently. The mutex and PID-based temporary filename do not provide cross-process coordination.

The store mutates memory **before** persisting and does not roll back on a write error. Inline refresh logs a persistence failure but still returns the new access token; background refresh logs the failure but still records refresh success. A success log or `result="success"` increment is therefore **not evidence of a successful durable write**: check for `failed to persist refreshed token` warnings. The running process can use a rotated token while the replacement pod reloads the older on-disk token. Enrollment adds the credential before adding the member: a failed save returns an error and skips pool insertion. Deletion does the reverse: it removes the member first, then attempts to delete its credential, logging a persistence failure but still reporting removal. A credential left on disk can reappear on restart when membership is drawn from stored IDs.

For investigation, distinguish refresh outcomes and persistence warnings from inference quota errors. See [diagnose the proxy](../operations/diagnose-the-proxy.md).

## Focused tests

- [Pool tests](../../crates/anthropic-pool/src/pool.rs) exercise round-robin order, cooldown and disabled skips, lazy cooldown expiry, and missing credentials. Inline refresh tests use a [local mock token endpoint](../../crates/anthropic-pool/src/mock_token_endpoint.rs), not Anthropic: success checks the returned access token, rotated stored tokens, absolute millisecond expiry, and refresh-grant request body; HTTP 400 `invalid_grant` disables the expired member and selects the valid fallback; HTTP 503 selects the fallback while leaving the expired member available and its credential unchanged.
- [Background refresh tests](../../crates/anthropic-pool/src/refresh.rs) check that valid tokens avoid endpoint calls, success updates tokens and absolute expiry, `invalid_grant` disables, and HTTP 503 preserves availability. Counting local transport tests verify no refresh for a disabled member, refresh resumption after same-ID add, and refresh attempts for cooling members whose status survives a transient failure.
- [Quota tests](../../crates/anthropic-pool/src/quota.rs) and [token error tests](../../crates/anthropic-auth/src/token.rs) cover the two classifiers independently. The [proxy tests](../../services/oauth-proxy/src/main.rs) use a local upstream to check quota 429 followed by success and that an inference 401 returns after one call.
- Despite its name, `oauth_provider_pool_exhausted_returns_503` in the proxy tests asserts the final upstream **429** with a one-attempt budget, not a preparation-time 503. Interpret the assertion rather than the test name.
- [Bodyless forwarding tests](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs) verify empty OAuth GET/HEAD requests keep zero-byte bodies; the GET quota-failover case checks that successive attempts carry the two different account tokens. Failover is not limited to JSON POST requests.
- [Credential store tests](../../crates/anthropic-auth/src/credentials.rs) cover cold-start file creation, save/load round-trip, and concurrent writes within one shared store. They do not test serialization of refresh HTTP calls. `update_token_persists_across_reload` checks that updated access, rotated refresh, and expiry survive loading a new store; `remove_persists_across_reload` checks that deletion survives reload without removing the other account.
- `load_rejects_malformed_file_without_overwriting_it` verifies a parse error leaves the existing malformed file unchanged. On Unix, `temp_file_is_private_before_tokens_are_written` checks both a fresh file and a stale file initially set to `0644`: each is empty and `0600` when the helper returns, before writing tokens. `file_permissions_are_0600` checks the final credential file's mode. These credential tests use synthetic credentials and temporary storage, **not a production PVC**.

See [validation](../testing/validation.md) for the wider test workflow.
