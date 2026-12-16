# Registry reference

[`core/src/evidence.ts`](#coresrcevidencets) · [`core/src/identity.ts`](#coresrcidentityts) · [`packs/canon/records.ts`](#packscanonrecordsts) · [`packs/cloud/actions.ts`](#packscloudactionsts) · [`packs/cloud/cloud.ts`](#packscloudcloudts) · [`packs/data/data.ts`](#packsdatadatats) · [`packs/ml/ml.ts`](#packsmlmlts) · [`packs/place/place.ts`](#packsplaceplacets) · [`packs/sources/agreement.ts`](#packssourcesagreementts) · [`packs/time/calendars.ts`](#packstimecalendarsts) · [`packs/tracking/tracking.ts`](#packstrackingtrackingts) · [`studio/record-page.ts`](#studiorecord-pagets)

## [core/src/evidence.ts](core/src/evidence.ts)

### `SourceDocument`

Where a document came from and how it was read: the bytes (URI and
SHA-256), their media type, and the extractor at its version. This is scan
provenance, not what the document says; a renderer shows it with the
evidence and in technical views, not among the document's facts.

## [core/src/identity.ts](core/src/identity.ts)

Core identity and party closure definitions referenced by
`identity.BusinessUnit.entity.json` and `party.Brand.entity.json`.

## [packs/canon/records.ts](packs/canon/records.ts)

### `ISO_4217`

The ISO 4217 codes a canon currency admits: SIX list one (the active codes, published 2026-09-17),
less XTS (testing) and XXX (no currency). Every canon currency enum is this list, and every pack
declares its source currency fields with [`ISO_4217_CODE_SET`](#iso_4217_code_set), so a real source's EGP or EUR
maps like USD. The three-systems test holds the two lists and every use equal.

### `ISO_4217_CODE_SET`

[`ISO_4217`](#iso_4217) as a source code set's values (`codeSets: [{ ..., values: ISO_4217_CODE_SET }]`).

## [packs/cloud/actions.ts](packs/cloud/actions.ts)

### `MAX_ORG_CELLS`

The largest quota; with `cloud.cell.request`'s one-row scope read it stays within the profile's 1000-record slice cap.

### `CELL_ZERO_ORG`

Cell Zero's own organization. No tenant cell is ever requested in its scope:
the reconciler must never provision, drain or delete the control plane itself.

### `HeldCells`

The cells holding a quota slot of the input's `org_id` (every state but `deleted`), in one fenced read.

### `CreateOrganization`

Create an organization: `active`, with no cells; the quota is the caller's, within bounds.

### `SetOrganizationQuota`

Change an organization's cell quota. The new quota is checked against the
cells holding a slot in the same fenced read `cloud.cell.request` uses, so
it can never drop below outstanding claims, however stale `active_cells` is.

### `RecountOrganizationCells`

Record how many cells hold a quota slot. The caller states the count; the
kernel counts the stored cells itself and refuses any other number.

### `CloseOrganization`

Close an organization. Refused while any cell still holds a quota slot,
counted in the same fenced read `cloud.cell.request` uses (the `close` guard
on the stored `active_cells` alone could be stale).

### `RequestCell`

Request a cell for an active organization with a free quota slot; it starts
`requested`. One live (not `deleted`) cell per `(org_id, environment_id)`
router scope, counted in the same fenced read; Cell Zero's own organization
is reserved.

### `BeginProvisioning`

Reconciler: start (or retry) provisioning a requested or failed cell of an active organization.

### `MarkCellActive`

Reconciler: Rivet hosts the cell of an active organization; record its actor id.

### `BeginCompensation`

Reconciler: claim a provisioning cell whose organization is no longer active,
before destroying anything. Once this commits `mark_active` is refused (it
leaves `provisioning` only); the reconciler then destroys the actor and
records the cell failed with `finish_compensation`.

### `MarkCellFailed`

Reconciler: provisioning was refused; record the fixed reason. Legal from `provisioning` only.

### `FinishCompensation`

Reconciler: compensation destroyed the actor; the only exit from `compensating` (to `failed`).

### `RecordCellActor`

Reconciler: before destroying an actor it found by the scope's key, record
it on the cell being torn down. Refused unless that cell is still
`draining` or `compensating` with no recorded actor, so a stale pass whose
cell was meanwhile deleted (and whose scope a replacement now holds) can
never claim, and so never destroy, the replacement's actor.

### `RequestCellDrain`

Operator: ask the reconciler to drain an active or failed cell and delete it.
Only the reconciler then writes `deleted` (`mark_deleted`), after Rivet
confirms the actor is gone, and that releases the quota slot.

### `MarkCellDeleted`

Reconciler: Rivet destroyed the drained cell; its quota slot is released.

### `IssueApiKey`

Issue an API key of an active organization, by its public prefix; the secret never reaches the cell.

## [packs/cloud/cloud.ts](packs/cloud/cloud.ts)

### `OrgProps.max_cells`

The most cells this organization may hold in `active` at once.

### `OrgProps.active_cells`

Cells holding a quota slot (every state but `deleted`), as last recounted by
`cloud.org.recount_cells`; the kernel refuses a recount that differs from the
stored cells.

### `Organization`

A customer organization: its plan, lifecycle and cell quota.

### `CellProps.org_id`

The owning organization's `org_id` (also linked as `organization`); aggregates filter on it.

### `CellProps.quota_holder`

The `org_id` whose quota this cell holds, from the request until
`mark_deleted` releases it (null). Kernel-derived, never the caller's; the
quota aggregates count cells by it.

### `CellInstance`

One hosted cell of an organization, provisioned on Rivet by the reconciler.

### `ApiKeyProps.key_prefix`

The public prefix shown to people; the secret is never stored here.

### `ApiKeyProps.scopes`

Granted scopes, space-separated (`cells:read cells:write`).

### `ApiKey`

An organization API key, by its public prefix and scopes.

## [packs/data/data.ts](packs/data/data.ts)

### `Dataset`

Logical dataset catalog entry (W3C DCAT v3 `dcat:Dataset` + ISO/IEC 11179).

### `DatasetSnapshot`

Immutable content-addressed snapshot of a dataset (W3C DCAT v3 `dcat:DatasetSeries`
member + W3C PROV-O `prov:Entity`). Concrete implementations must declare
`acyclic: true` on `supersedes` (enforced on `data.SnapshotRecord`).

### `Activity`

Provenance execution activity over a proper half-open UTC interval `[starts_at, ends_at)`
(W3C PROV-O `prov:Activity` + W3C OWL-Time via `core.TimeInterval`).

### `Derivation`

Qualified lineage edge connecting an input snapshot, producing activity, and
output snapshot (W3C PROV-O `prov:wasDerivedFrom` / `prov:used` + OpenLineage).

### `Observation`

Immutable append-only observed fact for logs, user events, telemetry, warehouse
scans, and external ERP captures (W3C SOSA/SSN `sosa:Observation` + CloudEvents).

`occurred_at` (`sosa:phenomenonTime`) may equal or precede `observed_at`
(`sosa:resultTime`), allowing late-arriving observations while forbidding
observation before occurrence.

### `QualityFinding`

Data-quality finding against a dataset snapshot (W3C DQV `dqv:QualityMeasurement`
+ ISO/IEC 25012 inherent quality dimensions / ISO 8000).

### `Steward`

Concrete accountable agent (person, organization, or system) acting as dataset
owner, pipeline actor, or observation sensor within the `data` pack.

### `CatalogDataset`

Concrete catalog dataset implementing `data.Dataset`.

### `PipelineRun`

Concrete provenance execution run implementing `data.Activity` (and transitively `core.TimeInterval`).

### `SnapshotRecord`

Concrete immutable snapshot record implementing `data.DatasetSnapshot`, with
an `acyclic: true` `supersedes` chain.

### `TelemetryEvent`

Concrete telemetry/log/capture event implementing `data.Observation`.

## [packs/ml/ml.ts](packs/ml/ml.ts)

### `PromoteModelVersion`

Approval-gated (APPROVAL-1): `promote.approval.json` beside this file installs
the gate, so an admin or owner decides each call; the promotion law still
decides the committed call.

### `RecordPredictionBatch`

Create-only, and only for a version in production: a candidate or retired version is never applied.

## [packs/place/place.ts](packs/place/place.ts)

L2 Place profile (#1963; decision 2026-11-29): named geographic regions,
sites (with optional GS1 GLN and UN/LOCODE identifiers), and nested spaces.

Moved out of `registry/core` into its own opt-in, digest-pinned L2 profile
(`place.profile.json`) so domain-neutral core stays free of spatial models
while every spatial/logistics pack can opt in and get protected bounds.

## [packs/sources/agreement.ts](packs/sources/agreement.ts)

### `AcceptDisagreement`

Accept a source disagreement: both reports stand, and the finding is acknowledged.

### `ReopenDisagreement`

Reopen an accepted disagreement: the finding is open again while the sources disagree.

### `AgreementAccess`

Who may review a source disagreement: a data steward, an admin or an owner.

## [packs/time/calendars.ts](packs/time/calendars.ts)

### `workingWindowValidLocalTimes`

Local shape of a WorkingWindow, checked without a date or timezone. `end_local` is read
on the start date plus `end_day_offset` civil days, so on a fixed UTC reference day the
window is non-empty iff `start < end + (offset = 1 ? 86400 s : 0)`: offset 0 keeps the same-day
`start_local < end_local` rule, offset 1 admits every pair of valid wall times (equal
endpoints span one civil day). Elapsed UTC length, including 23 h and 25 h civil days
across DST, is checked when a window is materialized under its calendar.

## [packs/tracking/tracking.ts](packs/tracking/tracking.ts)

### `Experiment`

A named group of runs. Its writer derives `experiment_id` from the name, so names are unique.

### `Experiment.tags`

The experiment's tags as canonical JSON text: `[{"key","value"}]`.

### `Run`

One run. Its status changes only through the lifecycle's transitions.

### `Run.tags`

Tags sent with `runs/create`, as canonical JSON text. Later tags are in RunLog.

### `RunLog`

One logged batch of a run: the params, tags and metric points of one
`log-batch` (or one `log-param`, `set-tag`, `log-metric`, or the end time and
name of one `runs/update`), committed together. `seq` numbers a run's batches
without gaps, in commit order: batch `n` can only be created once batch
`n - 1` exists, and two writers cannot both create the same `n`.

### `RunLog.digest`

SHA-256 of the batch as the client sent it; a retried batch is found by it.

### `RunLog.params`

Canonical JSON text: `[{"key","value"}]`.

### `RunLog.tags`

Canonical JSON text: `[{"key","value"}]`.

### `RunLog.metrics`

Canonical JSON text: `[{"key","value","timestamp","step"}]`. `value` is
the float64 as its shortest round-trip decimal text, or `"NaN"`,
`"Infinity"`, `"-Infinity"`.

### `RunLog.prev_id`

The previous batch's id; null for batch 0.

## [studio/record-page.ts](studio/record-page.ts)

### `outcomes`

The record read's outcomes, each to the state it leaves the page in.

### `island`

A Tier 2 island held in `states`: what the page shows there.

### `entry`

A catalog entry for a Studio island that draws the page's server states.

### `recordPageArtifact`

The page's admitted artifact, as the demo workspace's definitions carry it.
