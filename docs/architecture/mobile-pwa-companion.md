# Cell-Served Mobile Companion Protocol (RFC)

Status: Core Rust cryptographic witnesses, zero-payload push wire contracts, cell HTTP routes, SqlEngine-backed companion state, and a DNS-pinned push relay transport are implemented in `crates/norn-api/src/companion/` (`#912`). Companion routes stay fail-closed until the cell pins `rp_id` and `expected_origin`. PWA service worker bundle, RFC 8291 Web Push payload encryption, and optional native shell remain planned.

## Goals and governing laws

This protocol lets operators receive timely mobile notifications and execute high-trust approvals from a phone without weakening Norn's core invariants:

- **Law 4 (fail-closed authority and disclosure):** Step-up approvals require a sealed Rust witness (`VerifiedStepUpApproval`) that can only be produced by verifying a single-use, user-verified (`UP` + `UV`) WebAuthn assertion bound to the actor, action, proposal digest, relying party, and origin. Bypass fails to compile.
- **Law 5 (one spatial and conversational surface):** The mobile client is a Progressive Web App (PWA) served directly by the customer's cell host (`norn serve` or `norn-cell-rivet`). It introduces no separate mobile backend, no shadow database, no parallel user store, and no second login system.
- **Law 6 (no verification theater):** Every guarantee names its exact evidence class and explicitly lists what is not yet wired.
- **Law 7 (customer-cloud sovereign):** Push wakeup is disabled by default (`PushRelayPolicy::Disabled`). When enabled, zero business text, record identifiers, monetary amounts, entity names, or personal data leave the customer VPC.

## Law 5: Cell-served PWA and native upgrade path

Serving the mobile companion from the same cell origin that hosts Exact Studio provides three structural properties:

1. **Zero separate backend or identity silo:** Sessions reuse the cell's existing OIDC/JWKS principal verifier (`crates/norn-api/src/principal.rs`). Authorization, row visibility, and field markings are evaluated identically on desktop and mobile.
2. **Instant schema and UI parity without app-store gatekeeping:** Mobile views project from the cell's admitted typed IR and shared Exact/Forma screen definitions. Admitting a new domain pack, policy rule, or approval view updates mobile clients immediately with zero store review cycle.
3. **Contract-preserving native wrapper path:** If a deployment later requires OS-native capabilities (such as managed MDM distribution or background sync), a thin iOS/Android shell wraps the exact same cell HTTP API, WebAuthn/Passkey step-up ceremony, and `norn.wake/1` wakeup protocol without changing the backend contract.

## Law 7: Private-VPC transport profiles

No mobile capability requires routing traffic through a Norn-operated cloud service. Operators select one of three pluggable ingress profiles inside their own network boundary:

| Profile | Network path to cell | Public cell endpoint | Intended environment |
|---|---|---|---|
| `private-only` | Corporate VPN, AWS PrivateLink, or mesh VPN directly to a private VPC load balancer | None | Strict private networks where phones already carry enterprise VPN access |
| `zero-vpn-browser` | Customer-operated OIDC + Passkey identity-aware edge gateway forwarding signed JWTs into the private VPC cell | Customer-owned edge only | Distributed teams using standard mobile browsers without VPN clients |
| `sovereign-wireguard` | Customer-managed WireGuard gateway inside the VPC mapping peer keys to cell principals | WireGuard UDP peer only | Self-hosted operators wanting encrypted L3 tunnels with zero third-party access brokers |

Outbound push relay policy is controlled per cell via `PushRelayPolicy`:

- `Disabled` (default): Registration and wakeup dispatch are refused; zero outbound push egress occurs.
- `AllowlistedHosts(BTreeSet<String>)`: Only HTTPS endpoints on operator-approved relay hostnames (for example, a customer-run UnifiedPush relay or specific browser push hosts) are accepted.
- `AllowPublicHttps`: Any public HTTPS port-443 endpoint passing SSRF checks is accepted.

## Zero-payload Web Push wakeup contract

Third-party push relays (browser vendors or external relays) are untrusted transport hops. Under `norn.wake/1`, push messages carry only an opaque ping that tells the service worker to open an authenticated connection back to the customer VPC cell:

```json
{
  "schema_version": "norn.wake/1",
  "cell_id": "cell_vpc_primary",
  "wake_id": "wk_01960a1b2c3d",
  "event_kind": "approval_requested",
  "issued_at_ms": 1767225600000,
  "expires_at_ms": 1767225720000
}
```

Structural privacy and safety guarantees enforced in `crates/norn-api/src/companion/push.rs`:

- **Closed schema (`#[serde(deny_unknown_fields)]`):** Only the six fields above are accepted. `event_kind` is a closed enum (`approval_requested`, `alert_raised`, `briefing_ready`). `cell_id` and `wake_id` are structurally restricted to ASCII token characters (`[a-zA-Z0-9_-]`, 1..=64 bytes), and cell callers must mint opaque generated identifiers rather than domain record keys, titles, amounts, or actor names.
- **Wire-frame serialization audit:** `ZeroPayloadWakeup::to_zero_payload_json` and `assert_zero_payload_wire_frame` enforce the exact 6-key set, exact canonical JSON byte equality, and a hard 256-byte frame cap before any dispatch is prepared or sent.
- **SSRF and key validation:** `PushSubscriptionRegistration` rejects non-HTTPS schemes, credentials, fragments, non-443 ports, loopback/private/link-local/CGNAT/ULA/IPv4-mapped IPv6 addresses, single-label hosts, and `.internal`/`.local`/`.localhost`/`.arpa` suffixes. `keys.p256dh` must decode to a valid uncompressed 65-byte NIST P-256 curve point (`0x04 || X || Y`) and `keys.auth` must decode to 16 non-zero bytes.
- **Immediate revocation and suspension:** Subscriptions are bound to `(authenticated_actor_id, device_id, revocation_epoch, device_generation)`. Calling `revoke_device` removes the subscription and advances the device generation so in-flight dispatches fail `verify_dispatch_fresh` even if the same device re-registers. Calling `suspend_actor` advances the actor's epoch and immediately purges all active subscriptions.

## WebAuthn Level 2/3 step-up approval flow

Reading a proposal after a wakeup uses the authenticated session over the customer's ingress profile. Committing a step-up approval requires live cryptographic proof of user verification (`UP` + `UV`) from a registered passkey.

```mermaid
sequenceDiagram
  participant Cell as Customer VPC Cell
  participant Relay as Push Relay (Opt-in)
  participant PWA as Mobile PWA + Service Worker
  participant Auth as Platform Passkey (Biometric/PIN)

  Cell->>Cell: Proposal awaits human approval
  Cell->>Relay: ZeroPayloadWakeup (norn.wake/1, opaque wake_id only)
  Relay-->>PWA: Wake service worker (zero business payload)
  PWA->>Cell: Authenticated HTTPS read (disclosed proposal + proposal_digest)
  Cell-->>PWA: Disclosed fields under caller policy
  PWA->>Cell: Request StepUpChallenge (proposal_digest, action_id)
  Cell-->>PWA: Single-use 32-byte CSPRNG challenge + TTL (<= 300s)
  PWA->>Auth: navigator.credentials.get (userVerification: required)
  Auth-->>PWA: clientDataJSON + authenticatorData (UP=1, UV=1, signCount) + signature
  PWA->>Cell: Submit WebAuthnAssertion
  Cell->>Cell: Consume challenge, verify ES256/Ed25519 + origin + rpIdHash + UP/UV + signCount
  Cell->>Cell: Mint sealed VerifiedStepUpApproval + record auth_evidence_digest
  Cell-->>PWA: Approval receipt
```

Cryptographic checks enforced in `crates/norn-api/src/companion/webauthn.rs`:

1. **Challenge minting:** 32-byte CSPRNG nonce (`crate::actions::v2::entropy`), strict TTL in `1..=300_000` ms, bound to `(actor_id, proposal_digest, action_id, rp_id, expected_origin, issued_at_ms, expires_at_ms)`. Non-HTTPS origins are refused except `http://localhost` when `rp_id == "localhost"`, and the origin host must equal `rp_id` or be a dot-delimited subdomain of `rp_id`.
2. **Single-use consumption:** `ChallengeStore::verify_assertion` checks actor ownership first (preventing cross-actor challenge cancellation) and removes the challenge before verification completes so replays and repeated probes fail with `ChallengeUnknownOrConsumed`.
3. **Client data verification:** Duplicate-key rejection via verbatim JSON parsing (`norn_ir::canonical::parse_json_verbatim`) while allowing unknown WebAuthn extension fields, exact `type` match (`"webauthn.create"` for registration, `"webauthn.get"` for step-up), constant-time base64url `challenge` match, exact canonical `origin` match, and refusal when `crossOrigin == true`.
4. **Authenticator data and attested credential verification:** Minimum 37 bytes, constant-time `rpIdHash == SHA-256(rp_id)`, mandatory `UP` (`0x01`) and `UV` (`0x04`) flag bits. Passkey registration (`webauthn.create`) additionally requires `AT` (`0x40`), parses `attestedCredentialData` (16-byte AAGUID, 1..=1023-byte `credentialId` bound 1-to-1 via canonical base64url to `credential_id`, and canonical CBOR `COSE_Key` for ES256 or Ed25519 bound to the submitted public key), rejects trailing bytes unless `ED` (`0x80`) carries a valid bounded CBOR extension map, and verifies the proof signature over `authenticatorData || SHA-256(clientDataJSON)` with the attested key.
5. **Signature verification:** Real verification over `authenticatorData || SHA-256(clientDataJSON)` supporting ES256 (NIST P-256 ASN.1 DER and 64-byte IEEE P1363 raw) and EdDSA (Ed25519 strict verification).
6. **Anti-cloning counter:** When either the stored counter or received `signCount` is non-zero, `received > stored` is strictly required; equal or decreasing non-zero counters return `SignCountRollback` without advancing stored state.
7. **Sealed witness output:** Verification returns `VerifiedStepUpApproval` with private fields and no public constructor or `Deserialize` implementation. Downstream approval handlers accept `&VerifiedStepUpApproval` at compile time and persist `StepUpAuditEvidence` (`auth_evidence_digest`) on the approval receipt.

## Durable persistence, fork isolation, and restore boundary

Companion state (pinned `CompanionPolicy`, passkeys, lifetime actor enrollment markers, bounded pending and consumed challenges, bounded push subscriptions and device generations, and single-use action-scoped step-up approval grants) is stored as a canonical JSON envelope with a domain-separated SHA-256 checksum inside the cell-local SQLite system table `_norn_companion_state`.

- **Main-world only and fork isolation:** `HostStore::read_companion_envelope` and `HostStore::write_companion_envelope` enforce `World::Main` via `fork_isolation_core::main_world_only`, and writes additionally gate on `refuse_perform_in_fork()` and `write_tx` (`check_writable()`). `adopt_fork` scrubs `_norn_companion_state` inside the fork adoption transaction so forked cell databases never inherit parent passkeys or Web Push `p256dh`/`auth` secrets, and opening a forked `CellRuntime` fails closed as unconfigured.
- **Export-journal restore boundary:** `_norn_companion_state` is cell-local operational credential state stored in SQLite alongside the cell rather than replayed from the ledger export journal (`_norn_export_journal`). Raw SQLite file backups preserve `_norn_companion_state`; restoring a cell purely from an export journal starts with unconfigured companion state and requires re-pinning `CompanionPolicy` and re-enrolling passkeys and push subscriptions.

## Implementation status and Law 6 evidence

| Capability | Status | Evidence class | Notes |
|---|---|---|---|
| `VerifiedStepUpApproval` private-field sealing | Implemented | Structural (`compile_fail` doctest) | `crates/norn-api/src/companion/webauthn.rs` |
| Main-world fork isolation guard (`fork_isolation_core`) | Implemented | Checked Verus contract + sampled fork test | `crates/norn-cell/src/fork_isolation_core.rs`, `crates/norn-cell/src/store.rs`, `crates/norn-cell/src/fork.rs`, `crates/norn-cell/tests/fork_reopen.rs` |
| WebAuthn UP/UV flags (256 states) and `signCount` monotonicity (25 pairs) | Implemented | Exhaustive finite | `crates/norn-api/src/companion/tests.rs` |
| WebAuthn ES256 (DER + raw) and Ed25519 registration proof (`webauthn.create`), assertion verification (`webauthn.get`), purpose separation (`Registration` vs `StepUp`), replay, expiry, and tampering | Implemented | Sampled (Hegel properties + oracle/integration suites) | `crates/norn-api/src/companion/webauthn.rs`, `crates/norn-api/src/companion/tests.rs`, `crates/norn-api/src/companion/runtime_tests.rs`, `crates/norn-api/tests/companion.rs` |
| `ZeroPayloadWakeup` 6-field schema, canonical byte equality, size cap, and literal SSRF endpoint matrix | Implemented | Structural + exhaustive finite | `crates/norn-api/src/companion/push.rs` |
| Device revocation generation, bounded map caps, policy narrowing, and actor suspension invalidation | Implemented | Sampled (Hegel properties + oracle/integration suites) | `crates/norn-api/src/companion/push.rs`, `crates/norn-api/src/companion/tests.rs`, `crates/norn-api/src/companion/runtime_tests.rs` |
| Durable companion state in `_norn_companion_state` with SHA-256 envelope, fail-closed restore revalidation, and `World::Fork` scrubbing | Implemented | Sampled (restart, tamper, fork, and restore-revalidation oracles) | `crates/norn-api/src/companion/store.rs`, `crates/norn-cell/src/store.rs`, `crates/norn-cell/src/fork.rs`; export-journal restore does not carry `_norn_companion_state` |
| Cell HTTP companion routes with `CellScope::admit`, human-user actors, pinned `CompanionPolicy`, single-use action-scoped step-up tokens, exact `404`/`405` routing, and `deny_unknown_fields` bodies | Implemented | Sampled (runtime dispatch oracles) | `crates/norn-api/src/companion/routes.rs`, `crates/norn-api/src/runtime.rs`, `crates/norn-api/src/route_table.rs`, `verification/engine/contracts.toml` |
| DNS-pinned HTTPS push relay with one public-IP resolution, proxy disabled, `issued_at_ms`/`expires_at_ms` window checks, 4 KiB response bound, canonical wakeup body, default `PushRelayPolicy::Disabled` | Implemented | Sampled (pin/refusal oracle) | `crates/norn-api/src/companion/relay.rs`, `crates/norn-api/src/net.rs`; RFC 8291 payload encryption is not implemented; live relay delivery against a public push host is not sampled here |
| PWA service worker, RFC 8291 push client, optional native shell | Planned | Unknown | Not yet in this repository |
