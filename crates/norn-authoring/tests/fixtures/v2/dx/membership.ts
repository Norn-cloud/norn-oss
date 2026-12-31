import { Norn, T } from "@norn/authoring/v2"

const desk = Norn.domain({ namespace: "desk", version: "1.2.0", scope: ["org"], access: "desk.people" })

export const people = Norn.access(desk, { id: "people", roles: ["operator"] })

const Member = Norn.object(desk, {
  name: "Member",
  implements: ["core.Document"],
  properties: {
    person: T.text({ maxBytes: 64 }),
    role: T.text({ maxBytes: 64 }),
    status: T.text({ maxBytes: 64 }),
    starts: T.date(),
    ends: T.option(T.date()),
  },
})

export const members = Norn.membership(desk, {
  id: "members",
  on: Member,
  subject: "person",
  status: "status",
  active: ["active", "on_leave"],
  from: "starts",
  until: "ends",
  timezone: "Africa/Cairo",
  keepers: { property: "role", anyOf: ["owner"] },
  withoutRecord: ["service:importer"],
})
