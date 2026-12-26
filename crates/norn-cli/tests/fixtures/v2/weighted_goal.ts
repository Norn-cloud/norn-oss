import { Agg, Norn, T } from "@norn/authoring/v2"

export const ops = Norn.domain({
  namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.desk", timezone: "UTC",
})
export const Trip = Norn.object(ops, {
  name: "Trip",
  implements: ["core.Process"],
  properties: {
    ref: T.text({ maxBytes: 32 }),
    stops: T.int({ lo: 0, hi: 90 }),
    travel: T.decimal({ scale: 0, lo: "0", hi: "900", unit: { system: "ucum", code: "min" }, additivity: { kind: "additive" } }),
    currency: T.enum(["EGP"]),
    fare: T.protected("ops.private", T.decimal({
      scale: 2, lo: "0.00", hi: "90000.00", currencySource: { property: "currency" }, additivity: { kind: "additive" },
    })),
  },
  unique: [["ref"]],
})
export const someStops = Norn.law(ops, { id: "some_stops", on: Trip, invariant: (trip) => trip.stops > 0 })
export const add = Norn.action(ops, {
  id: "add",
  produces: { trip: Trip },
  input: {
    ref: Trip.properties.ref, stops: Trip.properties.stops, travel: Trip.properties.travel, fare: Trip.properties.fare,
  },
  decide: (ctx) => ({
    write: {
      trip: { ref: ctx.input.ref, stops: ctx.input.stops, travel: ctx.input.travel, currency: "EGP", fare: ctx.input.fare },
    },
  }),
})
export const totals = Norn.view(ops, {
  id: "totals", from: Trip, select: { trips: Agg.count(), minutes: Agg.sum("travel") }, limit: { default: 1, max: 1 },
})
export const takings = Norn.view(ops, {
  id: "takings", from: Trip, select: { fares: Agg.sum("fare") }, limit: { default: 1, max: 1 },
})
export const balance = Norn.goal(ops, {
  id: "balance",
  constraints: [someStops],
  objectives: {
    takings: { view: takings, column: "fares", unit: "EGP", per: "1000", direction: "max", weight: 4, minWeight: 0, maxWeight: 10 },
    driving: { view: totals, column: "minutes", unit: "min", per: "60", direction: "min", weight: 3, minWeight: 0, maxWeight: 5 },
    served: { view: totals, column: "trips", unit: "trip", per: "7", direction: "max", weight: 1, minWeight: 0, maxWeight: 2 },
  },
})
export const desk = Norn.access(ops, {
  id: "desk", roles: ["clerk", "assistant"], reveal: { clerk: ["ops.private"] },
})
