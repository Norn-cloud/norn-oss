import { E, Norn, T } from "@norn/authoring/v2"
import { presetId, studio } from "./preset.norn.ts"

export const designer = Norn.access(studio, { id: "designer", roles: ["designer"] })

export const Shell = Norn.object(studio, {
  name: "Shell",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  properties: {
    id: presetId,
    code: T.text({ maxBytes: 40 }),
    label: T.text({ maxBytes: 256 }),
    spaces: T.list(T.record({
      id: T.enum(["operations","studio"]), title: T.text({ maxBytes: 128 }), label: T.text({ maxBytes: 128 }),
      short: T.text({ maxBytes: 48 }), icon: T.enum(["chart","layers","list"]),
      tone: T.enum(["indigo","violet","sky","emerald","amber","rose"]),
      apps: T.list(T.record({
        id: T.enum(["purchasing","collections","dashboards","lake","ontology","mapper","flows","connections"]),
        label: T.text({ maxBytes: 128 }),
        icon: T.enum(["layers","timer","chart","list","adjust","activity","link"]),
        tone: T.enum(["indigo","violet","sky","emerald","amber","rose"]),
        summary: T.enum(["none","purchases","balance","datasets","fields"]),
        pages: T.list(T.record({
          id: T.text({ maxBytes: 64 }), label: T.text({ maxBytes: 128 }), short: T.text({ maxBytes: 48 }),
          icon: T.enum(["chart","layers","list","timer","checkmark","bookmark","adjust","activity","link"]),
          tone: T.enum(["indigo","violet","sky","emerald","amber","rose"]),
          view: T.enum(["summary","orders","flagged","outstanding","paid","drafts","saved","views","datasets","ontology","mappings","lineage","flows","connectors"]),
          source: T.enum(["orderBook","localScreens","saved","installedViews","workspaceMaps","ontology","automationCatalog","connectorCatalog"]),
          presentation: T.enum(["dashboard","list-detail","gallery","timeline"]),
          audience: T.enum(["both","preview","session"]),
        }),{ maxLen: 13 }),
      }),{ maxLen: 8 }),
    }),{ maxLen: 2 }),
    record_sections: T.list(T.enum(["Overview","History","Lineage","Rules"]),{ maxLen: 4 }),
    pills: T.int({ lo: 1, hi: 6 }), cards: T.int({ lo: 1, hi: 6 }), preview: T.int({ lo: 1, hi: 24 }), graph: T.int({ lo: 1, hi: 200 }),
  },
  invariants: {
    operations_space: s => E.eq(E.fold(s.spaces,0,(n,space) => n + (space.id === "operations" ? 1 : 0)),1),
    studio_space: s => E.eq(E.fold(s.spaces,0,(n,space) => n + (space.id === "studio" ? 1 : 0)),1),
    populated_spaces: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,E.and(E.gt(E.len(space.apps),0),E.gt(E.len(space.label),0)))),
    populated_apps: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,E.bool(true),(ready,app) => E.and(ready,E.and(E.gt(E.len(app.pages),0),E.gt(E.len(app.label),0)))))),
    named_pages: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,E.bool(true),(ready,app) => E.and(ready,
        E.fold(app.pages,E.bool(true),(valid,page) => E.and(valid,E.and(E.gt(E.len(page.id),0),E.gt(E.len(page.label),0)))))))),
    summary_source: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,true,(ready,app) => ready && (app.id === "purchasing" ? app.summary === "purchases" :
        app.id === "collections" ? app.summary === "balance" : app.id === "lake" ? app.summary === "datasets" :
        app.id === "mapper" ? app.summary === "fields" : app.summary === "none")))),
    app_scope: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,true,(ready,app) => ready && ((space.id === "operations") ===
        (app.id === "purchasing" || app.id === "collections" || app.id === "dashboards"))))),
    ontology_app: s => E.eq(E.fold(s.spaces,0,(n,space) =>
      n + E.fold(space.apps,0,(m,app) => m + (app.id === "ontology" ? 1 : 0))),1),
    ontology_destination: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,true,(ready,app) => ready &&
        (app.id !== "ontology" || E.eq(E.len(app.pages),1)) &&
        E.fold(app.pages,true,(valid,page) => valid && ((app.id === "ontology") === (page.view === "ontology")))))),
    collection_views: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,E.bool(true),(ready,app) => E.and(ready,
        E.fold(app.pages,true,(valid,page) => valid && (page.presentation === "dashboard" ?
          page.view === "summary" || page.view === "drafts" || page.view === "saved" :
          page.presentation === "gallery" ? page.view === "datasets" :
          page.presentation === "timeline" ? page.view === "lineage" :
          page.view === "views" || page.view === "ontology" || page.view === "orders" || page.view === "flagged" || page.view === "outstanding" ||
          page.view === "paid" || page.view === "mappings" || page.view === "connectors" || page.view === "flows")))))),
    audience: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,E.bool(true),(ready,app) => E.and(ready,
        E.fold(app.pages,true,(valid,page) => valid && (page.view === "drafts" ? page.audience === "preview" :
          page.view === "saved" || page.view === "views" ? page.audience === "session" : page.audience === "both")))))),
    source_binding: s => E.fold(s.spaces,E.bool(true),(ok,space) => E.and(ok,
      E.fold(space.apps,E.bool(true),(ready,app) => E.and(ready,
        E.fold(app.pages,true,(valid,page) => valid && (page.view === "drafts" ? page.source === "localScreens" :
          page.view === "saved" ? page.source === "saved" :
          page.view === "views" ? page.source === "installedViews" :
          page.view === "ontology" ? page.source === "ontology" :
          page.view === "datasets" || page.view === "lineage" || page.view === "mappings" ? page.source === "workspaceMaps" :
          page.view === "flows" ? page.source === "automationCatalog" :
          page.view === "connectors" ? page.source === "connectorCatalog" : page.source === "orderBook")))))),
    record_overview: s => E.eq(E.fold(s.record_sections,0,(n,id) => n + (id === "Overview" ? 1 : 0)),1),
    record_history: s => E.eq(E.fold(s.record_sections,0,(n,id) => n + (id === "History" ? 1 : 0)),1),
    record_lineage: s => E.eq(E.fold(s.record_sections,0,(n,id) => n + (id === "Lineage" ? 1 : 0)),1),
    record_rules: s => E.eq(E.fold(s.record_sections,0,(n,id) => n + (id === "Rules" ? 1 : 0)),1),
  },
})

export const configure = Norn.action(studio, {
  access: "studio.designer",
  id: "configure_shell", produces: { change: Shell },
  input: {
    id: Shell.properties.id,
    spaces: Shell.properties.spaces, record_sections: Shell.properties.record_sections,
    pills: Shell.properties.pills, cards: Shell.properties.cards, preview: Shell.properties.preview, graph: Shell.properties.graph,
  },
  decide: ctx => ({write: {change: {
    id: ctx.input.id, code: "shell", label: "Workspace navigation",
    spaces: ctx.input.spaces, record_sections: ctx.input.record_sections,
    pills: ctx.input.pills, cards: ctx.input.cards, preview: ctx.input.preview, graph: ctx.input.graph,
  }}}),
})
