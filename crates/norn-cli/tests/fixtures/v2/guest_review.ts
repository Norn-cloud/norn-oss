import { Norn, T, marking } from "@norn/authoring/v2"

export const archive = Norn.domain({
  namespace: "archive", version: "1.0.0", scope: ["org", "environment"], access: "archive.desk",
})
export const Record = Norn.object(archive, {
  name: "Record",
  implements: ["core.Process"],
  properties: {
    reference: T.text({ maxBytes: 64 }),
    note: marking("archive.private", T.text({ maxBytes: 64 })),
  },
})
export const insert = Norn.action(archive, {
  id: "insert", access: "archive.writers",
  produces: { entry: Record },
  input: { reference: Record.properties.reference, note: Record.properties.note },
  decide: ({ input }) => ({ write: { entry: { reference: input.reference, note: input.note } } }),
})
export const summary = Norn.view(archive, {
  id: "summary", from: Record, access: "archive.review",
  select: { reference: (row) => row.reference },
  orderBy: [{ column: "reference" }],
  limit: { default: 10, max: 25 },
})
export const review = Norn.access(archive, { id: "review", roles: ["view_reviewer"] })
export const writers = Norn.access(archive, { id: "writers", grants: { clerk: [insert] } })
export const desk = Norn.access(archive, {
  id: "desk",
  roles: ["guest_evidence", "clerk"],
  reveal: { clerk: ["archive.private"] },
})
