import { Agg, Norn, T } from "@norn/authoring/v2"

export const ops = Norn.domain({ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.desk" })
export const Trip = Norn.object(ops, {
  name: "Trip", implements: ["ops.Leg"],
  properties: {
    ref: T.text({ maxBytes: 16 }),
    stops: T.int({ lo: 0, hi: 90 }),
    travel: T.decimal({ scale: 0, lo: "0", hi: "900", unit: { system: "ucum", code: "min" } }),
  },
})
export const someStops = Norn.law(ops, { id: "some_stops", on: Trip, invariant: (trip) => trip.stops > 0 })
export const totals = Norn.view(ops, { id: "totals", from: Trip, select: { trips: Agg.count(), minutes: Agg.sum("travel") } })

export const balance = Norn.goal(ops, {
  id: "balance",
  constraints: [someStops],
  objectives: {
    driving: { view: totals, column: "minutes", unit: "min", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 },
    served: { view: totals, column: "trips", unit: "trip", per: "1.5", direction: "max", weight: 1, minWeight: 1, maxWeight: 2 },
  },
})
export const plain = Norn.goal(ops, {
  id: "plain", access: "ops.audit",
  objectives: { served: { view: totals, column: "trips", unit: "trip", per: "1", direction: "max", weight: 1, minWeight: 0, maxWeight: 1 } },
})
export const desk = Norn.access(ops, { id: "desk", roles: ["clerk"], reveal: {} })
export const audit = Norn.access(ops, { id: "audit", roles: ["auditor"], reveal: {} })
