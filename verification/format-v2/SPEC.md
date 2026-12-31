# Norn Canonical Format vNext Specification (`norn.commit/2`)

This specification defines the canonical, storage-layout-independent commit, receipt, logical state snapshot, epoch header/transition, semantic migration, and cell-split format implemented in `crates/norn-ir/src/{qualified_ref,logical_effect,epoch,page}.rs` and independently verified by `verification/format-v2/verify_export.py`.

## 1. Canonical JSON Encoding, Exact Decimals & Hashing

All cryptographic commitments use `SHA-256` over a domain-separated byte stream:

```text
commitment(domain, value) = lower_hex(SHA-256(domain || canonical_json(value)))
```

Canonical JSON (`Norn1`) rules:
1. UTF-8 encoded without BOM.
2. Strings and object keys are Unicode NFC-normalized. All state keys and identifiers (`objectType`, `key`, `property`, `lifecycle`, `transition`, `linkId`, `markingId`, `claimId`, `mode`, `poolId`, `unit`, `timerId`, `actionId`, `intentId`, `connectorId`, `permanentId`, `version`, `receiptId`, and nested `RuntimeObject` keys/strings) are normalized to **NFC** prior to indexing, deduplication, sorting, and hashing identically in Rust and Python.
3. Object keys are strictly unique (duplicate keys are rejected) and sorted lexicographically by UTF-8 byte order.
4. No insignificant whitespace (separators are `,` and `:`).
5. Numbers are exact base-10 decimals with no leading zeros (except `0`), no trailing fractional zeros, no scientific notation, and `-0` normalized to `0`. IEEE-754 floats, `NaN`, and `Infinity` are rejected.
6. Minimal JSON string escaping (`\"`, `\\`, `\b`, `\f`, `\n`, `\r`, `\t`, and `\u00XX` for remaining control characters `< 0x20`).

### 1.1 Exact Decimal Bounds & Addition Parity (`norn_ir::Decimal` / `rust_decimal` 1.43.0)

All quantity values (`LogicalQuantityDelta.delta`, `LogicalStateQuantityEntry.amount`) and numeric leaves in `RuntimeValue` (`facts`, `SemanticChangeOp::AddField.defaultValue`, `decisionInput`) are encoded as **JSON numbers** (strings for `delta` and IEEE floats anywhere are strictly rejected) and obey exact `norn_ir::Decimal` bounds:
- Signed 96-bit mantissa: `|mantissa| <= 2^96 - 1` (`79228162514264337593543950335`).
- Scale: `0 <= scale <= 28`.
- **Exact addition (`norn_ir::Decimal::checked_add` parity):** compute the exact widened integer sum at `target_scale = max(scale(left), scale(right))` and accept if and only if `target_scale <= 28` and the **resulting sum's scaled integer mantissa** fits in `[-(2^96 - 1), 2^96 - 1]`. For example:
  - `8 + (-0.1234567890123456789012345678) = 7.8765432109876543210987654322` (accepted).
  - `7922816252 + (-0.6000000000000000001) = 7922816251.3999999999999999999` (accepted).
  - `7922816251426433759354395033.5 + 0.5` overflows scale `1` (rejected identically in Rust and Python).
- All `u64` integer fields (`epoch`, `generation`, `commitSeq`, `fromEpoch`, `toEpoch`, `cutoverCommitSeq`) satisfy `0 <= v <= 2^64 - 1`.
- All `*AtUtc` timestamp fields (`openedAtUtc`, `recordedAtUtc`, `appliedAtUtc`, `transitionedAtUtc`, `forwardedAtUtc`, and non-null `dueAtUtc`) MUST match RFC 3339 UTC format `^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?Z$` with valid calendar date and clock time.
- Required nullable fields MUST be present as explicit JSON keys (`null` when absent); omitting any required nullable key is rejected identically in Rust (`required_nullable`) and Python.

### 1.2 Domain Separation Tags

Every tag ends with a literal NUL byte (`\x00`):

| Purpose | Tag Bytes |
|---|---|
| Qualified fact reference | `b"norn.fact_ref/2\0"` |
| Logical effect record | `b"norn.logical_effect/2\0"` |
| Commit envelope (`norn.commit/2`) | `b"norn.commit_envelope/2\0"` |
| Receipt core digest (committed in `CommitEnvelopeV2.receiptDigest`) | `b"norn.receipt/2\0"` |
| Receipt full envelope (`receiptHash`, includes `commitHash`) | `b"norn.receipt_envelope/2\0"` |
| Epoch header (`genesisHash` derivation) | `b"norn.epoch_header/2\0"` |
| Epoch transition preimage | `b"norn.epoch_transition/2\0"` |
| Migration / CoW semantic changeset | `b"norn.migration/2\0"` |
| Split forwarding preimage | `b"norn.split_forward/2\0"` |
| Definition content hash | `b"norn.definition_content/2\0"` |
| Logical state root | `b"norn.state_root/2\0"` |
| Decision input digest | `b"norn.decision_input/2\0"` |
| Legacy `v14` commit envelope | `b"norn.legacy_commit/14\0"` |
| Next epoch `v16` commit envelope | `b"norn.commit_envelope/3-next\0"` |

## 2. Cell Identity, Single-Writer Rule & `QualifiedFactRef` Normalization

### 2.1 `CellId`

`CellId` is a non-empty canonical ASCII string (`1..=128` bytes):
- Allowed characters: `a-z`, `0-9`, and internal separators `.`, `_`, `:`, `-`.
- First and last byte must be `a-z` or `0-9`.
- **All-zero fallback rejection:** any identifier whose alphanumeric bytes are all `'0'` (such as `"0"`, `"0000"`, `"00000000000000000000000000000000"`, or `"00000000-0000-0000-0000-000000000000"`) is rejected.

### 2.2 `QualifiedFactRef` vs `NormalizedFactRef` & Single-Writer Exclusivity

```json
{
  "ownerCell": "cell-alpha",
  "objectType": "retail.Order",
  "key": "ord-100"
}
```

- `QualifiedFactRef`: `ownerCell` is optional on the wire for local references (omitted when local).
- `NormalizedFactRef`: `ownerCell` is **mandatory** on the wire (used in `SplitForwardingRecord.preservedOriginRef`, `LogicalStateSnapshot`, and all hashed preimages).
- `generation` is **never** present in a fact reference; `generation` lives strictly in commit/receipt headers.
- **Pre-hash normalization:** before computing any digest (`effectDigest`, `coreDigest`, `receiptHash`, `stateRoot`, or `factRefHash`), every `QualifiedFactRef` with absent `ownerCell` is normalized to `NormalizedFactRef` with `ownerCell = recording_cell`, and `objectType`/`key` are normalized to NFC.
- **Single-writer / owner-cell exclusivity:** every state mutation (`facts`, `quantityDeltas`, `markings`, `consumedClaims`, `timers`, `outboxIntents`, and `links[*].from`) recorded on `recording_cell` MUST satisfy `ownerCell == recording_cell`. Only `links[*].to` may point to a foreign `ownerCell`. Rust enforces this unconditionally inside `LogicalEffectRecord::normalize_for_cell`, `LogicalEffectRecord::commitment_hex`, `NormalizedLogicalEffectRecord::canonical_hash_for_cell`, and `LogicalStateSnapshot::apply_normalized_effect`.

## 3. Logical Effect, Tuple-Keyed State Snapshot & Envelopes (`norn.commit/2`)

### 3.1 `LogicalEffectRecord`

Commits **only** to typed logical state transitions. Every key is mandatory (arrays are `[]` when empty) and unknown keys are strictly rejected (`deny_unknown_fields`). `ddlSql`, `ddlHash`, `world`, `lineage`, `ddl_sql`, and `ddl_hash` are **forbidden** at every nesting level (including `facts[*].property`, `facts[*].lifecycle`, `facts[*].values`, `facts[*].value`, `markings[*].property`, `quantityDeltas[*].property`, `outboxIntents[*].intentId`, `definitions[*].permanentId`, `receipts[*].receiptId`, `ReceiptEnvelopeV2.receiptId`, `CanonicalDefinitionPreimage`, and `SemanticChangeOp::AddField.defaultValue`).

Required keys (`camelCase`):
- `facts`: array of `{ op, target, property, value, values, lifecycle, transition }`. Every key is mandatory on the wire (nullable keys must be explicit `null` when unused) with strict per-`op` null / non-null rules:
  - `op = "create"`: `values` MUST be a non-null JSON object (`RuntimeObject`); `property`, `value`, `lifecycle`, and `transition` MUST all be `null`.
  - `op = "set"`: `property` MUST be a non-empty string (not in `FORBIDDEN_STORAGE_KEYS`) and `value` MUST be a non-null `RuntimeValue`; `values`, `lifecycle`, and `transition` MUST all be `null`.
  - `op = "delete"`: `property`, `value`, `values`, `lifecycle`, and `transition` MUST all be `null`.
  - `op = "transition"`: `lifecycle` MUST be a non-empty string (not in `FORBIDDEN_STORAGE_KEYS`) and `transition` MUST be a non-empty string; `property`, `value`, and `values` MUST all be `null`.
- `links`: array of `{ op, linkId, from, to }` where `op` is `"create" | "delete"`, `from.ownerCell == recording_cell`, and `to` may reference a foreign `ownerCell`.
- `markings`: array of `{ op, target, property, markingId }` where `op` is `"apply" | "revoke"` and `property` is `string | null` (forbidden storage keys rejected).
- `consumedClaims`: array of `{ target, claimId, mode }`.
- `quantityDeltas`: array of `{ target, poolId, property, delta, unit }` (`property` rejects forbidden storage keys; `delta` is an exact JSON number, never a string; `unit` is `string | null` and preserved in the state root identity tuple).
- `timers`: array of `{ op, timerId, target, dueAtUtc, actionId }` where `op` is `"schedule" | "cancel" | "fire"` (`schedule` requires non-null RFC 3339 UTC `dueAtUtc`; `cancel` and `fire` accept RFC 3339 UTC `string | null`).
- `outboxIntents`: array of `{ intentId, target, connectorId, payloadDigest }` (`intentId` rejects forbidden storage keys; `payloadDigest` is 64-hex).
- `definitions`: array of `{ permanentId, kind, version, definitionContentHash, modelHash }` where `permanentId` rejects forbidden storage keys and `kind` MUST be one of the 18 exact `ArtifactKind` wire values:
  `"entity"`, `"relation"`, `"action"`, `"rule"`, `"connector"`, `"widget"`, `"customization"`, `"setting"`, `"business_pack"`, `"policy"`, `"derived"`, `"source_schema"`, `"mapping"`, `"law"`, `"defined_concept"`, `"labels"`, `"model"`, `"membership"`.
- `receipts`: array of `{ receiptId, receiptDigest, actionId }` (`receiptId` rejects forbidden storage keys; no duplicate `receiptId`; every cited receipt must resolve to an exported `ReceiptEnvelopeV2` from a strictly earlier `commitSeq` with matching `receiptHash` and `actionId`).

### 3.2 Syntax-, Alias-, and File-Layout-Free Definition Hashing

`CanonicalDefinitionPreimage` contains only `{ kind, permanentId, semanticIr }` (`kind` validated against the 18 `ArtifactKind` wire values; `permanentId` rejects forbidden storage keys). Filenames, directory layouts, line/column spans, comments, display aliases, and frontend tags (`.ts` vs `.norn`) are excluded from `definitionContentHash` and `modelHash`.

*Scope note (Stage 0 vs Stage 2 `9D`):* Gate 2's 1-vs-6 file extraction test in `test_verify_export.py` exercises `CanonicalDefinitionPreimage` and `definition_content_hash` over a standalone reference grammar; production TypeScript and `.norn` frontend lowering/extraction is wired in Stage 2 (`9D`).

### 3.3 Collision-Free Tuple-Keyed `LogicalStateSnapshot` & `compute_state_root()`

`LogicalStateSnapshot` NEVER joins tuple keys with unescaped delimiter characters (such as `|`). Every multi-component collection is serialized as a **canonically sorted JSON array of structured entries**, ordered lexicographically by its NFC-normalized Rust/Python tuple key (with `None < Some(s)` and UTF-8 / codepoint string comparison):

| Field | Wire Type | Sort / Identity Tuple |
|---|---|---|
| `facts` | `[{ target, values }]` | `(target.ownerCell, target.objectType, target.key)` |
| `links` | `[{ linkId, from, to }]` | `(linkId, from.*, to.*)` |
| `markings` | `[{ target, property, markingId }]` | `(target.*, property_opt, markingId)` |
| `consumedClaims` | `[{ target, claimId, mode }]` | `(target.*, claimId)` |
| `quantities` | `[{ target, poolId, property, unit, amount }]` | `(target.*, poolId, property, unit_opt)` |
| `timers` | `[{ target, timerId, dueAtUtc, actionId }]` | `(target.*, timerId)` |
| `outboxIntents` | `{ <intentId>: { target, connectorId, payloadDigest } }` | single NFC key `intentId` |
| `definitions` | `{ <permanentId>: { kind, version, definitionContentHash, modelHash } }` | single NFC key `permanentId` |
| `receipts` | `{ <receiptId>: { receiptDigest, actionId } }` | single NFC key `receiptId` |

```text
stateRoot = commitment(b"norn.state_root/2\0", LogicalStateSnapshot)
```

### 3.4 `CommitEnvelopeV2`, Bijective `ReceiptEnvelopeV2` & `MigrationRecord` Binding

#### Legacy `v14` Commit Envelope (`norn.commit/1`)

For auditing frozen historical `v14` epochs prior to the `v14 -> v15` transition, legacy commit envelopes contain exact 10 required keys (`camelCase`, `deny_unknown_fields`) hashed under `DOMAIN_LEGACY_COMMIT_V14 = b"norn.legacy_commit/14\0"`:
- `format`: `"norn.commit/1"`
- `cellId`: `CellId`
- `epoch`: `u64`
- `commitSeq`: strictly contiguous `u64`
- `prevCommitHash`: 64-hex digest (`header.genesisHash` for commit 1)
- `modelHash`: 64-hex digest (fixed within a legacy `v14` epoch; inline model transitions are unsupported)
- `effectDigest`: `commitment(DOMAIN_LOGICAL_EFFECT, normalize(effect, cellId))`
- `stateRoot`: `commitment(DOMAIN_STATE_ROOT, logical_state_after_commit)`
- `decisionInputDigest`: `hex64 | null`
- `recordedAtUtc`: UTC RFC 3339 timestamp

#### `CommitEnvelopeV2` (`norn.commit/2` and `norn.commit/3-next`)

Required keys (`camelCase`, `deny_unknown_fields`):
- `format`: `"norn.commit/2"` (hashed under `DOMAIN_COMMIT_ENVELOPE_V2`) or `"norn.commit/3-next"` (hashed under `DOMAIN_COMMIT_ENVELOPE_NEXT`); unknown format strings are rejected by `CommitEnvelopeV2::commit_hash()` and `validate_and_hash_commit_envelope()`
- `cellId`: `CellId`
- `epoch`: `u64`
- `generation`: `u64` (header-only; never placed in fact references)
- `commitSeq`: strictly contiguous `u64`
- `prevCommitHash`: 64-hex digest (`epoch.genesisHash` for the first commit in an epoch)
- `modelHash`: 64-hex digest
- `effectDigest`: `commitment(DOMAIN_LOGICAL_EFFECT, normalize(effect, cellId))`
- `stateRoot`: `commitment(DOMAIN_STATE_ROOT, logical_state_after_commit)`
- `receiptDigest`: `hex64 | null` — `commitment(DOMAIN_RECEIPT_V2, NormalizedReceiptCore)` when emitting a receipt; `null` iff no receipt is emitted
- `migrationDigest`: `hex64 | null` — `commitment(DOMAIN_MIGRATION, MigrationRecord)` on any commit transitioning `modelHash` or applying a semantic migration; `null` iff no migration applies
- `changeId`: `string | null` (stable semantic Change ID persisting across amends/re-checks)
- `intentDigest`: `hex64 | null`
- `authorityDigest`: `hex64 | null`
- `traceDigest`: `hex64 | null` (out-of-band Agent Traces)
- `decisionInputDigest`: `hex64 | null` (`commitment(DOMAIN_DECISION_INPUT, decisionInput)` when `decisionInput` is present)
- `recordedAtUtc`: UTC RFC 3339 timestamp

#### `ReceiptEnvelopeV2` & Two-Layer Receipt Digests

Required keys (`camelCase`, `deny_unknown_fields`):
- `format`: `"norn.commit/2"` (or `"norn.commit/3-next"`)
- `receiptId`: non-empty string (unique per epoch)
- `cellId`: `CellId`
- `epoch`: `u64`
- `generation`: `u64`
- `commitSeq`: `u64`
- `commitHash`: 64-hex commit hash of commit `commitSeq`
- `actionId`: non-empty string
- `subject`: `QualifiedFactRef` (normalized to `NormalizedFactRef` using `cellId` before hashing)
- `modelHash`: 64-hex digest
- `effectDigest`: 64-hex digest
- `changeId`: `string | null`
- `intentDigest`: `hex64 | null`
- `authorityDigest`: `hex64 | null`
- `traceDigest`: `hex64 | null`
- `recordedAtUtc`: UTC RFC 3339 timestamp

Two distinct domain-separated digests bind receipts without circularity:
1. **`coreDigest`** (`NormalizedReceiptCore`, hashed under `DOMAIN_RECEIPT_V2 = b"norn.receipt/2\0"`): includes ALL 15 fields above **except `commitHash`**, with `subject` normalized to `NormalizedFactRef` and string fields NFC-normalized. Committed inside `CommitEnvelopeV2.receiptDigest` before `commitHash` is computed.
2. **`receiptHash`** (`NormalizedReceiptEnvelopeV2`, hashed under `DOMAIN_RECEIPT_ENVELOPE_V2 = b"norn.receipt_envelope/2\0"`): includes ALL 16 fields **including `commitHash`**. Used as the external receipt identifier and cited in subsequent commits' `LogicalEffectRecord.receipts[*].receiptDigest`.

Receipts are bound **bijectively 1:1** to commit envelopes (`receiptDigest`), and every shared header field (`format`, `cellId`, `epoch`, `generation`, `modelHash`, `effectDigest`, `changeId`, `intentDigest`, `authorityDigest`, `traceDigest`, `recordedAtUtc`, `commitHash`) must match the commit at `commitSeq`.

#### `MigrationRecord` & Unified `SemanticChangeOp` (MigrationIR + CoW Semantic Changesets)

Required keys (`camelCase`, `deny_unknown_fields`):
- `format`: `"norn.commit/2"` (or `"norn.commit/3-next"`)
- `migrationId`: non-empty string (unique per epoch)
- `changeId`: `string | null`
- `cellId`: `CellId`
- `epoch`: `u64`
- `fromModelHash`: 64-hex digest (must match pre-commit `modelHash`)
- `toModelHash`: 64-hex digest (must match post-commit `modelHash`)
- `operations`: non-empty array of tagged `SemanticChangeOp` objects
- `preStateRoot`: 64-hex digest (must match state root immediately before commit)
- `postStateRoot`: 64-hex digest (must match state root immediately after commit)
- `appliedAtUtc`: UTC RFC 3339 timestamp

Exact wire shapes for all 6 `SemanticChangeOp` variants (exact key sets; extra keys including explicit `null` for fields of other variants are rejected identically in Rust and Python):
1. `{"op": "add_field", "objectType": <str>, "propertyId": <str>, "propertyType": <str>, "defaultValue": <RuntimeValue | null>}` (`defaultValue` is recursively validated for exact `Decimal` bounds and forbidden storage keys)
2. `{"op": "rename_field", "objectType": <str>, "propertyId": <str>, "oldName": <str>, "newName": <str>}`
3. `{"op": "change_encoding", "objectType": <str>, "propertyId": <str>, "fromEncoding": <str>, "toEncoding": <str>}`
4. `{"op": "tighten_law", "lawId": <str>}`
5. `{"op": "add_action", "actionId": <str>}`
6. `{"op": "deprecate_field", "objectType": <str>, "propertyId": <str>}`

`migrationHash = commitment(DOMAIN_MIGRATION, MigrationRecord)` is bound **bijectively 1:1** to `CommitEnvelopeV2.migrationDigest` (together with `fromModelHash`, `toModelHash`, `preStateRoot`, and `postStateRoot`), so deleting, inventing, or modifying any field of a migration (even after recomputing `migrationHash`) deterministically fails verification.

## 4. `EpochHeader` Derivation, Signatures, Evaluators, Splits & External Anchoring

### 4.1 `EpochHeader`, `EvaluatorArtifactPin` & Deterministic `genesisHash`

`EpochHeader` required keys (`camelCase`, `deny_unknown_fields`):
- `epoch`: `u64`
- `format`: non-empty format tag (`"norn.commit/1"`, `"norn.commit/2"`, or `"norn.commit/3-next"`)
- `cellId`: `CellId`
- `prevEpochChainRoot`: `hex64 | null`
- `evaluatorPin`: `EvaluatorArtifactPin` object with exact 6 required keys:
  - `evaluatorSha256`: 64-hex SHA-256 of the archived evaluator artifact bytes
  - `abiVersion`: non-empty string
  - `codecVersion`: non-empty string
  - `tzdbVersion`: non-empty string
  - `modelHash`: 64-hex initial model hash for this epoch (must match `commits[0].envelope.modelHash`)
  - `policyHash`: 64-hex policy bundle hash
- `openedAtUtc`: UTC RFC 3339 timestamp
- `genesisHash`: 64-hex digest derived deterministically from the 6-field `EpochHeaderPreimage`:

```text
genesisHash = commitment(
  b"norn.epoch_header/2\0",
  { epoch, format, cellId, prevEpochChainRoot, evaluatorPin, openedAtUtc }
)
```

`commits[0].envelope.prevCommitHash` MUST equal `header.genesisHash`, binding every commit in the epoch to the full `EpochHeader` and `EvaluatorArtifactPin`.

### 4.2 Fail-Closed Signatures & Chain-Head Trust Boundary

- **Signature object (`RecordSignature`):** exact 3 required keys (`camelCase`, `deny_unknown_fields`):
  - `algorithm`: non-empty string (production: `"ed25519"`)
  - `keyId`: non-empty signing key identifier
  - `signatureHex`: lower-hex encoded signature bytes
- **Signature coverage:** signatures on `EpochTransitionRecord` and `SplitForwardingRecord` sign the **raw 32-byte commitment digest** (`bytes.fromhex(commitment_hex)`) of the unsigned preimage (`DOMAIN_EPOCH_TRANSITION` / `DOMAIN_SPLIT_FORWARD`).
- **Fail-closed verification:** offline stdlib verifiers require a pluggable `signature_verifier(digest_bytes, signature_obj) -> bool` callback and reject `None`, missing signatures, unknown keys, wrong algorithms, or tampered preimages.
- **Chain-head finality & tail-truncation protection:** A self-contained export verifies internal hash chaining, state roots, receipts, migrations, transitions, and split transfers, but cannot by itself prove that no suffix commits were omitted. Chain-head finality and tail-truncation protection are provided by pinning the verified `chainRoot` against a trusted external anchor (`Wave 9-Anchor`).

### 4.3 `EvaluatorArtifactPin` & Offline Audit Protocol

Offline audit (`audit_epoch_offline`) executes the following deterministic steps:
1. Run `verify_single_epoch(epoch_export, initial_state)` first (rejecting any invalid header, `genesisHash`, hash chain, state root, receipt, migration, or `decisionInputDigest`).
2. Look up `pinned_sha256 = header.evaluatorPin.evaluatorSha256` in `archived_evaluators`:
   - If absent, return `{"status": "unavailable", "reason": "missing_archived_evaluator", "evaluatorSha256": pinned_sha256}` (NEVER silent pass).
   - If `SHA-256(archived_bytes) != pinned_sha256`, return `{"status": "unavailable", "reason": "evaluator_digest_mismatch", "evaluatorSha256": pinned_sha256}`.
3. For each commit in `epoch_export.commits`:
   - Verify `decisionInput` is present and `decision_input_digest_hex(decisionInput) == envelope.decisionInputDigest`.
   - Execute the archived evaluator over `(archived_bytes, header, decisionInput)` and normalize/hash the replayed effect (`effect_digest_hex(replayed_effect, cellId)`). If execution, arithmetic (`decimal.DecimalException` / `ArithmeticError`), or effect validation fails, return `{"status": "unavailable", "reason": "evaluator_execution_failed", "evaluatorSha256": pinned_sha256}`.
   - Compare `expectedEffectDigest` with `observedEffectDigest = envelope.effectDigest`. If they differ, immediately return:
     `{"status": "mismatch", "commitSeq": envelope.commitSeq, "expectedEffectDigest": expected, "observedEffectDigest": observed}`.
4. If all commits match, return `{"status": "verified", "checkedCommits": N, "evaluatorSha256": pinned_sha256}`.

`AuditUnavailableReason` enum (exact 1:1 parity between Rust and Python):
`missing_archived_evaluator`, `evaluator_digest_mismatch`, `unsupported_abi_version`, `unsupported_codec_version`, `evaluator_execution_failed`.

*Scope note (Stage 0 vs Stage 2 `9D`):* Gate 4's rule-spec interpreter in `verify_export.py` is a deterministic reference fixture validating evaluator pinning, digest verification, `orderAction` checks, and offline replay mechanics; production archived evaluator bytecode execution is wired in Stage 2 (`9D`).

### 4.4 `EpochTransitionRecord` (`v14 -> v15 -> v16`), `chainRoot` & Mandatory Signed Checkpoints

- **`chainRoot`:** the verified `commitHash` of an epoch's final commit (`commits[-1]`). Declared `epoch.chainRoot` MUST equal the recomputed final `commitHash`, and anchors the transition into `EpochTransitionRecord.oldChainRoot` and the next epoch's `EpochHeader.prevEpochChainRoot`.

`EpochTransitionRecord` required keys (`camelCase`, `deny_unknown_fields`):
- `format`: `"norn.commit/2"` or `"norn.commit/3-next"` (unknown format tags are rejected)
- `cellId`: `CellId`
- `fromEpoch`: `u64`
- `toEpoch`: `u64` (MUST equal `fromEpoch + 1`)
- `oldFormat`: `"norn.commit/1"`, `"norn.commit/2"`, or `"norn.commit/3-next"`
- `newFormat`: `"norn.commit/2"` or `"norn.commit/3-next"`
- `oldChainRoot`: 64-hex `chainRoot` of `fromEpoch`
- `newEpochGenesis`: 64-hex `genesisHash` of `toEpoch`
- `logicalStateRoot`: 64-hex `logicalStateRoot` at the end of `fromEpoch`
- `checkpointStateRoot`: `hex64 | null` (when non-null, MUST equal `logicalStateRoot` and anchors truncated cold-history replay)
- `newEvaluatorPin`: `EvaluatorArtifactPin` of `toEpoch`
- `transitionedAtUtc`: UTC RFC 3339 timestamp
- `signature`: `RecordSignature` signing the 32-byte `commitment(DOMAIN_EPOCH_TRANSITION, preimage)` (all 12 fields above excluding `signature`)

**Transition link rules** between `epochs[i]` and `epochs[i + 1]`:
- `transition.cellId == epochs[i].header.cellId == epochs[i + 1].header.cellId`
- `transition.fromEpoch == epochs[i].header.epoch` and `transition.toEpoch == epochs[i + 1].header.epoch`
- `transition.oldFormat == epochs[i].header.format` and `transition.newFormat == epochs[i + 1].header.format`
- `transition.oldChainRoot == epochs[i].chainRoot == epochs[i + 1].header.prevEpochChainRoot`
- `transition.newEpochGenesis == epochs[i + 1].header.genesisHash`
- `transition.logicalStateRoot == epochs[i].logicalStateRoot`
- `transition.newEvaluatorPin == epochs[i + 1].header.evaluatorPin`
- If `transition.checkpointStateRoot` is non-null, it must equal `epochs[i].logicalStateRoot` and the initial state root passed into `epochs[i + 1]`.

**Unified original-genesis vs mandatory signed checkpoint rule:**
Any epoch starting a bundle (`epochs[0]` in `verify_multi_epoch_bundle`, and BOTH `originCell` and `targetCell` in `verify_split_bundle`) is an original genesis iff `prevEpochChainRoot == null`, `commits[0].envelope.commitSeq == 1`, and (`header.epoch == 0` OR (`header.epoch == 14` and `header.format == "norn.commit/1"`)). Any non-genesis / truncated epoch MUST supply a verified signed `checkpointTransition` (with non-null `checkpointStateRoot` matching `compute_state_root(initialCheckpointState)`, `cellId`, `toEpoch`, `newFormat`, `oldChainRoot == prevEpochChainRoot`, `newEpochGenesis == genesisHash`, and `newEvaluatorPin == evaluatorPin`).

### 4.5 `SplitForwardingRecord` & Full Cross-Cell State Transfer

`SplitForwardingRecord` required keys (`camelCase`, `deny_unknown_fields`):
- `format`: `"norn.commit/2"` (or `"norn.commit/3-next"`)
- `splitId`: non-empty string
- `epoch`: `u64` (MUST match `originCell.header.epoch`)
- `fromCell`: `CellId` (MUST match `originCell.header.cellId`)
- `toCell`: `CellId` (MUST match `targetCell.header.cellId` and differ from `fromCell`)
- `objectType`: non-empty string
- `key`: non-empty string
- `cutoverCommitSeq`: `u64` (MUST exist in `originCell`'s verified commit chain)
- `cutoverCommitHash`: 64-hex digest (MUST equal `originCell`'s commit hash at `cutoverCommitSeq`)
- `preservedOriginRef`: `NormalizedFactRef` with explicit mandatory `ownerCell == fromCell`, `objectType`, and `key`
- `forwardedAtUtc`: UTC RFC 3339 timestamp
- `signature`: `RecordSignature` signing the 32-byte `commitment(DOMAIN_SPLIT_FORWARD, preimage)` (all 11 fields above excluding `signature`)

Split verification invariants:
- Both `originCell` and `targetCell` enforce the unified genesis / mandatory signed checkpoint rule (§4.4), using optional split-bundle checkpoint keys `originCheckpointTransition`, `originInitialCheckpointState`, `targetCheckpointTransition`, and `targetInitialCheckpointState` whenever the corresponding cell does not begin at original genesis.
- **No pre-existing moved object in target checkpoint:** `targetCell`'s initial/checkpoint state MUST NOT already contain any state entry (facts, markings, quantities, consumed claims, timers, outgoing links, or outbox intents) for any moved object before its import `create`.
- **No post-cutover dual ownership:** `originCell` MUST NOT mutate the moved object at any `commitSeq > cutoverCommitSeq` (and single-writer exclusivity forbids mutating `ownerCell == toCell` on `originCell`).
- **Full object-state transfer with canonical JSON byte equality:** `targetCell` MUST NOT touch the moved object across ANY op kind before its import `create`, and the moved object's **entire** state bundle at import (`facts`, `markings`, `quantities`, `consumedClaims`, `timers`, and outgoing `links`) MUST equal `originCell`'s cutover bundle under `canonical_json_bytes(...)` equality (preventing type-coercion bugs like `true == 1`).
- **Raw historical receipt immutability:** pre-split and post-split raw original receipt JSON strings must be byte-for-byte identical with unique, complete `receiptId` coverage over `originCell`.

## 5. `PageRoot` (`ScreenIR v1`) Schema

`crates/norn-ir/src/page.rs` defines the typed `PageRoot` (`ScreenIR v1`) schema (`version == "1"`, `id`, `title`, `source`, `definition`, `nodes`, `actions`, `groups`, `theme_hint`, plus `page_root_schema()`), ready to be wired into `ArtifactKind` alongside Ring-1 Studio rendering.
