import { E, Norn, T } from "@norn/authoring/v2"
import { presetId, studio } from "./preset.norn.ts"

export const author = Norn.access(studio, { id: "author", roles: ["designer"] })

export const ScreenChange = Norn.object(studio, {
  name: "ScreenChange",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    screen: T.text({ maxBytes: 40 }),
    title: T.text({ maxBytes: 256 }),
    accent: T.enum(["norn", "indigo", "emerald", "violet", "amber"]),
    layout: T.list(T.record({
      kind: T.enum(["drawer", "heading", "chart", "row", "note", "review", "orders"]),
      place: T.enum(["single", "left", "right"]),
      label: T.text({ maxBytes: 960 }),
      filter: T.enum(["none", "all", "open", "flagged"]),
      keys: T.list(T.enum(["total", "due", "received", "unpaid"]), { maxLen: 4 }),
    }), { maxLen: 24 }),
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
    named_screen: change => E.and(E.gt(E.len(change.screen), 0), E.gt(E.len(change.title), 0)),
    band_count: change => E.eq(change.bands, E.fold(change.layout, 0, (n, block) => n + (block.place === "right" ? 0 : 1))),
    paired_columns: change => E.eq(E.fold(change.layout, 0, (state, block) =>
      state === 2 ? 2 : state === 1 ? (block.place === "right" ? 0 : 2) :
        block.place === "right" ? 2 : block.place === "left" ? 1 : 0), 0),
    labels: change => E.fold(change.layout, E.bool(true), (ok, block) =>
      ok && (block.kind === "heading" || block.kind === "note" ? E.gt(E.len(block.label), 0) : E.eq(E.len(block.label), 0))),
    table_filter: change => E.fold(change.layout, true, (ok, block) =>
      ok && (block.kind === "orders" ? block.filter !== "none" : block.filter === "none")),
    metric_binding: change => E.eq(change.metrics, E.fold(change.layout, E.int(0), (n, block) => E.add(n, E.len(block.keys)))),
    metric_source: change => E.fold(change.layout, E.bool(true), (ok, block) =>
      ok && (block.kind === "row" ? E.gt(E.len(block.keys), 0) : E.eq(E.len(block.keys), 0))),
    unique_total: change => E.le(E.fold(change.layout, E.int(0), (count, block) =>
      E.add(count, E.fold(block.keys, 0, (n, key) => n + (key === "total" ? 1 : 0)))), 1),
    unique_due: change => E.le(E.fold(change.layout, E.int(0), (count, block) =>
      E.add(count, E.fold(block.keys, 0, (n, key) => n + (key === "due" ? 1 : 0)))), 1),
    unique_received: change => E.le(E.fold(change.layout, E.int(0), (count, block) =>
      E.add(count, E.fold(block.keys, 0, (n, key) => n + (key === "received" ? 1 : 0)))), 1),
    unique_unpaid: change => E.le(E.fold(change.layout, E.int(0), (count, block) =>
      E.add(count, E.fold(block.keys, 0, (n, key) => n + (key === "unpaid" ? 1 : 0)))), 1),
    chart_count: change => E.eq(change.charts, E.fold(change.layout, 0, (n, block) => n + (block.kind === "chart" ? 1 : 0))),
    review_count: change => E.eq(change.reviews, E.fold(change.layout, 0, (n, block) => n + (block.kind === "review" ? 1 : 0))),
    drawer_count: change => E.eq(change.drawers, E.fold(change.layout, 0, (n, block) => n + (block.kind === "drawer" ? 1 : 0))),
    drawer_slot: change => E.ge(E.fold(change.layout, 0, (position, block) =>
      block.kind === "drawer" && (position !== 0 || block.place !== "single") ? -1 : position < 0 ? -1 : 1), 0),
    table_binding: change => E.eq(change.collections, E.fold(change.layout, 0, (n, block) => n + (block.kind === "orders" ? 1 : 0))),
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
    id: ScreenChange.properties.id,
    screen: ScreenChange.properties.screen, content: ScreenChange.properties.content,
    title: ScreenChange.properties.title, accent: ScreenChange.properties.accent, layout: ScreenChange.properties.layout,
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
    id: ctx.input.id, code: ctx.input.screen, label: ctx.input.title,
    screen: ctx.input.screen, content: ctx.input.content, bindings: ctx.input.bindings,
    title: ctx.input.title, accent: ctx.input.accent, layout: ctx.input.layout,
    base: ctx.input.base, parent: ctx.input.parent, revision: ctx.input.revision, mode: ctx.input.mode,
    bands: ctx.input.bands, width: ctx.input.width, card_limit: ctx.input.card_limit,
    tables: ctx.input.tables, drawer_position: ctx.input.drawer_position,
    metrics: ctx.input.metrics, tiles: ctx.input.tiles,
    collections: ctx.input.collections, charts: ctx.input.charts,
    drawers: ctx.input.drawers, reviews: ctx.input.reviews,
  } } }),
})
