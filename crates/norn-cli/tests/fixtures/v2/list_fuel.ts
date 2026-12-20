import { E, Norn, T } from "@norn/authoring/v2"

export const meter = Norn.domain({
  namespace: "meter",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "meter.read",
  timezone: "UTC",
})
const Values = T.list(T.int({ lo: 0, hi: 250 }), { maxLen: 100 })
export const Series = Norn.object(meter, {
  name: "Series",
  implements: ["core.Process"],
  properties: { samples: Values },
  invariants: {
    distinct: (row) =>
      E.fold(row.samples, true, (ok, x) =>
        ok && E.fold(row.samples, E.int(0), (n, y) => n + (x === y ? 1 : 0)) === 1,
      ),
  },
})
export const Duplicate = Norn.refusal(meter, { code: "duplicate", status: "invalid" })
export const record = Norn.action(meter, {
  id: "record",
  produces: { series: Series },
  input: { samples: Values },
  refusal: [Duplicate],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(
        !E.fold(ctx.input.samples, true, (ok, x) =>
          ok && E.fold(ctx.input.samples, E.int(0), (n, y) => n + (x === y ? 1 : 0)) === 1,
        ),
        Duplicate,
      ),
    ],
    write: { series: { samples: ctx.input.samples } },
  }),
})
export const read = Norn.access(meter, { id: "read", roles: ["clerk"] })
