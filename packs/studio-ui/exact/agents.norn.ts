import { E, Norn, T } from "@norn/authoring/v2"

import { presetId, studio } from "./preset.norn.ts"

export const agentsAuthor = Norn.access(studio, { id: "agents_author", grants: { designer: ["studio.configure_agents"] } })

const Tool = T.record({
  name: T.enum(["norn_pages", "norn_open_page", "norn_order_metrics", "norn_search_types",
    "norn_type_detail", "norn_dashboard", "norn_preview_page",
    "norn_board_read", "norn_board_claim", "norn_board_proposal", "norn_board_wait"]),
  source: T.enum(["catalog", "orderBook", "ontology", "localScreens", "previewPage", "board"]),
  effect: T.enum(["read", "navigate", "propose", "claim"]),
  input: T.enum(["none", "destination", "query", "type", "proposal", "thread", "decision", "cursor"]),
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
    tools: T.list(Tool, { maxLen: 11 }),
  },
  invariants: {
    complete_catalog: catalog => E.eq(E.len(catalog.tools), 11),
    named_tools: catalog => E.fold(catalog.tools, true, (ok, t) =>
      ok && E.gt(E.len(t.title), 0) && E.gt(E.len(t.description), 0)),
    remote_effects: catalog => E.fold(catalog.tools, true, (ok, t) =>
      ok && (!t.remote || t.source === "board" || (t.effect === "read" && !t.preview_only))),
    proposal_sources: catalog => E.fold(catalog.tools, true, (ok, t) =>
      ok && (t.effect !== "propose" || t.source === "board" || (t.preview_only && !t.remote && t.source === "previewPage"))),
    board_read: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_board_read" && t.source === "board" && t.effect === "read" &&
        t.input === "thread" && !t.preview_only && t.remote ? 1 : 0)), 1),
    board_claim: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_board_claim" && t.source === "board" && t.effect === "claim" &&
        t.input === "thread" && !t.preview_only && t.remote ? 1 : 0)), 1),
    board_proposal: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_board_proposal" && t.source === "board" && t.effect === "propose" &&
        t.input === "decision" && !t.preview_only && t.remote ? 1 : 0)), 1),
    board_wait: catalog => E.eq(E.fold(catalog.tools, 0, (n, t) => n +
      (t.name === "norn_board_wait" && t.source === "board" && t.effect === "read" &&
        t.input === "cursor" && !t.preview_only && t.remote ? 1 : 0)), 1),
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
