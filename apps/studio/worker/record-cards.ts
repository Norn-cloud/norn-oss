import { createParser } from "@openuidev/lang-core"

const programs = new Map([
  ["overview", 'root = Reply([Summary(), Fields("Overview")])'],
  ["lineage", 'root = Reply([Sources(), Link("Lineage")])'],
  ["history", 'root = Reply([Fields("History"), Link("History")])'],
  ["rules", 'root = Reply([Fields("Rules"), Link("Rules")])'],
  ["status", 'root = Reply([Distribution(), Link("Overview")])'],
])
const tab = { tab: { type: "string" } }
const component = (properties = {}) => ({ type: "object", properties, additionalProperties: false })
const schema = { $defs: {
  Metric: component(), Table: component(), Chart: component(),
  Reply: component({ blocks: { type: "array" } }), Summary: component(), Distribution: component(),
  Fields: component(tab), Sources: component(), Link: component(tab),
} }

function parse(source: string) {
  const { root, meta } = createParser(schema, "Reply").parse(source)
  if (!root || root.typeName !== "Reply" || meta.incomplete || meta.errors.length ||
      meta.statementCount !== 1 || !Array.isArray(root.props.blocks)) throw Error("Invalid OpenUI reply")
  return root.props.blocks
}

export function proposalCards(proposal: {
  id: string; state: string; verdict: { admitted: boolean }
  definition: { title: string; tiles: readonly { title: string; view: { kind: string } }[] }
}) {
  const { definition, state, verdict } = proposal
  const admitted = state === "pending" && verdict.admitted === true
  if (!admitted && !(state === "refused" && verdict.admitted === false))
    throw Error("Expected an undecided proposal")
  const views = definition.tiles.map(tile => {
    switch (tile.view.kind) {
      case "chart": return "Chart"
      case "table": return "Table"
      case "number": return "Metric"
      default: throw Error("Unknown view")
    }
  })
  const blocks = parse("root = Reply([" + views.map(kind => kind + "()").join(", ") + "])")
  if (blocks.length !== views.length) throw Error("Incomplete preview")
  const tiles = definition.tiles.map((tile, i) => {
    const block = blocks[i]
    if (block?.typeName !== views[i] || block.partial || block.hasDynamicProps) throw Error("Invalid tile")
    return { title: tile.title, kind: block.typeName }
  })
  return Response.json({ id: proposal.id, title: definition.title, admitted, tiles }, { headers: { "cache-control": "no-store" } })
}

export function recordCards(view: string) {
  const source = programs.get(view)
  if (!source) return new Response(null, { status: 400 })
  const blocks = parse(source).map((block, index) => {
    const kind = block.typeName
    const target = block.props.tab ?? ""
    if (block.partial || block.hasDynamicProps ||
        !["Summary", "Distribution", "Fields", "Sources", "Link"].includes(kind) ||
        (kind === "Fields" || kind === "Link" ? !["Overview", "Lineage", "History", "Rules"].includes(target) : target !== ""))
      throw Error("Unsupported record card")
    return { id: String(index), kind, target }
  })
  return Response.json(blocks, { headers: { "cache-control": "no-store", "cross-origin-resource-policy": "same-origin" } })
}
