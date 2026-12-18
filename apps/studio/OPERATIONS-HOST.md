# Operations host capability notes

The packaged local host serves the Studio assets and starts one durable native Norn cell for each configured workspace. Each cell receives copied typed sources and a signed user token whose actor, organization, environment, and domain roles come from the server session. The browser cannot supply those claims.

## Focused runtime probe

On 2026-12-18, the host was started against the checksum-checked Norn CLI with the repository's signed local OIDC flow and a small v2 maker-checker source matching the native serve review fixture. This was a local runtime probe, not a test suite. It observed:

| Exercise | Result |
| --- | --- |
| Sign in two users through local OTP, activate the workspace, and commit a typed action | `200`; response included a `sha256:` receipt hash and actor-bound output |
| Request the review as the action's original actor | `403` |
| Preflight the review as a second authorized actor | `200` |
| Commit that review as the second actor and read the object | `200`; object advanced to version 2 and its reviewed value |

The host harness also covers practice/customer workspace separation, session and revision pins, origin rejection, role-scoped reads, nested-page fallback, and readback after restarting against the same data directory. That harness was not run during this probe, so those cases are not runtime observations in this document.

## Host surface and limits

The host forwards a small allowlist of native reads and action calls under `/api/host/v1/*` and `/api/host/v2/*`. Writes require matching `x-norn-session` and `x-norn-revision` values and are rechecked against the current session, workspace membership, role grant, and revision immediately before forwarding. Request bodies are capped at 1 MiB and native calls time out after 10 seconds. Local OTP issuance is limited to five per email per minute, one per email every 30 seconds, and 20 per client address per minute. Other native routes, including cell provisioning and definition mutation, are unavailable through the browser gateway.

The native cell exposes `/v1/subscribe` for websocket snapshots, but the Studio host does not bridge that route. Operations screens use manual refresh after a successful write or when the user requests fresh data. No live-update behavior is claimed.
