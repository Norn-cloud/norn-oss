import { createIntentKey, createNornClient, type ObjectFields } from "../../../../packages/norn-sdk/src/legacy/index.ts"
import type { ActionMap as MlActions, DefinitionsDigest as MlDigest, NornDefinitions as MlDefinitions } from "./ml.d.ts"
import type { ActionMap as TrackingActions, ObjectMap as TrackingObjects } from "./tracking.d.ts"

const scope = { orgId: "org_a", environmentId: "dev" }
export const tracking = createNornClient<TrackingActions>({ scope })
export const ml = createNornClient<MlActions>({ scope, definitionsVersion: 3 })
export const key = createIntentKey()

export const parcel = {
  parcel_id: "p-1", carrier: "air", weight_kg: "12.500", pieces: 2, fragile: false, note: null,
  shipped_on: "2026-11-24", scanned_at: null, transit: "P2D",
} as const
export const run = { run_id: "r-1", model: "m", learning_rate: "0.000300", epochs: 3, accuracy: null } as const
export const start = { run_id: "r-1", tags: ["baseline"], budget: { max_epochs: 10, max_cost: "25.00" } } as const

void tracking.call("tracking.parcel.register", parcel, { idempotencyKey: key })
void tracking.call("tracking.parcel.register", { ...parcel, label: "fragile glass" }, { idempotencyKey: key })
void ml.call("ml.run.record", run, { idempotencyKey: key })
void ml.call("ml.run.start", start, { idempotencyKey: key, definitionsVersion: 4 })
void ml.pinned(5).call("ml.run.start", { ...start, reason: "rerun" }, { idempotencyKey: key })

void ml.call("ml.scheduler.heartbeat", {}, { idempotencyKey: key })
void ml.call("ml.queue.claim", {}, { idempotencyKey: key })

export const stored: ObjectFields<TrackingObjects, "tracking.CrossBorderParcel"> = {
  parcel_id: "p-1", carrier: "sea", weight_kg: "1.000", pieces: 1, fragile: true, note: "ok", shipped_on: "2026-11-24",
  scanned_at: "2026-11-24T10:00:00Z", transit: "PT4H", registered_by: "user-1", label: "p-1", customs_code: "HS-1",
}

export const pinned: MlDefinitions["definitionsDigest"] extends `sha256:${string}` ? (string extends MlDigest ? false : true) : false = true
