import type { Html } from "@effect/ui/html"

import { layered } from "#domain/GraphLayout"
import type { Catalog, Concept } from "../../../lib/catalog.ts"
import { AppRoute } from "../../routes.ts"
import { GraphCanvas, nodeStyle, type GraphEdgeView } from "./GraphCanvas.ts"

const SIZE = { nodeWidth: 220, nodeHeight: 64, gapX: 40, gapY: 90 }

const words = (id: string): string => id.replaceAll("_", " ")

export const modelGraphOf = (catalog: Catalog) => {
  const types = catalog.concepts.filter(({ definition }) => definition === "object type")
  const names = new Set(types.map(({ name }) => name))
  const links = types.flatMap((concept) =>
    concept.relationships.filter(({ target }) => names.has(target)).map((relationship) => ({ id: `${concept.name}.${relationship.id}`, from: concept.name, to: relationship.target, label: `${words(relationship.id)} (${relationship.count})` })),
  )
  return {
    types,
    layout: layered(types.map((concept) => ({ id: concept.name, order: concept.title })), links, SIZE),
    edges: new Map<string, GraphEdgeView>(links.map(({ id, label }) => [id, { id, label, emphasis: "normal" }])),
  }
}

const TypeCard = <M>(h: Html.H<M>, concept: Concept, style: { readonly left: string; readonly top: string }) => {
  const systems = [...new Set(concept.feeds.map(({ system }) => system))]
  const facts = `${concept.fields.length} facts · ${concept.relationships.length} links${systems.length > 0 ? ` · ${systems.join(", ")}` : ""}`
  return h.a
    .key(concept.name)
    .attr("href", AppRoute.SourceConcept.href({ params: { concept: concept.name } }))
    .attr("data-graph-node", concept.name)
    .attr("aria-label", `${concept.title}: ${facts}`)
    .class("absolute flex flex-col justify-center gap-0.5 rounded-(--radius-row) border border-(--panel-border) bg-card px-3.5 shadow-(--panel-shadow) outline-none transition-shadow hover:shadow-popup focus-visible:outline-2 focus-visible:outline-ring")
    .style({ ...style, width: `${SIZE.nodeWidth}px`, height: `${SIZE.nodeHeight}px` })
    .children(
      h.span.attr("lang", concept.titleLang).class("truncate text-body text-foreground").children(concept.title),
      h.span.class("truncate text-meta text-muted-foreground").children(facts),
    )
}

export const ModelGraph = <M>(h: Html.H<M>, options: { readonly catalog: Catalog; readonly label?: string }) => {
  const graph = modelGraphOf(options.catalog)
  return GraphCanvas(h, {
    label: options.label ?? "The business model: each object type and the links it declares",
    layout: graph.layout,
    fitKey: graph.types.map(({ name }) => name).join("|"),
    edges: graph.edges,
    nodes: graph.types.flatMap((concept) => {
      const style = nodeStyle(graph.layout, concept.name)
      return style === null ? [] : [TypeCard(h, concept, style)]
    }),
  })
}
