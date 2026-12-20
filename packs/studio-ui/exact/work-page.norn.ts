import { E, Norn, T } from "@norn/authoring/v2"

import { presetId, studio } from "./preset.norn.ts"

export const pageAuthor = Norn.access(studio, { id: "page_author", roles: ["designer"] })

export const WorkPage = Norn.object(studio, {
  name: "WorkPage",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    page: T.text({ maxBytes: 40 }),
    title: T.text({ maxBytes: 256 }),
    source: T.text({ maxBytes: 128 }),
    definition: T.text({ maxBytes: 64 }),
    content: T.text({ maxBytes: 64 }),
    size: T.int({ lo: 1, hi: 24 }),
    bindings: T.list(T.record({
      action: T.text({ maxBytes: 128 }),
      origin: T.enum(["record","setup","import"]),
      destination: T.enum(["record","queue"]),
      targets: T.int({ lo: 1, hi: 32 }),
      schema: T.text({ maxBytes: 64 }),
    }), { maxLen: 24 }),
  },
  invariants: {
    named_work_page: p => E.and(E.gt(E.len(p.page), 0), E.gt(E.len(p.title), 0)),
    installed_definition: p => E.and(E.gt(E.len(p.source), 0), E.eq(E.len(p.definition), 64)),
    page_revision: p => E.eq(E.len(p.content), 64),
    bound_actions: p => E.fold(p.bindings, E.bool(true), (ok,b) =>
      ok && E.and(E.gt(E.len(b.action), 0), E.eq(E.len(b.schema), 64))),
    selected_subject: p => E.gt(E.fold(p.bindings, 0, (n,b) => n + (b.origin === "record" ? 1 : 0)), 0),
    return_after_setup: p => E.fold(p.bindings, true, (ok,b) =>
      ok && (b.origin === "record" || b.destination === "queue")),
  },
})

export const admitWorkPage = Norn.action(studio, {
  access: "studio.page_author",
  id: "admit_work_page", produces: { change: WorkPage },
  input: {
    id: WorkPage.properties.id,
    page: WorkPage.properties.page, title: WorkPage.properties.title,
    source: WorkPage.properties.source, definition: WorkPage.properties.definition,
    content: WorkPage.properties.content, size: WorkPage.properties.size, bindings: WorkPage.properties.bindings,
  },
  decide: ctx => ({ write: { change: {
    id: ctx.input.id, code: ctx.input.page, label: ctx.input.title,
    page: ctx.input.page, title: ctx.input.title, source: ctx.input.source,
    definition: ctx.input.definition, content: ctx.input.content,
    size: ctx.input.size, bindings: ctx.input.bindings,
  } } }),
})
