import { E, Norn, T } from "@norn/authoring/v2"
import { presetId, studio } from "./preset.norn.ts"

export const explorerAuthor = Norn.access(studio, { id: "explorer_author", roles: ["designer"] })

const tab = T.record({
  id: T.enum(["Relationships", "Fields", "Records", "Lineage"]),
  label: T.text({ maxBytes: 64 }),
  icon: T.enum(["layers"]),
  tone: T.enum(["violet"]),
})
const grouping = T.record({
  id: T.enum(["Links", "Source"]),
  label: T.text({ maxBytes: 64 }),
  short: T.text({ maxBytes: 32 }),
  icon: T.enum(["layers"]),
  tone: T.enum(["violet"]),
})
const family = T.record({
  id: T.enum(["customer", "customers", "party", "order", "orders", "orderline", "delivery", "holding", "item", "timeentry", "expense"]),
  tone: T.enum(["violet", "emerald", "indigo", "amber", "rose", "sky", "gold"]),
})

export const Explorer = Norn.object(studio, {
  name: "Explorer",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    modes: T.list(T.enum(["Object types", "Map"]), { maxLen: 2 }),
    tabs: T.list(tab, { maxLen: 4 }),
    groupings: T.list(grouping, { maxLen: 2 }),
    palette: T.list(T.enum(["violet", "emerald", "indigo", "amber", "rose", "sky", "gold"]), { maxLen: 7 }),
    families: T.list(family, { maxLen: 11 }),
    selection: T.enum(["owned_or_managed", "connected_then_first", "first"]),
    graph_limit: T.int({ lo: 1, hi: 200 }),
  },
  invariants: {
    types_mode: config => E.eq(E.fold(config.modes, 0, (n, mode) => n + (mode === "Object types" ? 1 : 0)), 1),
    map_mode: config => E.eq(E.fold(config.modes, 0, (n, mode) => n + (mode === "Map" ? 1 : 0)), 1),
    tab_count: config => E.eq(E.len(config.tabs), 4),
    relationships_tab: config => E.eq(E.fold(config.tabs, 0, (n, item) => n + (item.id === "Relationships" && item.label === "Relationships" ? 1 : 0)), 1),
    fields_tab: config => E.eq(E.fold(config.tabs, 0, (n, item) => n + (item.id === "Fields" && item.label === "Fields" ? 1 : 0)), 1),
    records_tab: config => E.eq(E.fold(config.tabs, 0, (n, item) => n + (item.id === "Records" && item.label === "Records" ? 1 : 0)), 1),
    lineage_tab: config => E.eq(E.fold(config.tabs, 0, (n, item) => n + (item.id === "Lineage" && item.label === "Mappings" ? 1 : 0)), 1),
    grouping_count: config => E.eq(E.len(config.groupings), 2),
    links_group: config => E.eq(E.fold(config.groupings, 0, (n, item) => n + (item.id === "Links" && item.label === "By links" && item.short === "Links" ? 1 : 0)), 1),
    source_group: config => E.eq(E.fold(config.groupings, 0, (n, item) => n + (item.id === "Source" && item.label === "By source" && item.short === "Source" ? 1 : 0)), 1),
    palette_count: config => E.eq(E.len(config.palette), 7),
    palette_violet: config => E.eq(E.fold(config.palette, 0, (n, tone) => n + (tone === "violet" ? 1 : 0)), 1),
    palette_emerald: config => E.eq(E.fold(config.palette, 0, (n, tone) => n + (tone === "emerald" ? 1 : 0)), 1),
    palette_indigo: config => E.eq(E.fold(config.palette, 0, (n, tone) => n + (tone === "indigo" ? 1 : 0)), 1),
    palette_amber: config => E.eq(E.fold(config.palette, 0, (n, tone) => n + (tone === "amber" ? 1 : 0)), 1),
    palette_rose: config => E.eq(E.fold(config.palette, 0, (n, tone) => n + (tone === "rose" ? 1 : 0)), 1),
    palette_sky: config => E.eq(E.fold(config.palette, 0, (n, tone) => n + (tone === "sky" ? 1 : 0)), 1),
    palette_gold: config => E.eq(E.fold(config.palette, 0, (n, tone) => n + (tone === "gold" ? 1 : 0)), 1),
    family_count: config => E.eq(E.len(config.families), 11),
    family_customer: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "customer" ? 1 : 0)), 1),
    family_customers: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "customers" ? 1 : 0)), 1),
    family_party: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "party" ? 1 : 0)), 1),
    family_order: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "order" ? 1 : 0)), 1),
    family_orders: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "orders" ? 1 : 0)), 1),
    family_orderline: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "orderline" ? 1 : 0)), 1),
    family_delivery: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "delivery" ? 1 : 0)), 1),
    family_holding: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "holding" ? 1 : 0)), 1),
    family_item: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "item" ? 1 : 0)), 1),
    family_timeentry: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "timeentry" ? 1 : 0)), 1),
    family_expense: config => E.eq(E.fold(config.families, 0, (n, item) => n + (item.id === "expense" ? 1 : 0)), 1),
  },
})

export const configureExplorer = Norn.action(studio, {
  access: "studio.explorer_author",
  id: "configure_explorer",
  produces: { change: Explorer },
  input: {
    id: Explorer.properties.id,
    modes: Explorer.properties.modes,
    tabs: Explorer.properties.tabs,
    groupings: Explorer.properties.groupings,
    palette: Explorer.properties.palette,
    families: Explorer.properties.families,
    selection: Explorer.properties.selection,
    graph_limit: Explorer.properties.graph_limit,
  },
  decide: ctx => ({
    write: {
      change: {
        id: ctx.input.id, code: "explorer", label: "Object explorer",
        modes: ctx.input.modes,
        tabs: ctx.input.tabs,
        groupings: ctx.input.groupings,
        palette: ctx.input.palette,
        families: ctx.input.families,
        selection: ctx.input.selection,
        graph_limit: ctx.input.graph_limit,
      },
    },
  }),
})
