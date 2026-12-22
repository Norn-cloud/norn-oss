import { join } from "node:path"
import { createParser } from "@openuidev/lang-core"
import { chart, columns, heading, note, orders, review, row, screen } from "../exact/screens.ts"

const str = { type: "string" }
const list = { type: "array" }
const component = (properties = {}) => ({ type: "object", properties, additionalProperties: false })
const schema = { $defs: {
  Screen: component({ id: str, title: str, accent: str, blocks: { type:"array", items:{ $ref:"#/$defs/Block" } } }),
  Block: { oneOf:["Metrics","Chart","Table","Review","Heading","Note","Columns"].map(name => ({ $ref:"#/$defs/" + name })) },
  Metrics: component({ keys: list }), Chart: component(), Table: component({ source: str, filter: str }), Review: component(),
  Heading: component({ text: str }), Note: component({ text: str }),
  Columns: component({ left: { $ref:"#/$defs/Block" }, right: { $ref:"#/$defs/Block" } }),
} }

function tokens(code: string) {
  const match = code.match(/"(?:[^"\\]|\\.)*"|[a-zA-Z]+|[=(),[\]]|\s+|./gu) ?? []
  return JSON.stringify(match.filter(token => token.trim()))
}

export function openScreen(code: string) {
  if (code.length > 16384) throw Error("Oversized screen")
  const { root, meta } = createParser(schema, "Screen").parse(code)
  if (!root || root.typeName !== "Screen" || root.statementId !== "root" || root.partial ||
      root.hasDynamicProps || meta.incomplete || meta.errors.length || meta.statementCount !== 1 ||
      !Array.isArray(root.props.blocks)) throw Error("Expected a complete static OpenUI screen")
  const { id, title, accent, blocks } = root.props
  if (typeof id !== "string" || typeof title !== "string" || typeof accent !== "string")
    throw Error("Invalid screen metadata")
  type Element = { typeName:string; partial:boolean; hasDynamicProps:boolean; props:Record<string,unknown> }
  type Leaf = ReturnType<typeof heading>
  type Item<T> = { value:T; call:string }
  function blockCall(input: unknown, nested: true): Item<Leaf>
  function blockCall(input: unknown): Item<ReturnType<typeof columns>>
  function blockCall(input: unknown, nested = false): Item<ReturnType<typeof columns>> {
    const block = input as Element
    if (!block || block.partial || block.hasDynamicProps || !block.props) throw Error("Incomplete OpenUI block")
    switch (block.typeName) {
      case "Metrics":
        if (!Array.isArray(block.props.keys)) throw Error("Expected metric bindings")
        return { value:row(...block.props.keys), call:"Metrics(" + JSON.stringify(block.props.keys) + ")" }
      case "Table":
        if (block.props.source !== "orders") throw Error("Unknown collection")
        return { value:orders(block.props.filter as Parameters<typeof orders>[0]), call:'Table("orders",' + JSON.stringify(block.props.filter) + ")" }
      case "Chart": return { value:chart(), call:"Chart()" }
      case "Review": return { value:review(), call:"Review()" }
      case "Heading":
        if (typeof block.props.text !== "string") throw Error("Expected heading text")
        return { value:heading(block.props.text), call:"Heading(" + JSON.stringify(block.props.text) + ")" }
      case "Note":
        if (typeof block.props.text !== "string") throw Error("Expected note text")
        return { value:note(block.props.text), call:"Note(" + JSON.stringify(block.props.text) + ")" }
      case "Columns": {
        if (nested || !block.props.left || !block.props.right) throw Error("Columns require two leaf components")
        const left = blockCall(block.props.left, true), right = blockCall(block.props.right, true)
        return { value:columns(left.value, right.value), call:"Columns(" + left.call + "," + right.call + ")" }
      }
      default: throw Error("Unknown OpenUI component")
    }
  }
  const items = blocks.map((block: unknown) => blockCall(block))
  const calls = items.map(item => item.call)
  const canonical = "root=Screen(" + [id, title, accent].map(x => JSON.stringify(x)).join(",") + ",[" + calls.join(",") + "])"
  if (tokens(code) !== tokens(canonical)) throw Error("Only literal catalog calls are allowed")
  return screen(id, title, accent as Parameters<typeof screen>[2], ...items.map(item => item.value))
}

export const overview = [
  screen("summary","Summary","norn",row("total","received","due"),chart(),orders("all")),
  screen("balances","Balances","norn",row("due","unpaid"),chart(),orders("all")),
].map(plan => ({ ...plan, revision: 1 }))

if (import.meta.main && process.argv[2] === "--emit-overview") {
  if (!process.argv[3]) throw Error("Missing Exact build directory")
  const { emitOverview } = await import("./emit-overview.ts")
  await emitOverview(join(import.meta.dir,"../exact"), process.argv[3], {
    mode: process.env.EXACT_STUDIO_MODE,
    ...(process.argv[4] === "--include-samples" ? { samples: join(import.meta.dir,"../../../fixtures/demo/explorer") } : {}),
  })
}
