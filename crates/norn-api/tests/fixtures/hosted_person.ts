import { Norn, T } from "@norn/authoring/v2"

export const care = Norn.domain({
  namespace: "care",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "care.desk",
})

export const Person = Norn.object(care, {
  name: "Person",
  implements: ["directory.Entry"],
  properties: {
    note: T.text({ maxBytes: 64 }),
    story: T.option(T.personal({ maxBytes: 2_000 })),
  },
})

export const enroll = Norn.action(care, {
  id: "enroll",
  produces: { person: Person },
  input: { note: T.text({ maxBytes: 64 }) },
  decide: ({ input }) => ({ refuse: [], write: { person: { note: input.note, story: input.story } } }),
})

export const rewrite = Norn.action(care, {
  id: "rewrite",
  pins: { person: Person },
  decide: ({ input }) => ({ refuse: [], write: { person: { story: input.story } } }),
})

export const annotate = Norn.action(care, {
  id: "annotate",
  pins: { person: Person },
  input: { note: T.text({ maxBytes: 64 }) },
  decide: ({ input }) => ({ refuse: [], write: { person: { note: input.note } } }),
})

export const people = Norn.view(care, {
  id: "people",
  access: "care.desk",
  from: Person,
  select: { note: (person) => person.note, story: (person) => person.story },
  orderBy: [{ column: "note" }],
  limit: { default: 50, max: 100 },
})

export const desk = Norn.access(care, { id: "desk", roles: ["clerk"] })
