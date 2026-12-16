import { Agg, Norn, T } from "@norn/authoring/v2"

export const cinema = Norn.domain({ namespace: "cinema", version: "1.0.0", scope: ["org", "environment"], access: "cinema.operators" })
export const operators = Norn.access(cinema, { id: "operators", roles: ["planner"] })
export const Admission = Norn.object(cinema, {
  name: "Admission",
  implements: ["core.Document"],
  properties: { period: T.int({ lo: 0, hi: 1000000 }), closed: T.bool() },
})
export const Shift = Norn.object(cinema, {
  name: "Shift",
  implements: ["core.Document"],
  properties: { available: T.int({ lo: 0, hi: 100 }), units: T.int({ lo: 0, hi: 100 }) },
  invariants: { within_available: (row) => row.units <= row.available },
})
export const staff = Norn.action(cinema, {
  id: "staff",
  pins: { shift: Shift },
  input: { units: Shift.properties.units },
  decide: (ctx) => ({ write: { shift: { units: ctx.input.units } } }),
})
export const attendance = Norn.view(cinema, {
  id: "attendance",
  from: Admission,
  where: (admission) => admission.closed,
  groupBy: ["period"],
  select: { period: (admission) => admission.period, visitors: Agg.count() },
  orderBy: [{ column: "period", direction: "desc" }],
  limit: { default: 100, max: 100 },
})
