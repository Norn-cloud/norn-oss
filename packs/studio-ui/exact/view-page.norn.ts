import { E, Norn, T } from "@norn/authoring/v2"

import { presetId, studio } from "./preset.norn.ts"

export const ViewPage = Norn.object(studio, {
  name: "ViewPage",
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
    widgets: T.list(T.record({
      kind: T.enum(["metrics", "chart", "timeline", "calendar", "roster", "gallery"]),
      view: T.text({ maxBytes: 128 }),
      schema: T.text({ maxBytes: 64 }),
    }), { maxLen: 24 }),
  },
  invariants: {
    named_view_page: p => E.and(
      E.and(E.gt(E.len(p.id), 0), E.eq(E.len(E.trim(p.id)), E.len(p.id))),
      E.and(
        E.and(E.gt(E.len(p.page), 0), E.eq(E.len(E.trim(p.page)), E.len(p.page))),
        E.gt(E.len(E.trim(p.title)), 0),
      ),
    ),
    installed_definition: p => E.and(
      E.and(E.ge(E.len(p.source), 3), E.eq(E.len(E.trim(p.source)), E.len(p.source))),
      E.eq(E.len(E.trim(p.definition)), 64),
    ),
    page_revision: p => E.eq(E.len(E.trim(p.content)), 64),
    populated_widgets: p => E.and(E.gt(E.len(p.widgets), 0), E.le(E.len(p.widgets), 24)),
    bound_widgets: p => E.fold(p.widgets, E.bool(true), (ok, w) =>
      ok && E.and(
        E.and(E.ge(E.len(w.view), 3), E.eq(E.len(E.trim(w.view)), E.len(w.view))),
        E.eq(E.len(E.trim(w.schema)), 64),
      )),
  },
})

export const admitViewPage = Norn.action(studio, {
  access: "studio.page_author",
  id: "admit_view_page",
  produces: { change: ViewPage },
  input: {
    id: ViewPage.properties.id,
    page: ViewPage.properties.page,
    title: ViewPage.properties.title,
    source: ViewPage.properties.source,
    definition: ViewPage.properties.definition,
    content: ViewPage.properties.content,
    widgets: ViewPage.properties.widgets,
  },
  decide: ctx => ({
    write: {
      change: {
        id: ctx.input.id,
        code: ctx.input.page,
        label: ctx.input.title,
        page: ctx.input.page,
        title: ctx.input.title,
        source: ctx.input.source,
        definition: ctx.input.definition,
        content: ctx.input.content,
        widgets: ctx.input.widgets,
      },
    },
  }),
})
