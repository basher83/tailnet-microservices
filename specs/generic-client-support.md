---
status: Complete
created: 2026-02-12
---

# Spec: Generic Client Support for OAuth Mode

This document records local request handling and the limits of the February 2026 investigation.
It does not establish that an arbitrary client is supported by Anthropic or authorized to use
a Claude Code credential. Upstream authorization remains an upstream decision.

## Current local behavior

- In OAuth mode, the provider removes client-supplied authorization and API-key headers and
  uses the credential for the account selected by the local pool. The retired billing
  attribution header is stripped if a client sends it.
- The provider prepares the request before forwarding it. System-prompt normalization and
  sanitization can change the `system` field. The preparation step does not rewrite the
  model, messages, tools, request parameters, or streaming flag.
- For eligible requests, local normalization handles missing, string, and array `system`
  values. It preserves existing array entries and their cache-control metadata when
  prepending a block, and does not apply a lossy conversion to other shapes.
- The provider does not map arbitrary client tool names to another client's tools. This
  document does not specify how to make unapproved clients appear authorized.

## Historical observations

- **2026-02-12:** The investigation captured both accepted and rejected requests. Changing a
  tool identity changed the result for the specific requests tested. That did not establish
  what else the upstream service checked or what it accepts today.
- **2026-02-13:** The repository recorded 125 passing tests. This is a historical result,
  not current CI or evidence of live provider access.
- **2026-09-23:** The proxy stopped sending the retired billing attribution header. The
  historical comparison did not establish that similarly named data elsewhere in a request
  is equivalent, or that the header determines access.
- Streaming timeout handling is documented separately in
  [the streaming timeout spec](./streaming-timeout-fix.md).

## Evidence and verification boundaries

1. [Provider implementation](../services/oauth-proxy/src/provider_impl.rs) owns OAuth
   request preparation and its local tests.
2. Local tests cover supported system-field shapes, preserving cache-control metadata,
   avoiding duplicate content, and applying the expected handling to Haiku.
3. Source and local tests establish local behavior only. This documentation update ran no
   live requests and establishes neither current upstream acceptance nor entitlement.
