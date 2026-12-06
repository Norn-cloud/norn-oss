import { Component, Head, UiSchema, type View } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowLeft, ArrowRight, Database, ExternalLink, Map as MapIcon, Search, Waypoints, X } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { clip, layered, type Layout } from "#domain/GraphLayout"
import type { Inbox } from "#domain/Inbox"
import {
  SEMANTIC_LENSES,
  buildSemanticMap,
  islandMatchesLens,
  nodeMatchesLens,
  nodeMatchesQuery,
  provenanceForNode,
  type MapAttentionTone,
  type NodeProvenanceDossier,
  type SemanticIsland,
  type SemanticLens,
  type SemanticMapAttentionInput,
  type SemanticMapProjection,
  type SemanticNode,
} from "#domain/SemanticMap"
import { GetRecordedDefinitions } from "#queries/Model"
import type { Workspace } from "#domain/Workspace"
import { GetInbox, RetryInbox } from "#queries/Inbox"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Button, EmptyState, Icon, IconButton, LinkButton, PageHeader, Panel, ReadView, Stat, StatStrip, StatusChip, type Tone } from "#ui"
import { catalogOf, lawHeadline } from "../../../lib/catalog.ts"
import type { Artifact } from "../../../lib/wire.ts"
import { GraphCanvas, nodeStyle, type GraphEdgeView } from "../../features/graph/GraphCanvas.ts"
import { AppRoute } from "../../routes.ts"

export const MapLens = Schema.Literals(["all", "flow", "governance", "attention"])
export const MapLayout = Schema.Literals(["graph", "list"])

export const SemanticMapMessage = UiSchema.TaggedEnum({
  PickedLens: { lens: MapLens },
  PickedLayout: { layout: MapLayout },
  UpdatedSearch: { value: Schema.String },
  ClickedIsland: { id: Schema.String },
  ClickedAllIslands: {},
  ClickedType: { id: Schema.String },
  ClickedCloseDossier: {},
  ClickedRetryWorkspace: {},
  ClickedRetryInbox: {},
})
export type SemanticMapMessage = typeof SemanticMapMessage.Type

const Msg = SemanticMapMessage

type H = Html.H<SemanticMapMessage>

const ATTENTION_TONE: Readonly<Record<MapAttentionTone, Tone>> = { critical: "danger", warning: "warning", none: "success", unknown: "neutral" }

const atLeast = (count: number, approximate: boolean): string => `${count}${approximate ? "+" : ""}`

const plural = (count: number, one: string, many: string): string => `${count} ${count === 1 ? one : many}`

const nodeAttentionWords = (node: SemanticNode): string => {
  const parts = [
    node.ruleHoldings > 0 ? `${atLeast(node.ruleHoldings, node.ruleHoldingsApproximate)} ${node.ruleHoldings === 1 && !node.ruleHoldingsApproximate ? "holding" : "holdings"}` : null,
    node.sourceErrors > 0 ? `${atLeast(node.sourceErrors, node.sourceErrorsApproximate)} sync ${node.sourceErrors === 1 && !node.sourceErrorsApproximate ? "error" : "errors"}` : null,
  ].filter((part) => part !== null)
  if (parts.length > 0) return parts.join(" · ")
  return node.attention === "none" ? "No open alerts" : "Alerts not known"
}

const islandStatus = (island: SemanticIsland, status: SemanticMapAttentionInput["kind"]): string => {
  if (status === "recorded") return "Recorded schema"
  if (status === "loading") return "Loading alerts…"
  if (status === "unavailable") return "Alerts unavailable"
  const holdings = atLeast(island.ruleHoldings, island.ruleHoldingsApproximate)
  const sync = atLeast(island.sourceErrors, island.sourceErrorsApproximate)
  if (island.ruleHoldings > 0 && island.sourceErrors > 0) return `${holdings} rule holdings · ${sync} sync`
  if (island.ruleHoldings > 0) return `${holdings} rule ${island.ruleHoldings === 1 ? "holding" : "holdings"}`
  if (island.sourceErrors > 0) return `${sync} sync ${island.sourceErrors === 1 && !island.sourceErrorsApproximate ? "error" : "errors"}`
  return island.attention === "unknown" ? "None in returned slice" : "No open alerts"
}

const Chip = <M>(h: Html.H<M>, tone: MapAttentionTone, words: string) => StatusChip(h, ATTENTION_TONE[tone]).children(words)

const OUTSIDE = "border-dashed opacity-60"

const Pills = <M, V extends string>(h: Html.H<M>, options: { readonly label: string; readonly value: V; readonly items: readonly { readonly id: V; readonly label: string; readonly detail?: string }[]; readonly pick: (value: V) => M }) =>
  h.div.attr("role", "group").attr("aria-label", options.label).class("inline-flex flex-wrap items-center gap-0.5 rounded-full bg-(--well) p-0.5 ring-1 ring-line ring-inset").children(
    options.items.map((item) =>
      h.button
        .key(item.id)
        .attr("type", "button")
        .attr("aria-pressed", item.id === options.value ? "true" : "false")
        .attr("title", item.detail ?? item.label)
        .on("click", () => options.pick(item.id))
        .class("h-7 rounded-full px-3 text-meta text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-card aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-control max-sm:min-h-[44px]")
        .children(item.label),
    ),
  )

const ISLAND_SIZE = { nodeWidth: 260, nodeHeight: 92, gapX: 48, gapY: 96 }
const TYPE_SIZE = { nodeWidth: 220, nodeHeight: 72, gapX: 36, gapY: 88 }

const overviewGraph = (map: SemanticMapProjection) => {
  const layout = layered(
    map.islands.map((island) => ({ id: island.id, order: island.title })),
    map.bridges.map((bridge) => ({ id: bridge.id, from: bridge.fromIsland, to: bridge.toIsland })),
    ISLAND_SIZE,
  )
  const edges = new Map<string, GraphEdgeView>(map.bridges.map((bridge) => [bridge.id, { id: bridge.id, label: plural(bridge.count, "link", "links"), emphasis: "normal" }]))
  return { layout, edges }
}

const islandGraph = (map: SemanticMapProjection, island: SemanticIsland, selected: string | null) => {
  const inIsland = new Set(island.nodes.map(({ id }) => id))
  const neighbours = new Map<string, number>()
  const links: { id: string; from: string; to: string; label: string; touches: boolean }[] = []
  for (const node of island.nodes) {
    for (const relationship of node.concept.relationships) {
      const target = map.nodesById.get(relationship.target)
      if (target === undefined) continue
      const touches = selected !== null && (node.id === selected || target.id === selected)
      if (inIsland.has(target.id)) links.push({ id: `${node.id}.${relationship.id}`, from: node.id, to: target.id, label: relationship.id.replaceAll("_", " "), touches })
      else neighbours.set(target.islandId, (neighbours.get(target.islandId) ?? 0) + 1)
    }
  }
  for (const bridge of map.bridges) {
    if (bridge.toIsland !== island.id) continue
    neighbours.set(bridge.fromIsland, (neighbours.get(bridge.fromIsland) ?? 0) + bridge.count)
  }
  const ghost = (id: string) => `island:${id}`
  const bridgeLinks = [...neighbours.entries()].map(([other, count]) => {
    const outgoing = map.bridges.some((bridge) => bridge.fromIsland === island.id && bridge.toIsland === other)
    return { id: `bridge:${other}`, from: outgoing ? island.nodes.find((node) => node.concept.relationships.some((relationship) => map.nodesById.get(relationship.target)?.islandId === other))?.id ?? ghost(other) : ghost(other), to: outgoing ? ghost(other) : (island.nodes[0]?.id ?? ghost(other)), label: plural(count, "link", "links"), touches: false }
  })
  const layout = layered(
    [...island.nodes.map((node) => ({ id: node.id, order: node.title })), ...[...neighbours.keys()].map((id) => ({ id: ghost(id), order: `~${map.islandsById.get(id)?.title ?? id}` }))],
    [...links, ...bridgeLinks],
    TYPE_SIZE,
  )
  const edges = new Map<string, GraphEdgeView>([
    ...links.map((link): [string, GraphEdgeView] => [link.id, { id: link.id, label: link.label, emphasis: selected === null ? "normal" : link.touches ? "strong" : "faint" }]),
    ...bridgeLinks.map((link): [string, GraphEdgeView] => [link.id, { id: link.id, label: link.label, emphasis: "faint" }]),
  ])
  return { layout, edges, neighbours: [...neighbours.entries()] }
}

const IslandNode = (h: H, options: { readonly island: SemanticIsland; readonly layout: Layout; readonly status: SemanticMapAttentionInput["kind"]; readonly dimmed: boolean }) => {
  const { island } = options
  const style = nodeStyle(options.layout, island.id)
  if (style === null) return null
  return h.button
    .key(island.id)
    .attr("type", "button")
    .attr("data-graph-node", island.id)
    .attr("aria-label", `${island.title}: ${plural(island.nodes.length, "object type", "object types")}, ${islandStatus(island, options.status)}${options.dimmed ? ", outside the current lens" : ""}. Open the island.`)
    .on("click", () => Msg.ClickedIsland({ id: island.id }))
    .class(
      "absolute flex flex-col items-stretch gap-1.5 rounded-(--radius-row) border border-(--panel-border) bg-card px-4 py-3 text-start shadow-(--panel-shadow) outline-none transition-shadow hover:shadow-popup focus-visible:outline-2 focus-visible:outline-ring",
      options.dimmed && OUTSIDE,
      island.attention === "critical" && "border-destructive/45",
    )
    .style({ ...style, width: `${ISLAND_SIZE.nodeWidth}px`, height: `${ISLAND_SIZE.nodeHeight}px` })
    .children(
      h.span.class("flex min-w-0 items-baseline gap-2").children(
        h.span.class("min-w-0 truncate text-body text-foreground").children(island.title),
        h.span.class("ms-auto text-meta text-muted-foreground tabular-nums").children(String(island.nodes.length)),
      ),
      h.span.class("truncate text-meta text-muted-foreground").children(`${island.subtitle} · ${plural(island.lawCount, "law", "laws")}`),
      h.span.class("flex").children(Chip(h, island.attention, islandStatus(island, options.status))),
    )
}

const TypeNode = (h: H, options: { readonly node: SemanticNode; readonly layout: Layout; readonly selected: boolean; readonly dimmed: boolean }) => {
  const { node } = options
  const style = nodeStyle(options.layout, node.id)
  if (style === null) return null
  return h.button
    .key(node.id)
    .attr("type", "button")
    .attr("data-graph-node", node.id)
    .attr("aria-pressed", options.selected ? "true" : "false")
    .attr("aria-label", `${node.title}: ${plural(node.fieldCount, "fact", "facts")}, ${plural(node.relationshipCount, "link", "links")}, ${nodeAttentionWords(node)}${options.dimmed ? ", outside the current lens" : ""}`)
    .on("click", () => Msg.ClickedType({ id: node.id }))
    .class(
      "absolute flex flex-col items-stretch justify-center gap-1 rounded-(--radius-row) border border-(--panel-border) bg-card px-3.5 text-start shadow-(--panel-shadow) outline-none transition-shadow hover:shadow-popup focus-visible:outline-2 focus-visible:outline-ring aria-pressed:border-ring aria-pressed:shadow-popup",
      options.dimmed && OUTSIDE,
    )
    .style({ ...style, width: `${TYPE_SIZE.nodeWidth}px`, height: `${TYPE_SIZE.nodeHeight}px` })
    .children(
      h.span.attr("lang", node.titleLang).class("truncate text-body text-foreground").children(node.title),
      h.span.class("flex min-w-0 items-center gap-2 text-meta text-muted-foreground").children(
        h.span.class("truncate tabular-nums").children(`${node.fieldCount} facts${node.lawCount > 0 ? ` · ${plural(node.lawCount, "law", "laws")}` : ""}`),
        node.attention === "critical" ? h.span.class("ms-auto shrink-0 text-destructive-text").children(clip(nodeAttentionWords(node), 18)) : null,
      ),
    )
}

const NeighbourNode = (h: H, options: { readonly island: SemanticIsland; readonly layout: Layout; readonly links: number }) => {
  const style = nodeStyle(options.layout, `island:${options.island.id}`)
  if (style === null) return null
  return h.button
    .key(`island:${options.island.id}`)
    .attr("type", "button")
    .attr("data-graph-node", options.island.id)
    .attr("aria-label", `${options.island.title}, a neighbouring island with ${plural(options.links, "link", "links")}. Open it.`)
    .on("click", () => Msg.ClickedIsland({ id: options.island.id }))
    .class("absolute flex items-center gap-2 rounded-(--radius-row) border border-dashed border-(--panel-border) bg-card/70 px-3.5 text-start text-body text-muted-foreground outline-none hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring")
    .style({ ...style, width: `${TYPE_SIZE.nodeWidth}px`, height: `${TYPE_SIZE.nodeHeight}px` })
    .children(Icon(h, Waypoints, { class: "size-4" }), h.span.class("min-w-0 truncate").children(options.island.title), Icon(h, ArrowRight, { class: "ms-auto size-3.5 rtl:-scale-x-100" }))
}

const Row = <M>(h: Html.H<M>) => h.li.class("flex min-h-11 min-w-0 flex-wrap items-center gap-x-3 gap-y-1 px-3.5 py-2 text-body")

const IslandCard = (h: H, options: { readonly island: SemanticIsland; readonly status: SemanticMapAttentionInput["kind"]; readonly bridges: number; readonly dimmed: boolean }) => {
  const { island } = options
  const preview = island.nodes.slice(0, 4)
  const overflow = island.nodes.length - preview.length
  return h.article.key(island.id).attr("data-island-id", island.id).class("flex flex-col overflow-hidden rounded-(--radius-panel) border border-(--panel-border) bg-card shadow-(--panel-shadow)", options.dimmed && OUTSIDE).children(
    h.header.class("flex items-start justify-between gap-3 px-4 pt-3 pb-2.5").children(
      h.div.class("min-w-0").children(
        h.h3.class("truncate text-body text-foreground").children(island.title, h.span.class("ms-2 text-meta text-muted-foreground tabular-nums").children(String(island.nodes.length))),
        h.p.class("truncate text-meta text-muted-foreground").children(island.subtitle),
      ),
      Chip(h, island.attention, islandStatus(island, options.status)),
    ),
    h.ul.class("flex-1 divide-y divide-(--well-border) border-t border-(--well-border) bg-(--well)").children(
      preview.map((node) =>
        Row(h).key(node.id).children(
          h.button.attr("type", "button").on("click", () => Msg.ClickedType({ id: node.id })).class("min-w-0 flex-1 truncate text-start text-foreground underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring").children(node.title),
          h.span.class("text-meta text-muted-foreground tabular-nums").children(`${node.fieldCount} facts${node.lawCount > 0 ? ` · ${plural(node.lawCount, "law", "laws")}` : ""}`),
          node.attention === "critical" ? Chip(h, "critical", nodeAttentionWords(node)) : null,
        ),
      ),
      overflow > 0 ? Row(h).key("more").class("text-meta text-muted-foreground").children(`+${plural(overflow, "more object type", "more object types")}`) : null,
    ),
    h.footer.class("flex items-center justify-between gap-2 border-t border-(--well-border) py-1.5 ps-4 pe-2 text-meta text-muted-foreground").children(
      h.span.class("tabular-nums").children(`${plural(island.lawCount, "law", "laws")} · ${plural(options.bridges, "bridge", "bridges")}`),
      Button(h, { onPress: Msg.ClickedIsland({ id: island.id }), variant: "ghost", size: "xs" }).children("Expand island", Icon(h, ArrowRight, { class: "size-3.5 rtl:-scale-x-100" })),
    ),
  )
}

const Dossier = (h: H, dossier: NodeProvenanceDossier) => {
  const { node, island, incoming, outgoing, laws, sourceFeeds } = dossier
  const Section = <C extends View.Children<SemanticMapMessage>>(title: string, count: number | null, body: C) =>
    h.section.class("flex flex-col gap-1.5").children(h.h3.class("flex items-baseline gap-1.5 text-body text-muted-foreground").children(title, count === null ? null : h.span.class("text-meta tabular-nums").children(String(count))), body)
  const List = (items: readonly { readonly key: string; readonly main: string; readonly end?: string; readonly onPress?: SemanticMapMessage }[]) =>
    h.div.class("overflow-hidden rounded-(--radius-well) border border-(--well-border) bg-(--well)").children(
      h.ul.class("divide-y divide-(--well-border)").children(
        items.map((item) =>
          Row(h).key(item.key).children(
            item.onPress === undefined
              ? h.span.class("min-w-0 flex-1 text-pretty").children(item.main)
              : h.button.attr("type", "button").on("click", () => item.onPress).class("min-w-0 flex-1 truncate text-start underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring").children(item.main),
            item.end === undefined ? null : h.span.class("text-meta text-muted-foreground").children(item.end),
          ),
        ),
      ),
    )
  const quiet = (text: string) => h.p.class("text-meta text-muted-foreground").children(text)
  return h.aside.attr("aria-label", `Provenance for ${node.title}`).class("flex flex-col gap-4 rounded-(--radius-panel) border border-(--panel-border) bg-card p-4 shadow-(--panel-shadow) xl:sticky xl:top-4").children(
    h.div.class("flex items-start justify-between gap-2").children(
      h.div.class("min-w-0").children(
        h.a.attr("href", AppRoute.SourceConcept.href({ params: { concept: node.id } })).attr("title", "Inspect the admitted definition").class("inline-flex max-w-full items-center gap-1.5 rounded-(--radius-chip) px-1.5 py-0.5 font-mono text-meta text-muted-foreground ring-1 ring-line ring-inset hover:text-foreground").children(
          h.bdi.class("truncate").children(node.artifactId),
          Icon(h, ExternalLink, { class: "size-3" }),
        ),
        h.h2.attr("lang", node.titleLang).class("mt-1.5 truncate text-heading font-medium text-foreground").children(node.title),
        h.p.class("text-meta text-muted-foreground").children(`Island: ${island.title}`),
      ),
      IconButton(h, { icon: X, label: "Close provenance", onPress: Msg.ClickedCloseDossier(), size: "sm" }),
    ),
    node.summary === undefined ? null : h.p.class("text-body text-muted-foreground").children(node.summary),
    h.div.class("flex flex-wrap gap-2").children(
      LinkButton(h, { href: AppRoute.Records.href({ params: { type: node.id } }), variant: "primary", size: "sm" }).children("Open records", Icon(h, ExternalLink, { class: "size-3.5" })),
      LinkButton(h, { href: AppRoute.SourceConcept.href({ params: { concept: node.id } }), variant: "outline", size: "sm" }).children("Definition"),
    ),
    node.ruleHoldings > 0 ? h.p.class("flex").children(Chip(h, "critical", `${atLeast(node.ruleHoldings, node.ruleHoldingsApproximate)} rule ${node.ruleHoldings === 1 && !node.ruleHoldingsApproximate ? "holding" : "holdings"} in the inbox`)) : null,
    Section(
      "Source feeds",
      sourceFeeds.length,
      [
        sourceFeeds.length === 0
          ? quiet("No external source feed mapped.")
          : List(sourceFeeds.map((feed) => ({ key: `${feed.mappingId ?? feed.system}:${feed.dataset}`, main: `${feed.system} · ${feed.dataset}`, end: `${feed.mappedFields} mapped${feed.gapCount > 0 ? ` · ${plural(feed.gapCount, "gap", "gaps")}` : ""}` }))),
      ],
    ),
    Section(
      "Governing laws",
      laws.length,
      [laws.length === 0 ? quiet("No admitted laws scoped to this type.") : List(laws.slice(0, 6).map((law) => ({ key: law.id, main: lawHeadline(law), end: law.severity === "error" ? "Error" : "Warning" })))],
    ),
    node.markings.length === 0 ? null : Section("Markings", node.markings.length, [h.div.class("flex flex-wrap gap-1.5").children(node.markings.map((marking) => StatusChip(h, "neutral").key(marking).children(marking)))]),
    Section(
      "Connected types",
      incoming.length + outgoing.length,
      [
        incoming.length + outgoing.length === 0
          ? quiet("No declared relationships.")
          : List([
              ...outgoing.map((edge) => ({ key: edge.id, main: edge.targetTitle, end: `→ ${edge.relationshipId.replaceAll("_", " ")}`, onPress: Msg.ClickedType({ id: edge.targetConcept }) })),
              ...incoming.map((edge) => ({ key: `in:${edge.id}`, main: edge.sourceTitle, end: `← ${edge.relationshipId.replaceAll("_", " ")}`, onPress: Msg.ClickedType({ id: edge.sourceConcept }) })),
            ]),
      ],
    ),
  )
}

const attentionOf = (workspace: Workspace, inbox: AsyncResult.AsyncResult<Inbox, unknown>): SemanticMapAttentionInput =>
  workspace._tag === "Recorded"
    ? { kind: "recorded" }
    : AsyncResult.isSuccess(inbox)
      ? { kind: "live", inbox: inbox.value }
      : AsyncResult.isFailure(inbox)
        ? { kind: "unavailable" }
        : { kind: "loading" }

const alertSub = (map: SemanticMapProjection): string => {
  const alerts = map.totals.alerts
  if (map.attentionStatus === "recorded") return "live alerts need a connected cell"
  if (map.attentionStatus === "loading") return "loading live inbox alerts…"
  if (map.attentionStatus === "unavailable" || alerts === null) return "live inbox alerts unavailable"
  if (alerts.ruleHoldings + alerts.sourceErrors > 0) return `${atLeast(alerts.ruleHoldings, alerts.ruleHoldingsApproximate)} rule holdings · ${atLeast(alerts.sourceErrors, alerts.sourceErrorsApproximate)} sync`
  return alerts.bounded ? "none reported within inbox scan bounds" : "no open alerts reported"
}

export const SemanticMapPageNoDeps = Html.component({
  name: "SemanticMapPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({ lens: MapLens, layout: MapLayout, query: Schema.String, island: Schema.NullOr(Schema.String), selected: Schema.NullOr(Schema.String) }),
  message: SemanticMapMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    inbox: { query: GetInbox, args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Live" ? queries.workspace.value.scope : undefined) },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Recorded" ? {} : undefined) },
  },
}).make({
  init: () => ({ lens: "all", layout: "graph", query: "", island: null, selected: null }),
  update: ($, message) =>
    SemanticMapMessage.match(message, {
      PickedLens: ({ lens }) => $.evolve({ lens }),
      PickedLayout: ({ layout }) => $.evolve({ layout }),
      UpdatedSearch: ({ value }) => $.evolve({ query: value }),
      ClickedIsland: ({ id }) => $.evolve({ island: id, selected: null }),
      ClickedAllIslands: () => $.evolve({ island: null }),
      ClickedType: ({ id }) => $.evolve({ selected: id }),
      ClickedCloseDossier: () => $.evolve({ selected: null }),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetryInbox: () => $.run(RetryInbox.make()),
    }),
  head: () => [Head.title("Semantic map")],
  view: (h, model) => {
    const render = (artifacts: readonly Artifact[], workspace: Workspace) => {
      const map = buildSemanticMap(catalogOf(artifacts), attentionOf(workspace, h.queries.inbox))
      if (map.islands.length === 0) {
        return [
          h.div.class("rounded-(--radius-well) border border-line").children(
            EmptyState(h, {
              icon: MapIcon,
              title: "No object types to map yet",
              description: "Connect a source or install a model to explore its islands, bridges and provenance.",
              action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm" }).children("Open sources")],
            }),
          ),
        ]
      }
      const filtering = model.lens !== "all" || model.query.trim() !== ""
      const selectedNode = model.selected === null ? undefined : map.nodesById.get(model.selected)
      const openId = selectedNode !== undefined && model.island !== null && selectedNode.islandId !== model.island ? selectedNode.islandId : model.island
      const island = openId === null ? undefined : map.islandsById.get(openId)
      const dossier = model.selected === null ? null : provenanceForNode(map, model.selected)
      const bridgesOf = (id: string) => map.bridges.filter((bridge) => bridge.fromIsland === id || bridge.toIsland === id).length
      const typeDimmed = (node: SemanticNode) => filtering && !(nodeMatchesLens(node, model.lens) && nodeMatchesQuery(node, model.query))
      const graph = (() => {
        if (island === undefined) {
          const { layout, edges } = overviewGraph(map)
          return GraphCanvas(h, {
            label: "Islands of the model and the bridges between them",
            layout,
            fitKey: `overview:${map.islands.length}`,
            edges,
            nodes: map.islands.map((candidate) => IslandNode(h, { island: candidate, layout, status: map.attentionStatus, dimmed: filtering && !islandMatchesLens(candidate, model.lens, model.query) })),
          })
        }
        const { layout, edges, neighbours } = islandGraph(map, island, model.selected)
        return GraphCanvas(h, {
          label: `${island.title}: its object types, their links and neighbouring islands`,
          layout,
          fitKey: `island:${island.id}`,
          edges,
          nodes: [
            ...island.nodes.map((node) => TypeNode(h, { node, layout, selected: node.id === model.selected, dimmed: typeDimmed(node) })),
            ...neighbours.flatMap(([id, links]) => {
              const other = map.islandsById.get(id)
              return other === undefined ? [] : [NeighbourNode(h, { island: other, layout, links })]
            }),
          ],
        })
      })()
      const list =
        island === undefined
          ? h.div.class("flex flex-col gap-5").children(
              h.div.class("grid gap-4 md:grid-cols-2").children(map.islands.map((candidate) => IslandCard(h, { island: candidate, status: map.attentionStatus, bridges: bridgesOf(candidate.id), dimmed: filtering && !islandMatchesLens(candidate, model.lens, model.query) }))),
              map.bridges.length === 0
                ? null
                : Panel(h, {
                    title: "Bundled cross-island bridges",
                    icon: Waypoints,
                    action: [`${map.bridges.length} total`],
                    children: [
                      h.ul.class("divide-y divide-(--well-border)").children(
                        map.bridges.map((bridge) =>
                          Row(h).key(bridge.id).children(
                            h.button.attr("type", "button").on("click", () => Msg.ClickedIsland({ id: bridge.fromIsland })).class("text-foreground underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring").children(map.islandsById.get(bridge.fromIsland)?.title ?? bridge.fromIsland),
                            Icon(h, ArrowRight, { class: "size-3.5 text-muted-foreground rtl:-scale-x-100" }),
                            h.button.attr("type", "button").on("click", () => Msg.ClickedIsland({ id: bridge.toIsland })).class("text-foreground underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring").children(map.islandsById.get(bridge.toIsland)?.title ?? bridge.toIsland),
                            h.span.class("min-w-0 truncate text-meta text-muted-foreground").children(`${bridge.edges.slice(0, 3).map((edge) => edge.relationshipId.replaceAll("_", " ")).join(", ")}${bridge.edges.length > 3 ? ` +${bridge.edges.length - 3}` : ""}`),
                            h.span.class("ms-auto text-muted-foreground tabular-nums").children(plural(bridge.count, "link", "links")),
                          ),
                        ),
                      ),
                    ],
                  }),
            )
          : Panel(h, {
              title: "Object types",
              icon: MapIcon,
              action: [String(island.nodes.length)],
              children: [
                h.ul.class("divide-y divide-(--well-border)").children(
                  island.nodes.map((node) =>
                    Row(h).key(node.id).class(typeDimmed(node) && "opacity-60").children(
                      h.button
                        .attr("type", "button")
                        .attr("aria-pressed", node.id === model.selected ? "true" : "false")
                        .on("click", () => Msg.ClickedType({ id: node.id }))
                        .class("min-w-0 flex-1 truncate text-start text-foreground underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring aria-pressed:font-medium")
                        .children(node.title),
                      h.code.class("hidden truncate text-meta text-muted-foreground sm:inline").children(node.id),
                      h.span.class("text-meta text-muted-foreground tabular-nums").children(`${node.fieldCount} facts · ${node.relationshipCount} links`),
                      Chip(h, node.attention, nodeAttentionWords(node)),
                    ),
                  ),
                ),
              ],
            })
      return [
        StatStrip(h).children(
          Stat(h, { icon: MapIcon, label: "Islands", value: String(map.totals.islands), sub: plural(map.totals.bridges, "cross-island bridge", "cross-island bridges") }),
          Stat(h, { icon: Database, label: "Object types", value: String(map.totals.objectTypes), sub: plural(map.totals.links, "declared link", "declared links") }),
          Stat(h, { label: "Admitted laws", value: String(map.totals.laws), sub: "scoped across object types" }),
          Stat(h, {
            label: "Inbox alerts",
            value: map.totals.alerts === null ? "—" : atLeast(map.totals.alerts.ruleHoldings + map.totals.alerts.sourceErrors, map.totals.alerts.ruleHoldingsApproximate || map.totals.alerts.sourceErrorsApproximate),
            sub: alertSub(map),
            tone: map.totals.alerts !== null && map.totals.alerts.ruleHoldings + map.totals.alerts.sourceErrors > 0 ? "danger" : "neutral",
          }),
        ),
        map.attentionStatus === "unavailable"
          ? h.p.attr("role", "status").class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
              "Live alerts could not be read, so no island is shown as clear.",
              Button(h, { onPress: Msg.ClickedRetryInbox(), variant: "ghost", size: "xs" }).children("Try again"),
            )
          : null,
        h.div.class("flex flex-wrap items-center gap-3").children(
          Pills(h, { label: "Semantic lens", value: model.lens, items: SEMANTIC_LENSES, pick: (lens: SemanticLens) => Msg.PickedLens({ lens }) }),
          Pills(h, { label: "Layout", value: model.layout, items: [{ id: "graph", label: "Graph" }, { id: "list", label: "List" }], pick: (layout: "graph" | "list") => Msg.PickedLayout({ layout }) }),
          h.label.class("relative ms-auto block w-full max-w-80").children(
            h.span.class("sr-only").children("Find object types, feeds or markings"),
            Icon(h, Search, { class: "pointer-events-none absolute start-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" }),
            h.input
              .attr("type", "search")
              .attr("placeholder", "Find types, feeds, markings…")
              .value(model.query)
              .on("input", ({ value }) => Msg.UpdatedSearch({ value }))
              .class("h-9 w-full rounded-full border border-border bg-background ps-9 pe-3 text-body outline-none focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]"),
          ),
        ),
        island === undefined
          ? null
          : h.div.class("flex flex-wrap items-center gap-3").children(
              Button(h, { onPress: Msg.ClickedAllIslands(), variant: "outline", size: "sm" }).children(Icon(h, ArrowLeft, { class: "size-3.5 rtl:-scale-x-100" }), "All islands"),
              h.div.class("min-w-0").children(
                h.h2.class("text-heading font-medium text-foreground").children(island.title),
                h.p.class("text-meta text-muted-foreground").children(`${island.subtitle} · ${plural(island.nodes.length, "object type", "object types")} · ${plural(island.lawCount, "law", "laws")}`),
              ),
            ),
        h.div.class("grid gap-5", dossier !== null && "xl:grid-cols-[minmax(0,1fr)_22rem] xl:items-start").children(
          h.div.class("min-w-0").children(model.layout === "graph" ? graph : list),
          dossier === null ? null : Dossier(h, dossier),
        ),
      ]
    }
    return h.section.class("flex flex-col gap-5").children(
      PageHeader(h, {
        title: "Semantic map",
        description: "The admitted definitions grouped into islands, with the links that bridge them and where each type's data comes from.",
        meta: [LinkButton(h, { href: AppRoute.Sources.href(), variant: "outline", size: "sm" }).children(Icon(h, Database, { class: "size-3.5" }), "Sources and types")],
      }),
      ReadView(h, h.queries.workspace, {
        label: "Building the semantic map",
        onRetry: Msg.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        class: "flex flex-col gap-5",
        success: (workspace: Workspace) =>
          workspace._tag === "Live"
            ? render(workspace.artifacts, workspace)
            : [
                ReadView(h, h.queries.recorded, {
                  label: "Reading the recording",
                  onRetry: Msg.ClickedRetryWorkspace(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  class: "flex flex-col gap-5",
                  success: (artifacts) => render(artifacts, workspace),
                }),
              ],
      }),
    )
  },
})

export const SemanticMapPage = SemanticMapPageNoDeps.pipe(Component.provide([GetWorkspace.layer, RetryWorkspace.layer, GetInbox.layer, RetryInbox.layer, GetRecordedDefinitions.layer]))
