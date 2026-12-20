import { E, Norn, T } from "@norn/authoring/v2"

export const meter = Norn.domain({
  namespace: "meter",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "meter.read",
  timezone: "UTC",
})
export const Cost = Norn.object(meter, {
  name: "Cost",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 128 }),
  },
  unique: [["id"], ["code"]],
  invariants: {
    clean: (p) =>
      p.id !== "" && p.id === p.code && p.id === E.trim(p.id) && p.label !== "" && p.label === E.trim(p.label),
  },
})

export const record = Norn.action(meter, {
  id: "record",
  produces: { entry: Cost },
  input: { id: Cost.properties.id, code: Cost.properties.code, label: Cost.properties.label },
  decide: (ctx) => ({
    write: { entry: { id: ctx.input.id, code: ctx.input.code, label: ctx.input.label } },
  }),
})
export const read = Norn.access(meter, { id: "read", roles: ["clerk"] })
