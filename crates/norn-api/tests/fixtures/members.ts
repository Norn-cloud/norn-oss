import { Norn, T } from "@norn/authoring/v2"

export const sample = Norn.domain({ namespace: "sample", version: "1.0.0", scope: ["org", "environment"], access: "sample.people" })

export const Card = Norn.object(sample, { name: "Card", implements: ["sample.Carded"], properties: { label: T.text({ maxBytes: 32 }) } })
export const Member = Norn.object(sample, {
  name: "Member",
  implements: ["sample.Person"],
  properties: {
    person: T.text({ maxBytes: 64 }),
    role: T.text({ maxBytes: 16 }),
    status: T.text({ maxBytes: 16 }),
    starts: T.option(T.date()),
    ends: T.option(T.date()),
  },
})

export const change_member = Norn.action(sample, {
  id: "change_member",
  pins: { member: Member },
  input: { role: Member.properties.role, status: Member.properties.status, starts: Member.properties.starts, ends: Member.properties.ends },
  decide: (ctx) => ({
    write: { member: { role: ctx.input.role, status: ctx.input.status, starts: ctx.input.starts, ends: ctx.input.ends } },
  }),
})

export const relabel = Norn.action(sample, {
  id: "relabel",
  pins: { card: Card },
  input: { label: Card.properties.label },
  decide: (ctx) => ({ write: { card: { label: ctx.input.label } } }),
})

export const people = Norn.access(sample, { id: "people", roles: ["owner", "clerk"] })
