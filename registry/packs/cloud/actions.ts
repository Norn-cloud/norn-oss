import { Norn } from "@norn/authoring"
import { Schema } from "effect"
import { ApiKey, CellInstance, Organization } from "./cloud.ts"

// The control-plane actions and who may call them. Roles:
// - cloud.viewer: reads only.
// - cloud.operator: requests and drains cells.
// - cloud.reconciler: the provisioning machine's transitions and the quota recount, nothing else.
// - cloud.admin: organizations, quotas, API keys, and every operator action.
// No role but cloud.reconciler moves a cell through provisioning, activation,
// failure or deletion: those record what Rivet did, and only the reconciler saw it.

const Scope = ["orgId", "environmentId"] as const
const Access = { artifactId: "cloud.access.policy", version: "0.1.0" } as const
/** The largest quota; with `cloud.cell.request`'s one-row scope read it stays within the profile's 1000-record slice cap. */
const MAX_ORG_CELLS = 999
/**
 * Cell Zero's own organization. No tenant cell is ever requested in its scope:
 * the reconciler must never provision, drain or delete the control plane itself.
 */
const CELL_ZERO_ORG = "norn_cloud"

const OrgRef = Schema.Struct({ org_id: Schema.String })
const CellRef = Schema.Struct({ cell_id: Schema.String })
const KeyRef = Schema.Struct({ key_id: Schema.String })
const OrgStatus = Schema.Struct({ status: Schema.String, max_cells: Schema.Int })

/** The cells holding a quota slot of the input's `org_id` (every state but `deleted`), in one fenced read. */
const HeldCells = {
  name: "held_cells", type: CellInstance,
  filter: { quota_holder: "org_id" },
  aggregate: { kind: "count" }, maxItems: MAX_ORG_CELLS,
} as const

// ------------------------------------------------ organizations

const CreateOrgInput = Schema.Struct({
  org_id: Schema.String,
  org_slug: Schema.String,
  display_name: Schema.String,
  plan: Schema.Literals(["free", "pro", "enterprise"]),
  max_cells: Schema.Int,
})

/** Create an organization: `active`, with no cells; the quota is the caller's, within bounds. */
export const CreateOrganization = Norn.action({
  id: "cloud.org.create", title: "Create an organization", version: "0.1.0",
  input: CreateOrgInput, output: OrgRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  preconditions: [Norn.expression(CreateOrgInput, (x) =>
    Norn.byteLength(x.org_id) > 0 && Norn.byteLength(x.org_slug) > 0 && x.max_cells >= 0 && x.max_cells <= MAX_ORG_CELLS)],
  writes: [{ type: Organization, change: "created" }],
  effect: { kind: "upsert_input_object", type: Organization, objectIdField: "org_id", writeMode: { kind: "create_only" } },
})

const QuotaInput = Schema.Struct({ org_id: Schema.String, max_cells: Schema.Int })

/**
 * Change an organization's cell quota. The new quota is checked against the
 * cells holding a slot in the same fenced read `cloud.cell.request` uses, so
 * it can never drop below outstanding claims, however stale `active_cells` is.
 */
export const SetOrganizationQuota = Norn.action({
  id: "cloud.org.set_quota", title: "Set an organization's cell quota", version: "0.1.0",
  input: QuotaInput, output: OrgRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  aggregates: [HeldCells],
  preconditions: [Norn.expression(
    Schema.Struct({ input: QuotaInput, aggregates: Schema.Struct({ held_cells: Schema.Int }) }),
    (ctx) => ctx.input.max_cells >= 0 && ctx.input.max_cells <= MAX_ORG_CELLS && ctx.input.max_cells >= ctx.aggregates.held_cells,
    { root: "context" },
  )],
  writes: [{ type: Organization, change: "modified" }],
  effect: { kind: "upsert_input_object", type: Organization, objectIdField: "org_id", writeMode: { kind: "update_only" } },
})

const RecountInput = Schema.Struct({ org_id: Schema.String, active_cells: Schema.Int })

/**
 * Record how many cells hold a quota slot. The caller states the count; the
 * kernel counts the stored cells itself and refuses any other number.
 */
export const RecountOrganizationCells = Norn.action({
  id: "cloud.org.recount_cells", title: "Recount an organization's cells", version: "0.1.0",
  input: RecountInput, output: OrgRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  aggregates: [HeldCells],
  preconditions: [Norn.expression(
    Schema.Struct({ input: RecountInput, aggregates: Schema.Struct({ held_cells: Schema.Int }) }),
    (ctx) => ctx.input.active_cells === ctx.aggregates.held_cells,
    { root: "context" },
  )],
  writes: [{ type: Organization, change: "modified" }],
  effect: { kind: "upsert_input_object", type: Organization, objectIdField: "org_id", writeMode: { kind: "update_only" } },
})

export const SuspendOrganization = Norn.action({
  id: "cloud.org.suspend", title: "Suspend an organization", version: "0.1.0",
  input: OrgRef, output: OrgRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  writes: [{ type: Organization, change: "modified" }],
  effect: { kind: "fire_transition", type: Organization, objectIdField: "org_id", lifecycle: "status", transition: "suspend" },
})

export const ResumeOrganization = Norn.action({
  id: "cloud.org.resume", title: "Resume a suspended organization", version: "0.1.0",
  input: OrgRef, output: OrgRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  writes: [{ type: Organization, change: "modified" }],
  effect: { kind: "fire_transition", type: Organization, objectIdField: "org_id", lifecycle: "status", transition: "resume" },
})

/**
 * Close an organization. Refused while any cell still holds a quota slot,
 * counted in the same fenced read `cloud.cell.request` uses (the `close` guard
 * on the stored `active_cells` alone could be stale).
 */
export const CloseOrganization = Norn.action({
  id: "cloud.org.close", title: "Close an organization", version: "0.1.0",
  input: OrgRef, output: OrgRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  aggregates: [HeldCells],
  preconditions: [Norn.expression(
    Schema.Struct({ aggregates: Schema.Struct({ held_cells: Schema.Int }) }),
    (ctx) => ctx.aggregates.held_cells === 0,
    { root: "context" },
  )],
  writes: [{ type: Organization, change: "modified" }],
  effect: { kind: "fire_transition", type: Organization, objectIdField: "org_id", lifecycle: "status", transition: "close" },
})

// ------------------------------------------------ cells

const RequestCellInput = Schema.Struct({
  cell_id: Schema.String,
  org_id: Schema.String,
  environment_id: Schema.String,
  region: Schema.String,
  desired_release: Schema.String,
  provision_idempotency_key: Schema.String,
  quota_holder: Schema.NullOr(Schema.String),
})

/**
 * Request a cell for an active organization with a free quota slot; it starts
 * `requested`. One live (not `deleted`) cell per `(org_id, environment_id)`
 * router scope, counted in the same fenced read; Cell Zero's own organization
 * is reserved.
 */
export const RequestCell = Norn.action({
  id: "cloud.cell.request", title: "Request a cell", version: "0.1.0",
  input: RequestCellInput, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  derive: [{ field: "quota_holder", inputRequired: false, expression: Norn.expression(RequestCellInput, (x) => x.org_id) }],
  slice: [{ name: "org", type: Organization, key: { property: { from: "input", property: "org_id" } } }],
  aggregates: [HeldCells, {
    // `quota_holder` is null exactly once a cell is deleted, so this counts the scope's live cells.
    name: "scope_cells", type: CellInstance,
    filter: { org_id: "org_id", environment_id: "environment_id", quota_holder: "org_id" },
    aggregate: { kind: "count" }, maxItems: 1,
  }],
  preconditions: [Norn.expression(
    Schema.Struct({
      input: RequestCellInput,
      slice: Schema.Struct({ org: OrgStatus }),
      aggregates: Schema.Struct({ held_cells: Schema.Int, scope_cells: Schema.Int }),
    }),
    (ctx) => ctx.slice.org.status === "active"
      && ctx.input.org_id !== CELL_ZERO_ORG
      && ctx.aggregates.scope_cells === 0
      && ctx.aggregates.held_cells < ctx.slice.org.max_cells
      && Norn.byteLength(ctx.input.cell_id) > 0
      && Norn.byteLength(ctx.input.provision_idempotency_key) > 0,
    { root: "context" },
  )],
  createLinks: [{ link: "organization", targetType: Organization, targetIdField: "org_id" }],
  writes: [{ type: CellInstance, change: "created" }],
  effect: { kind: "upsert_input_object", type: CellInstance, objectIdField: "cell_id", writeMode: { kind: "create_only" } },
})

/** Reconciler: start (or retry) provisioning a requested or failed cell of an active organization. */
export const BeginProvisioning = Norn.action({
  id: "cloud.cell.begin_provisioning", title: "Begin provisioning a cell", version: "0.1.0",
  input: CellRef, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  slice: [
    { name: "cell", type: CellInstance, key: { property: { from: "input", property: "cell_id" } } },
    { name: "org", type: Organization, key: { property: { from: "cell", property: "org_id" } } },
  ],
  preconditions: [Norn.expression(
    Schema.Struct({ slice: Schema.Struct({ org: OrgStatus }) }),
    (ctx) => ctx.slice.org.status === "active",
    { root: "context" },
  )],
  writes: [{ type: CellInstance, change: "modified" }],
  effect: { kind: "fire_transition", type: CellInstance, objectIdField: "cell_id", lifecycle: "status", transition: "begin_provisioning" },
})

const MarkActiveInput = Schema.Struct({ cell_id: Schema.String, rivet_actor_id: Schema.String })

/** Reconciler: Rivet hosts the cell of an active organization; record its actor id. */
export const MarkCellActive = Norn.action({
  id: "cloud.cell.mark_active", title: "Mark a cell active", version: "0.1.0",
  input: MarkActiveInput, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  slice: [
    { name: "cell", type: CellInstance, key: { property: { from: "input", property: "cell_id" } } },
    { name: "org", type: Organization, key: { property: { from: "cell", property: "org_id" } } },
  ],
  preconditions: [Norn.expression(
    Schema.Struct({ input: MarkActiveInput, slice: Schema.Struct({ org: OrgStatus }) }),
    (ctx) => ctx.slice.org.status === "active" && Norn.byteLength(ctx.input.rivet_actor_id) > 0,
    { root: "context" },
  )],
  writes: [{ type: CellInstance, change: "modified" }],
  effect: {
    kind: "fire_transition", type: CellInstance, objectIdField: "cell_id", lifecycle: "status", transition: "mark_active",
    setFields: { rivet_actor_id: "rivet_actor_id" },
  },
})

/**
 * Reconciler: claim a provisioning cell whose organization is no longer active,
 * before destroying anything. Once this commits `mark_active` is refused (it
 * leaves `provisioning` only); the reconciler then destroys the actor and
 * records the cell failed with `finish_compensation`.
 */
export const BeginCompensation = Norn.action({
  id: "cloud.cell.begin_compensation", title: "Begin compensating a cell", version: "0.1.0",
  input: CellRef, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  slice: [
    { name: "cell", type: CellInstance, key: { property: { from: "input", property: "cell_id" } } },
    { name: "org", type: Organization, key: { property: { from: "cell", property: "org_id" } } },
  ],
  preconditions: [Norn.expression(
    Schema.Struct({ slice: Schema.Struct({ org: OrgStatus }) }),
    (ctx) => ctx.slice.org.status !== "active",
    { root: "context" },
  )],
  writes: [{ type: CellInstance, change: "modified" }],
  effect: { kind: "fire_transition", type: CellInstance, objectIdField: "cell_id", lifecycle: "status", transition: "begin_compensation" },
})

const MarkFailedInput = Schema.Struct({ cell_id: Schema.String, last_error: Schema.String })

/** Reconciler: provisioning was refused; record the fixed reason. Legal from `provisioning` only. */
export const MarkCellFailed = Norn.action({
  id: "cloud.cell.mark_failed", title: "Mark a cell failed", version: "0.1.0",
  input: MarkFailedInput, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  preconditions: [Norn.expression(MarkFailedInput, (x) => Norn.byteLength(x.last_error) > 0 && Norn.byteLength(x.last_error) <= 512)],
  writes: [{ type: CellInstance, change: "modified" }],
  effect: {
    kind: "fire_transition", type: CellInstance, objectIdField: "cell_id", lifecycle: "status", transition: "mark_failed",
    setFields: { last_error: "last_error" },
  },
})

/** Reconciler: compensation destroyed the actor; the only exit from `compensating` (to `failed`). */
export const FinishCompensation = Norn.action({
  id: "cloud.cell.finish_compensation", title: "Finish compensating a cell", version: "0.1.0",
  input: MarkFailedInput, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  preconditions: [Norn.expression(MarkFailedInput, (x) => Norn.byteLength(x.last_error) > 0 && Norn.byteLength(x.last_error) <= 512)],
  writes: [{ type: CellInstance, change: "modified" }],
  effect: {
    kind: "fire_transition", type: CellInstance, objectIdField: "cell_id", lifecycle: "status", transition: "finish_compensation",
    setFields: { last_error: "last_error" },
  },
})

const RecordActorInput = Schema.Struct({ cell_id: Schema.String, rivet_actor_id: Schema.String })
const CellActor = Schema.Struct({ status: Schema.String, rivet_actor_id: Schema.NullOr(Schema.String) })

/**
 * Reconciler: before destroying an actor it found by the scope's key, record
 * it on the cell being torn down. Refused unless that cell is still
 * `draining` or `compensating` with no recorded actor, so a stale pass whose
 * cell was meanwhile deleted (and whose scope a replacement now holds) can
 * never claim, and so never destroy, the replacement's actor.
 */
export const RecordCellActor = Norn.action({
  id: "cloud.cell.record_actor", title: "Record a torn-down cell's actor", version: "0.1.0",
  input: RecordActorInput, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  slice: [{ name: "cell", type: CellInstance, key: { property: { from: "input", property: "cell_id" } } }],
  preconditions: [Norn.expression(
    Schema.Struct({ input: RecordActorInput, slice: Schema.Struct({ cell: CellActor }) }),
    (ctx) => (ctx.slice.cell.status === "draining" || ctx.slice.cell.status === "compensating")
      && ctx.slice.cell.rivet_actor_id === null
      && Norn.byteLength(ctx.input.rivet_actor_id) > 0,
    { root: "context" },
  )],
  writes: [{ type: CellInstance, change: "modified" }],
  effect: { kind: "upsert_input_object", type: CellInstance, objectIdField: "cell_id", writeMode: { kind: "update_only" } },
})

/**
 * Operator: ask the reconciler to drain an active or failed cell and delete it.
 * Only the reconciler then writes `deleted` (`mark_deleted`), after Rivet
 * confirms the actor is gone, and that releases the quota slot.
 */
export const RequestCellDrain = Norn.action({
  id: "cloud.cell.request_drain", title: "Drain a cell", version: "0.1.0",
  input: CellRef, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  writes: [{ type: CellInstance, change: "modified" }],
  effect: { kind: "fire_transition", type: CellInstance, objectIdField: "cell_id", lifecycle: "status", transition: "request_drain" },
})

const MarkDeletedInput = Schema.Struct({ cell_id: Schema.String, quota_holder: Schema.NullOr(Schema.String) })

/** Reconciler: Rivet destroyed the drained cell; its quota slot is released. */
export const MarkCellDeleted = Norn.action({
  id: "cloud.cell.mark_deleted", title: "Mark a cell deleted", version: "0.1.0",
  input: MarkDeletedInput, output: CellRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  derive: [{ field: "quota_holder", inputRequired: false, expression: Norn.expression(MarkDeletedInput, () => null) }],
  writes: [{ type: CellInstance, change: "modified" }],
  effect: {
    kind: "fire_transition", type: CellInstance, objectIdField: "cell_id", lifecycle: "status", transition: "mark_deleted",
    setFields: { quota_holder: "quota_holder" },
  },
})

// ------------------------------------------------ API keys

const IssueKeyInput = Schema.Struct({
  key_id: Schema.String,
  org_id: Schema.String,
  key_prefix: Schema.String,
  scopes: Schema.String,
})

/** Issue an API key of an active organization, by its public prefix; the secret never reaches the cell. */
export const IssueApiKey = Norn.action({
  id: "cloud.api_key.issue", title: "Issue an API key", version: "0.1.0",
  input: IssueKeyInput, output: KeyRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  slice: [{ name: "org", type: Organization, key: { property: { from: "input", property: "org_id" } } }],
  preconditions: [Norn.expression(
    Schema.Struct({ input: IssueKeyInput, slice: Schema.Struct({ org: OrgStatus }) }),
    (ctx) => ctx.slice.org.status === "active" && Norn.byteLength(ctx.input.key_prefix) >= 8 && Norn.byteLength(ctx.input.scopes) > 0,
    { root: "context" },
  )],
  createLinks: [{ link: "organization", targetType: Organization, targetIdField: "org_id" }],
  writes: [{ type: ApiKey, change: "created" }],
  effect: { kind: "upsert_input_object", type: ApiKey, objectIdField: "key_id", writeMode: { kind: "create_only" } },
})

export const RevokeApiKey = Norn.action({
  id: "cloud.api_key.revoke", title: "Revoke an API key", version: "0.1.0",
  input: KeyRef, output: KeyRef,
  scopeRequired: Scope, idempotent: true, ledgered: true, access: Access,
  writes: [{ type: ApiKey, change: "modified" }],
  effect: { kind: "fire_transition", type: ApiKey, objectIdField: "key_id", lifecycle: "status", transition: "revoke" },
})

// ------------------------------------------------ access

const Readers = ["cloud.viewer", "cloud.operator", "cloud.reconciler", "cloud.admin"]
const OrgEnv = { dimensions: ["org", "environment"] } as const

export const CloudAccess = Norn.access({
  id: "cloud.access", title: "Norn Cloud control plane", version: "0.1.0",
  rules: [
    {
      ruleId: "admin_orgs", actions: [CreateOrganization, SetOrganizationQuota, SuspendOrganization, ResumeOrganization, CloseOrganization],
      resourceType: Organization, scope: OrgEnv, allOf: [{ role: { anyOf: ["cloud.admin"] } }]
    },
    {
      ruleId: "reconciler_recount", actions: [RecountOrganizationCells],
      resourceType: Organization, scope: OrgEnv, allOf: [{ role: { anyOf: ["cloud.reconciler"] } }]
    },
    {
      ruleId: "operator_cells", actions: [RequestCell, RequestCellDrain],
      resourceType: CellInstance, scope: OrgEnv, allOf: [{ role: { anyOf: ["cloud.operator", "cloud.admin"] } }]
    },
    {
      ruleId: "reconciler_cells", actions: [BeginProvisioning, BeginCompensation, FinishCompensation, RecordCellActor, MarkCellActive, MarkCellFailed, MarkCellDeleted],
      resourceType: CellInstance, scope: OrgEnv, allOf: [{ role: { anyOf: ["cloud.reconciler"] } }]
    },
    {
      ruleId: "admin_keys", actions: [IssueApiKey, RevokeApiKey],
      resourceType: ApiKey, scope: OrgEnv, allOf: [{ role: { anyOf: ["cloud.admin"] } }]
    },
    { ruleId: "read_orgs", actions: ["norn.read"], resourceType: Organization, scope: OrgEnv, allOf: [{ role: { anyOf: Readers } }] },
    { ruleId: "read_cells", actions: ["norn.read"], resourceType: CellInstance, scope: OrgEnv, allOf: [{ role: { anyOf: Readers } }] },
    { ruleId: "read_keys", actions: ["norn.read"], resourceType: ApiKey, scope: OrgEnv, allOf: [{ role: { anyOf: Readers } }] },
  ],
})
