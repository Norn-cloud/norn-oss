import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const CLOUD_CLOSE_GUARD_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"active_cells"}}},
      {"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":0}}},
      {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}
    ],
    "result": 2
  }
} as const



// Norn Cloud's control plane ("Cell Zero") as a governed Norn pack (see
// README.md). Organizations hold a cell quota; cells move through a
// provisioning lifecycle driven only by the reconciler role; API keys are
// issued and revoked by admins. Every write is one of the actions below.

const Scope = ["orgId", "environmentId"] as const
const CloudAccessRef = { artifactId: "cloud.access.policy", version: "0.1.0" } as const

const OrgProps = Schema.Struct({
  org_id: Schema.String,
  org_slug: Schema.String,
  display_name: Schema.String,
  plan: Schema.Literals(["free", "pro", "enterprise"]),
  status: Schema.Literals(["active", "suspended", "closed"]),
  /** The most cells this organization may hold in `active` at once. */
  max_cells: Schema.Int,
  /**
   * Cells holding a quota slot (every state but `deleted`), as last recounted by
   * `cloud.org.recount_cells`; the kernel refuses a recount that differs from the
   * stored cells.
   */
  active_cells: Schema.Int,
})

/** A customer organization: its plan, lifecycle and cell quota. */
export const Organization = Norn.type({
  name: "cloud.Organization", title: "Organization", version: "0.1.0",
  properties: OrgProps,
  identity: [
    { name: "primary", properties: ["org_id"] },
    { name: "slug", properties: ["org_slug"] },
  ],
  defaults: { status: "active", active_cells: 0 },
  lifecycles: [{
    property: "status",
    initial: ["active"],
    terminal: ["closed"],
    immutable: ["closed"],
    transitions: [
      { id: "suspend", from: ["active"], to: "suspended" },
      { id: "resume", from: ["suspended"], to: "active" },
      {
        id: "close", from: ["active", "suspended"], to: "closed",
        guards: [CLOUD_CLOSE_GUARD_PROGRAM],
      },
    ],
  }],
})

const CellProps = Schema.Struct({
  cell_id: Schema.String,
  /** The owning organization's `org_id` (also linked as `organization`); aggregates filter on it. */
  org_id: Schema.String,
  environment_id: Schema.String,
  region: Schema.String,
  desired_release: Schema.String,
  status: Schema.Literals(["requested", "provisioning", "compensating", "active", "failed", "draining", "deleted"]),
  rivet_actor_id: Schema.NullOr(Schema.String),
  last_error: Schema.NullOr(Schema.String),
  provision_idempotency_key: Schema.String,
  /**
   * The `org_id` whose quota this cell holds, from the request until
   * `mark_deleted` releases it (null). Kernel-derived, never the caller's; the
   * quota aggregates count cells by it.
   */
  quota_holder: Schema.NullOr(Schema.String),
})

/** One hosted cell of an organization, provisioned on Rivet by the reconciler. */
export const CellInstance = Norn.type({
  name: "cloud.CellInstance", title: "Cell instance", version: "0.1.0",
  properties: CellProps,
  identity: [
    { name: "primary", properties: ["cell_id"] },
    { name: "provision_key", properties: ["provision_idempotency_key"] },
  ],
  defaults: { status: "requested" },
  links: [
    { id: "organization", target: Organization, cardinality: { to: "one", from: "many", required: true }, inverse: "cells" },
  ],
  lifecycles: [{
    property: "status",
    initial: ["requested"],
    // `deleted` is terminal: no transition leaves it and no writer but the
    // entering `mark_deleted` (which releases the quota slot) touches it.
    terminal: ["deleted"],
    transitions: [
      { id: "begin_provisioning", from: ["requested", "failed"], to: "provisioning" },
      { id: "mark_active", from: ["provisioning"], to: "active" },
      // The reconciler claims a provisioning cell of a non-active organization before
      // destroying its actor, so `mark_active` (from `provisioning` only) can no longer win.
      { id: "begin_compensation", from: ["provisioning"], to: "compensating" },
      { id: "mark_failed", from: ["provisioning"], to: "failed" },
      // The only way out of `compensating`: a stale provisioning pass's `mark_failed` cannot end it early.
      { id: "finish_compensation", from: ["compensating"], to: "failed" },
      // A failed cell drains too: that is its governed way to `deleted` and to release its quota slot.
      { id: "request_drain", from: ["active", "failed"], to: "draining" },
      { id: "mark_deleted", from: ["draining"], to: "deleted" },
    ],
  }],
})

const ApiKeyProps = Schema.Struct({
  key_id: Schema.String,
  org_id: Schema.String,
  /** The public prefix shown to people; the secret is never stored here. */
  key_prefix: Schema.String,
  /** Granted scopes, space-separated (`cells:read cells:write`). */
  scopes: Schema.String,
  status: Schema.Literals(["active", "revoked"]),
})

/** An organization API key, by its public prefix and scopes. */
export const ApiKey = Norn.type({
  name: "cloud.ApiKey", title: "API key", version: "0.1.0",
  properties: ApiKeyProps,
  identity: [
    { name: "primary", properties: ["key_id"] },
    { name: "prefix", properties: ["key_prefix"] },
  ],
  defaults: { status: "active" },
  links: [
    { id: "organization", target: Organization, cardinality: { to: "one", from: "many", required: true }, inverse: "api_keys" },
  ],
  lifecycles: [{
    property: "status",
    initial: ["active"],
    terminal: ["revoked"],
    immutable: ["revoked"],
    transitions: [{ id: "revoke", from: ["active"], to: "revoked" }],
  }],
})

// ------------------------------------------------ laws

export const activeCellsWithinQuota = Norn.law("active_cells_within_quota", {
  on: Organization,
  must: (self) => self.active_cells >= 0 && self.active_cells <= self.max_cells,
  because: "No organization ever holds more active cells than its quota.",
})

export const activeCellHasActorId = Norn.law("active_cell_has_actor_id", {
  on: CellInstance,
  when: (self) => self.status === "active",
  must: (self) => self.rivet_actor_id !== null,
  because: "An active cell is always bound to the Rivet actor that hosts it.",
})

export const closedOrgHasNoActiveCells = Norn.law("closed_org_has_no_active_cells", {
  on: Organization,
  when: (self) => self.status === "closed",
  must: (self) => self.active_cells === 0,
  because: "An organization's cells are drained and deleted before it closes.",
})
