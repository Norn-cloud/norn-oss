import { E, Norn, T } from "@norn/authoring/v2"

import { presetId, studio } from "./preset.norn.ts"

export const agentsAuthor = Norn.access(studio, { id: "agents_author", roles: ["designer"] })

const Tool = T.record({
  name: T.enum(["norn_pages", "norn_open_page", "norn_order_metrics", "norn_search_types",
    "norn_type_detail", "norn_dashboard", "norn_preview_page"]),
  source: T.enum(["catalog", "orderBook", "ontology", "localScreens", "previewPage"]),
  effect: T.enum(["read", "navigate", "propose"]),
  input: T.enum(["none", "destination", "query", "type", "proposal"]),
  preview_only: T.bool(),
  remote: T.bool(),
  title: T.text({ maxBytes: 96 }),
  description: T.text({ maxBytes: 384 }),
})

export const AgentCatalog = Norn.object(studio, {
  name: "AgentCatalog",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    tools: T.list(Tool, { maxLen: 7 }),
  },
  invariants: {
    complete_catalog: catalog => E.eq(E.len(catalog.tools), 7),
    named_tools: catalog => E.fold(catalog.tools, true, (ok, t) =>
      ok && E.gt(E.len(t.title), 0) && E.gt(E.len(t.description), 0)),
    remote_reads: catalog => E.fold(catalog.tools, true, (ok, t) =>
      ok && (!t.remote || (t.effect === "read" && !t.preview_only))),
    local_proposals: catalog => E.fold(catalog.tools, true, (ok, t) =>
      ok && (t.effect !== "propose" || (t.preview_only && !t.remote && t.source === "previewPage"))),
    pages: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_pages" && t.source === "catalog" && t.effect === "read" &&
        t.input === "none" && !t.preview_only && t.remote ? 1 : 0)), 1),
    navigate: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_open_page" && t.source === "catalog" && t.effect === "navigate" &&
        t.input === "destination" && !t.preview_only && !t.remote ? 1 : 0)), 1),
    purchasing: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_order_metrics" && t.source === "orderBook" && t.effect === "read" &&
        t.input === "none" && !t.preview_only && t.remote ? 1 : 0)), 1),
    search_types: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_search_types" && t.source === "ontology" && t.effect === "read" &&
        t.input === "query" && !t.preview_only && t.remote ? 1 : 0)), 1),
    type_detail: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_type_detail" && t.source === "ontology" && t.effect === "read" &&
        t.input === "type" && !t.preview_only && t.remote ? 1 : 0)), 1),
    inspect_draft: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_dashboard" && t.source === "localScreens" && t.effect === "read" &&
        t.input === "destination" && t.preview_only && !t.remote ? 1 : 0)), 1),
    stage_draft: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_preview_page" && t.source === "previewPage" && t.effect === "propose" &&
        t.input === "proposal" && t.preview_only && !t.remote ? 1 : 0)), 1),
  },
})

export const configureAgents = Norn.action(studio, {
  access: "studio.agents_author",
  id: "configure_agents",
  produces: { change: AgentCatalog },
  input: { id: AgentCatalog.properties.id, tools: AgentCatalog.properties.tools },
  decide: ctx => ({ write: { change: {
    id: ctx.input.id, code: "agents", label: "Agent tools", tools: ctx.input.tools,
  } } }),
})
