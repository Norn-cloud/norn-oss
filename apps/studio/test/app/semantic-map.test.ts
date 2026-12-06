import { expect, test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { layered } from "../../src/app/domain/GraphLayout.ts"
import { buildSemanticMap } from "../../src/app/domain/SemanticMap.ts"
import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { PanZoom } from "../../src/app/features/graph/GraphCanvas.ts"
import { SemanticMapPageNoDeps } from "../../src/app/pages/map/SemanticMapPage.ts"
import { catalogOf } from "../../src/lib/catalog.ts"
import definitions from "../../../../fixtures/demo/explorer/three-systems.definitions.json"

const artifacts = Schema.decodeUnknownSync(Schema.Array(ArtifactEnvelope))(definitions)

test("a layered layout puts each link's target below its source, keeps cards apart and survives cycles", () => {
  const size = { nodeWidth: 100, nodeHeight: 40, gapX: 20, gapY: 60 }
  const layout = layered(
    ["order", "line", "item", "customer"].map((id) => ({ id, order: id })),
    [
      { id: "a", from: "order", to: "line" },
      { id: "b", from: "line", to: "item" },
      { id: "c", from: "order", to: "customer" },
      { id: "d", from: "item", to: "order" },
    ],
    size,
  )
  const at = (id: string) => layout.nodes.get(id)
  expect([at("order")?.layer, at("line")?.layer, at("item")?.layer, at("customer")?.layer]).toEqual([0, 1, 2, 1])
  const boxes = [...layout.nodes.values()]
  for (const a of boxes) for (const b of boxes) if (a !== b && a.layer === b.layer) expect(Math.abs(a.x - b.x)).toBeGreaterThanOrEqual(size.nodeWidth + size.gapX)
  expect(layout.edges.map(({ id }) => id)).toEqual(["a", "b", "c", "d"])
})

test("the map draws islands as a graph, opens one into its types and shows a type's provenance", () =>
  Effect.gen(function* () {
    const map = buildSemanticMap(catalogOf(artifacts))
    const island = map.islands.find((candidate) => candidate.nodes.length > 1)
    const node = island?.nodes[0]
    expect(node).toBeDefined()
    if (island === undefined || node === undefined) return
    const s = yield* HtmlScene.make(SemanticMapPageNoDeps, { scope: null })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", artifacts)
      .mounted(PanZoom)
      .expect(HtmlLocator.role("group", { name: /Islands of the model/ })).toExist()
      .expect(Locator.text("Recorded schema")).toExist()
      .click(HtmlLocator.role("button", { name: new RegExp(`^${island.title}:`) }))
      .mounted(PanZoom)
      .expect(HtmlLocator.role("heading", { name: island.title })).toExist()
      .click(HtmlLocator.role("button", { name: new RegExp(`^${node.title}:`) }))
      .expect(HtmlLocator.role("complementary", { name: `Provenance for ${node.title}` })).toExist()
      .click(HtmlLocator.role("button", { name: "All islands" }))
      .mounted(PanZoom)
      .expect(HtmlLocator.role("heading", { name: island.title })).toBeAbsent()
  }).pipe(Effect.scoped, Effect.runSync))
