import { resolve } from "node:path"
import { readContracts } from "./check-shapes.ts"

export type Fault = { rule: "ui.frame.one" | "ui.frame.nested" | "ui.frame.repeated" | "ui.frame.parts"; file: string; line: number; say: string }
type Row = { text: string; depth: number; line: number }
type Block = { name: string; file: string; line: number; rows: Row[] }
type Arm = { group: string; arm: number; facts: ReadonlySet<string> }
type Spot = { line: number; name: string; arms: readonly Arm[] }

const frame = "Framed", parts = ["FrameCard", "FrameFoot"], boxes = /\bclass=(?:Well|Panel|Island|WorkSection)\b|^(?:ActionConfirm|ActionRefusal|ActionReceipt)\(/

function blocks(files: Readonly<Record<string, string>>): Block[] {
  return Object.entries(files).flatMap(([file, source]) => {
    const found: Block[] = []
    let open: Block | undefined
    source.split("\n").forEach((raw, at) => {
      if (/^\S/.test(raw)) {
        const name = /^component (\w+)/.exec(raw)?.[1]
        open = name ? { name, file, line: at + 1, rows: [] } : undefined
        if (open) found.push(open)
      } else if (open && raw.trim()) open.rows.push({ text: raw.trim(), depth: /^\s*/.exec(raw)![0].length, line: at + 1 })
    })
    return found.map(block => {
      const start = block.rows.findIndex(row => row.depth === 2 && row.text === "view")
      return { ...block, rows: start < 0 ? [] : block.rows.slice(start + 1) }
    })
  })
}

function facts(condition: string): string[] {
  let level = 0, from = 0
  const said: string[] = []
  for (let at = 0; at < condition.length; at++) {
    if (condition[at] === "(") level++
    else if (condition[at] === ")") level--
    else if (level === 0 && condition.startsWith(" or ", at)) return []
    else if (level === 0 && condition.startsWith(" and ", at)) { said.push(condition.slice(from, at)); from = at + 5 }
  }
  return [...said, condition.slice(from)].map(item => item.trim())
}
const deny = (fact: string) => fact.startsWith("!") ? fact.slice(1) : `!${fact}`

function arms(rows: readonly Row[], at: number): Arm[] {
  const found: Arm[] = []
  let depth = rows[at]!.depth
  for (let up = at - 1; up >= 0; up--) {
    const row = rows[up]!
    if (row.depth >= depth) continue
    depth = row.depth
    const branch = /^(if|else if|else|case)\b ?(.*)$/.exec(row.text)
    if (!branch) continue
    const before: string[] = []
    let head = up, arm = 0
    if (branch[1] === "case") {
      for (; head > 0 && !(rows[head]!.depth < row.depth); head--) if (head !== up && rows[head]!.depth === row.depth) arm++
    } else while (rows[head]!.text.startsWith("else")) {
      head--
      while (head > 0 && rows[head]!.depth > row.depth) head--
      if (rows[head]!.depth !== row.depth) break
      arm++
      const said = facts(rows[head]!.text.replace(/^(?:else )?if /, ""))
      if (said.length === 1) before.push(deny(said[0]!))
    }
    found.push({ group: `${rows[head]!.line}`, arm, facts: new Set([...before, ...branch[1] === "if" || branch[1] === "else if" ? facts(branch[2]!) : []]) })
  }
  return found
}

const apart = (left: Spot, right: Spot) =>
  left.arms.some(one => right.arms.some(two => one.group === two.group && one.arm !== two.arm || [...one.facts].some(fact => two.facts.has(deny(fact)))))

export function frameFaults(files: Readonly<Record<string, string>>): Fault[] {
  const all = blocks(files), faults: Fault[] = [], framed = new Set([frame])
  for (let grew = true; grew;) {
    grew = false
    for (const block of all) if (!framed.has(block.name) && block.rows.some(row => framed.has(/^(\w+)\(/.exec(row.text)?.[1] ?? ""))) { framed.add(block.name); grew = true }
  }
  for (const block of all) {
    if (block.name === frame) continue
    const add = (rule: Fault["rule"], line: number, say: string) => faults.push({ rule, file: block.file, line, say })
    const above = (at: number) => {
      const found: Row[] = []
      let depth = block.rows[at]!.depth
      for (let up = at - 1; up >= 0; up--) if (block.rows[up]!.depth < depth) { depth = block.rows[up]!.depth; found.push(block.rows[up]!) }
      return found
    }
    const spots: Spot[] = []
    block.rows.forEach((row, at) => {
      const name = /^(\w+)\(/.exec(row.text)?.[1] ?? "", over = above(at), inside = over.some(item => item.text.startsWith(`${frame}(`))
      if (parts.includes(name) && !inside) add("ui.frame.parts", row.line, `${name} belongs directly in a ${frame}`)
      if (inside && boxes.test(row.text) || inside && /\bclass=(?:Well|Panel)\b/.test(row.text)) add("ui.frame.nested", row.line, "no second box inside a framed box; use a hairline")
      if (!framed.has(name)) return
      if (inside) add("ui.frame.nested", row.line, `${name} draws a framed box inside another one`)
      if (over.some(item => /^for /.test(item.text))) add("ui.frame.repeated", row.line, `${name} would draw one framed box for each row`)
      spots.push({ line: row.line, name, arms: arms(block.rows, at) })
    })
    spots.forEach((spot, at) => {
      const other = spots.slice(0, at).find(item => !apart(item, spot))
      if (other) add("ui.frame.one", spot.line, `${spot.name} and ${other.name} on line ${other.line} can show a framed box at the same time; a view has at most one`)
    })
  }
  return faults
}

if (import.meta.main) {
  const files = readContracts(resolve(import.meta.dir, ".."))
  const faults = frameFaults(files)
  for (const fault of faults) console.error(`${fault.file}:${fault.line} ${fault.rule}: ${fault.say}`)
  if (faults.length) process.exit(1)
  const uses = Object.values(files).join("\n").match(/^\s+Framed\(/gm)?.length ?? 0
  if (!uses) { console.error("ui.frame.one: no framed box found, so nothing was checked"); process.exit(1) }
  console.log(`frames: ${uses} framed boxes, never two in one view, never one inside another`)
}
