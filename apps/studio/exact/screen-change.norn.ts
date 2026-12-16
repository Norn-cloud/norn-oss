import { E, Norn, T } from "@norn/authoring/v2"

export const studio = Norn.domain({
  namespace: "studio",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "studio.author",
})

export const author = Norn.access(studio, { id: "author", roles: ["designer"] })

export const ScreenChange = Norn.object(studio, {
  name: "ScreenChange",
  implements: ["studio.Revision"],
  properties: {
    screen: T.text({ maxBytes: 40 }),
    content: T.text({ maxBytes: 64 }),
    bindings: T.text({ maxBytes: 64 }),
    base: T.int({ lo: 0, hi: 2147483646 }),
    parent: T.int({ lo: 0, hi: 2147483646 }),
    revision: T.int({ lo: 1, hi: 2147483647 }),
    mode: T.enum(["apply", "merge"]),
    bands: T.int({ lo: 1, hi: 12 }),
    width: T.int({ lo: 0, hi: 6 }),
    card_limit: T.int({ lo: 1, hi: 6 }),
    collections: T.int({ lo: 0, hi: 1 }),
    tables: T.int({ lo: 0, hi: 1 }),
    metrics: T.int({ lo: 0, hi: 4 }),
    tiles: T.int({ lo: 0, hi: 4 }),
    drawer_position: T.int({ lo: 0, hi: 24 }),
    charts: T.int({ lo: 0, hi: 1 }),
    drawers: T.int({ lo: 0, hi: 1 }),
    reviews: T.int({ lo: 0, hi: 1 }),
  },
  invariants: {
    one_revision: change => E.eq(E.sub(change.revision, change.parent), 1),
    current_or_merged: change => E.or(E.eq(change.base, change.parent),
      E.and(E.eq(change.mode, "merge"), E.and(E.gt(change.base, 0), E.lt(change.base, change.parent)))),
    retained_base: change => E.le(E.sub(change.parent, change.base), 31),
    collection_tables: change => E.eq(change.collections, change.tables),
    metric_count: change => E.eq(change.metrics, change.tiles),
    drawer_first: change => E.eq(change.drawer_position, change.drawers),
    bounded_metrics: change => E.le(change.width, change.card_limit),
  },
})

export const admit = Norn.action(studio, {
  id: "admit",
  produces: { change: ScreenChange },
  input: {
    screen: ScreenChange.properties.screen, content: ScreenChange.properties.content,
    bindings: ScreenChange.properties.bindings, base: ScreenChange.properties.base,
    parent: ScreenChange.properties.parent, revision: ScreenChange.properties.revision,
    mode: ScreenChange.properties.mode, bands: ScreenChange.properties.bands,
    width: ScreenChange.properties.width, card_limit: ScreenChange.properties.card_limit,
    tables: ScreenChange.properties.tables, drawer_position: ScreenChange.properties.drawer_position,
    metrics: ScreenChange.properties.metrics, tiles: ScreenChange.properties.tiles,
    collections: ScreenChange.properties.collections, charts: ScreenChange.properties.charts,
    drawers: ScreenChange.properties.drawers, reviews: ScreenChange.properties.reviews,
  },
  decide: ctx => ({ write: { change: {
    screen: ctx.input.screen, content: ctx.input.content, bindings: ctx.input.bindings,
    base: ctx.input.base, parent: ctx.input.parent, revision: ctx.input.revision, mode: ctx.input.mode,
    bands: ctx.input.bands, width: ctx.input.width, card_limit: ctx.input.card_limit,
    tables: ctx.input.tables, drawer_position: ctx.input.drawer_position,
    metrics: ctx.input.metrics, tiles: ctx.input.tiles,
    collections: ctx.input.collections, charts: ctx.input.charts,
    drawers: ctx.input.drawers, reviews: ctx.input.reviews,
  } } }),
})
