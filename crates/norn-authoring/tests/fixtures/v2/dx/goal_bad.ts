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
export const byStops = Norn.view(ops, { id: "by_stops", from: Trip, groupBy: ["stops"], select: { stops: (trip) => trip.stops, minutes: Agg.sum("travel") } })

export const unknownLaw = Norn.goal(ops, { id: "unknown_law", constraints: [totals], objectives: { driving: { view: totals, column: "minutes", unit: "min", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 } } })
export const unknownView = Norn.goal(ops, { id: "unknown_view", objectives: { driving: { view: someStops, column: "minutes", unit: "min", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 } } })
export const grouped = Norn.goal(ops, { id: "grouped", objectives: { driving: { view: byStops, column: "minutes", unit: "min", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 } } })
export const wrongColumn = Norn.goal(ops, { id: "wrong_column", objectives: { driving: { view: totals, column: "missing", unit: "min", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 } } })
export const wrongUnit = Norn.goal(ops, { id: "wrong_unit", objectives: { driving: { view: totals, column: "minutes", unit: "h", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 } } })
export const zeroScale = Norn.goal(ops, { id: "zero_scale", objectives: { driving: { view: totals, column: "minutes", unit: "min", per: "0", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 } } })
export const wrongDirection = Norn.goal(ops, { id: "wrong_direction", objectives: { driving: { view: totals, column: "minutes", unit: "min", per: "60", direction: "up", weight: 3, minWeight: 0, maxWeight: 5 } } })
export const outsideBounds = Norn.goal(ops, { id: "outside_bounds", objectives: { driving: { view: totals, column: "minutes", unit: "min", per: "60", direction: "min", weight: 6, minWeight: 0, maxWeight: 5 } } })
export const weightless = Norn.goal(ops, { id: "weightless", objectives: { driving: { view: totals, column: "minutes", unit: "min", per: "60", direction: "min", weight: 0, minWeight: 0, maxWeight: 5 } } })
export const desk = Norn.access(ops, { id: "desk", roles: ["clerk"], reveal: {} })
