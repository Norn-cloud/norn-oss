import { programOf, type Program } from "./generated-people.ts"
import { FieldError, fieldError, mantissa, readValue, scaled, shortest, workedOut, type FieldProblem, type IrType, type JsonValue } from "./work-form.ts"
import { currencyDigits, isCurrency, money, type WorkColumn } from "./work-items.ts"

type Dict = Record<string, unknown>
const dict = (value: unknown): value is Dict => !!value && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown) => typeof value === "string" ? value : ""
const list = (value: unknown) => (Array.isArray(value) ? value : []).filter(dict)

export type RowTie = { input: string } | { binding: string; property: string }
export type RowSource = { type: string; binding: string; collection: string; link: string; worked: Record<string, { left: string; right: string }>; same: Record<string, RowTie>
  total: string; summed: string; choices: Record<string, { type: string; property: string }> }

const plain = (type: IrType): IrType => type.kind === "option" ? plain(type.inner) : type
const flat = (type: IrType) => !["list", "record", "json-ext", "option", "quantity"].includes(plain(type).kind)

export function rowType(type: IrType) {
  const outer = plain(type)
  if (outer.kind !== "list") return undefined
  const item = outer.elem
  if (item.kind === "record") return Object.values(item.members).every(flat) ? { members: item.members, single: false, most: outer.maxLen ?? 200 } : undefined
  return flat(item) ? { members: { value: item }, single: true, most: outer.maxLen ?? 200 } : undefined
}

export const structured = (type: IrType) => ["list", "record", "json-ext"].includes(plain(type).kind)

const constant = (op: Dict | undefined) => op?.kind === "const" && dict(op.value) ? op.value.value : undefined
const opOf = (program: Program, id: unknown) => typeof id === "number" ? program.ops.get(id) : undefined

function workedIn(rules: readonly unknown[]) {
  const found: RowSource["worked"] = {}
  for (const rule of rules) {
    const program = programOf(rule, new Map([["self", "self"]])), op = program && opOf(program, program.result)
    if (!program || op?.kind !== "bin" || op.fun !== "eq") continue
    for (const [at, by] of [[op.lhs, op.rhs], [op.rhs, op.lhs]]) {
      const target = program.slot(at), over = opOf(program, by)
      if (over?.kind === "div" && (over.rounding !== "half_even" || constant(opOf(program, over.den)) !== 1)) continue
      const made = over?.kind === "div" ? opOf(program, over.num) : over
      const left = made?.kind === "bin" && made.fun === "mul" ? program.slot(made.lhs) : null, right = left && program.slot(made!.rhs)
      if (target?.kind === "field" && left?.kind === "field" && right?.kind === "field") found[target.property] = { left: left.property, right: right.property }
    }
  }
  return found
}

function foldIn(program: Program, id: unknown, input: string) {
  const op = opOf(program, id), slot = op?.kind === "fold" ? program.slot(op.list) : null
  if (!op || slot?.kind !== "input" || slot.key !== input || !dict(op.step)) return undefined
  const step = opOf(program, op.step.result)
  const member = (at: unknown) => { const read = opOf(program, at); return read?.kind === "field" && read.record === op.elem ? text(read.field) : "" }
  return step?.kind === "bin" ? { init: constant(opOf(program, op.init)), step, acc: op.acc, member } : undefined
}

export function rowSources(action: Dict, invariants: (type: string) => readonly unknown[], types: ReadonlyMap<string, string>) {
  const found = new Map<string, RowSource>()
  for (const owned of list(action.ownedRows)) {
    const input = text(owned.input), type = text(owned.childType)
    if (!input || !type) continue
    const source: RowSource = { type, binding: text(owned.binding), collection: text(owned.collection), link: text(owned.parentLink), worked: workedIn(invariants(type)), same: {}, total: "", summed: "", choices: {} }
    for (const condition of list(action.preconditions)) {
      const program = programOf(condition.rule, types), pending: unknown[] = program ? [program.result] : []
      while (program && pending.length) {
        const id = pending.pop(), op = opOf(program, id), fold = foldIn(program, id, input)
        if (op?.kind === "bin" && op.fun === "or") pending.push(op.lhs, op.rhs)
        if (fold && fold.init === false && fold.step.fun === "or") for (const side of [fold.step.lhs, fold.step.rhs]) {
          const test = side === fold.acc ? undefined : opOf(program, side)
          if (test?.kind !== "bin" || test.fun !== "ne") continue
          for (const [own, other] of [[test.lhs, test.rhs], [test.rhs, test.lhs]]) {
            const key = fold.member(own), slot = program.slot(other)
            if (key && slot?.kind === "input") source.same[key] = { input: slot.key }
            if (key && slot?.kind === "field") source.same[key] = { binding: slot.binding, property: slot.property }
          }
        }
        if (op?.kind === "bin" && op.fun === "ne") for (const [at, by] of [[op.lhs, op.rhs], [op.rhs, op.lhs]]) {
          const total = program.slot(at), sum = foldIn(program, by, input)
          const added = sum?.step.fun === "add" && Number(sum.init) === 0 ? sum.member(sum.step.lhs === sum.acc ? sum.step.rhs : sum.step.lhs) : ""
          if (total?.kind === "input" && added) { source.total = total.key; source.summed = added }
        }
      }
    }
    found.set(input, source)
  }
  return found
}

const scaleOf = (type: IrType) => type.kind === "decimal" ? type.scale : 0

function product(a: string, as: number, b: string, bs: number, scale: number) {
  const size = mantissa(a, as)! * mantissa(b, bs)!, drop = as + bs - scale
  if (drop <= 0) return scaled(size * 10n ** BigInt(-drop), scale)
  const unit = 10n ** BigInt(drop), whole = size / unit, rest = (size % unit) * 2n, over = rest < 0n ? -rest : rest
  const up = over > unit || (over === unit && whole % 2n !== 0n)
  return scaled(whole + (up ? size < 0n ? -1n : 1n : 0n), scale)
}

type CellProblem = { key: string; problem: FieldProblem }
type ReadRow = { at: number; blank: boolean; values: Record<string, JsonValue>; problems: CellProblem[] }

function readLines(columns: readonly WorkColumn[], value: string): ReadRow[] {
  const entered = columns.filter(column => !column.left), types = new Map(columns.map(column => [column.key, JSON.parse(column.type) as IrType]))
  return value.split("\n").map((line, at) => {
    const cells = line.split("\t"), row: ReadRow = { at, blank: cells.every(cell => !cell.trim()), values: {}, problems: [] }
    const attempt = (column: WorkColumn, read: () => JsonValue) => {
      try { row.values[column.key] = read() }
      catch (error) {
        if (!(error instanceof FieldError)) throw error
        row.problems.push({ key: column.key, problem: { ...error.problem, row: String(at + 1), cell: `${at}-${column.left || column.key}` } })
      }
    }
    if (row.blank) return row
    for (const [index, column] of entered.entries()) attempt(column, () => {
      const type = types.get(column.key)!, raw = (cells[index] ?? "").trim()
      if (!raw && type.kind !== "option") throw fieldError(column.options.length && column.code !== "known" || type.kind === "bool" ? "choose" : "enter", column.label)
      return readValue(type, raw, column.label)
    })
    for (const column of columns) if (column.left) {
      const left = row.values[column.left], right = row.values[column.right], type = types.get(column.key)!
      if (left === undefined || right === undefined || left === null || right === null) continue
      attempt(column, () => workedOut(() => readValue(type, product(String(left), scaleOf(types.get(column.left)!), String(right), scaleOf(types.get(column.right)!), scaleOf(type)), column.label)))
    }
    return row
  })
}

function sumOf(rows: readonly Readonly<Record<string, JsonValue>>[], key: string, scale: number) {
  return scaled(rows.reduce((sum, row) => sum + (row[key] === undefined || row[key] === null ? 0n : mantissa(String(row[key]), scale) ?? 0n), 0n), scale)
}

export function readRows(columns: readonly WorkColumn[], raw: string, label: string, most: number, fixed: Readonly<Record<string, JsonValue>>, single: boolean): JsonValue {
  const rows = readLines(columns, raw).filter(row => !row.blank)
  const wrong = rows.flatMap(row => row.problems)[0]
  if (wrong) throw new FieldError(wrong.problem)
  if (!rows.length) throw fieldError("enter", label)
  if (rows.length > most) throw fieldError("shorten", label, "items", String(most))
  return rows.map(row => single ? row.values.value! : { ...row.values, ...fixed })
}

export function rowsTotal(rows: JsonValue | undefined, key: string, type: IrType) {
  return sumOf((Array.isArray(rows) ? rows : []).filter(dict) as Record<string, JsonValue>[], key, scaleOf(plain(type)))
}

export function amountIn(value: string, unit: string) {
  const digits = isCurrency(unit) ? currencyDigits(unit) : 0, minor = isCurrency(unit) ? mantissa(value, digits) : undefined
  return minor === undefined ? shortest(value) : money(minor, unit)
}

export function rowLines(columns: readonly WorkColumn[], raw: string, unit: string) {
  return readLines(columns, raw).filter(row => !row.blank).map(row => columns.flatMap(column => {
    const value = row.values[column.key]
    if (value === undefined || value === null || value === "") return []
    const named = column.options.find(option => option.id === value)?.label
    return [named ?? (column.money ? amountIn(String(value), unit) : ["int", "decimal"].includes(column.kind) ? column.label + " " + shortest(String(value)) : String(value))]
  }).join(" · ")).join("\n")
}

export type LineCell = { id: string; label: string; raw: string; before: string; hidden: "" | "protected" | "unshared" }
export type ShownLine = { id: string; mark: "" | "added" | "changed" | "removed"; cells: LineCell[] }
type ShownColumn = { key: string; label: string; kind: string; numeric: boolean; part: "name" | "factor" | "sum" | "" }

export function shownColumns(columns: readonly WorkColumn[], summed: string): ShownColumn[] {
  const sum = columns.find(column => column.key === summed), name = columns.find(column => !numeric(column))
  return columns.map(column => ({ key: column.key, label: column.label, kind: column.kind, numeric: numeric(column),
    part: column === sum ? "sum" : column === name ? "name" : sum && [sum.left, sum.right].includes(column.key) ? "factor" : "" }))
}

const numeric = (column: WorkColumn) => column.money || !!column.left || ["int", "decimal", "quantity", "money"].includes(column.kind)

export type ItemView = { state: "ready" | "failed" | "unshared"; label: string; columns: ShownColumn[]; lines: ShownLine[]; total: string; totalLabel: string; changed: boolean }

export type HeldItems = { view: ItemView; partial: boolean }

export function addedUp(view: ItemView, summed: string, type: IrType, stated: unknown): HeldItems {
  if (view.state !== "ready" || !view.total) return { view, partial: false }
  const listed = view.lines.map(line => ({ [summed]: line.cells.find(cell => cell.id === summed)?.raw ?? "" }))
  return rowsTotal(listed, summed, type) === rowsTotal([{ [summed]: String(stated) }], summed, type) ? { view, partial: false } : { view: { ...view, total: "" }, partial: true }
}

export function shownLines(columns: readonly WorkColumn[], rows: readonly { values: Readonly<Record<string, unknown>>; revealable?: readonly string[] }[], unit: string): ShownLine[] {
  const naming = columns.filter(column => !numeric(column)), used = new Map<string, number>()
  return rows.map(({ values, revealable }) => {
    const name = JSON.stringify(naming.map(column => values[column.key] ?? null)), turn = (used.get(name) ?? 0) + 1
    used.set(name, turn)
    return { id: name + "#" + turn, mark: "", cells: columns.map((column): LineCell => {
      const value = values[column.key], raw = value === undefined || value === null ? "" : String(value)
      const label = column.options.find(option => option.id === raw)?.label ?? (raw && column.money ? amountIn(raw, unit) : raw && ["int", "decimal"].includes(column.kind) ? shortest(raw) : raw)
      return { id: column.key, label, raw, before: "", hidden: Object.hasOwn(values, column.key) ? "" : revealable?.includes(column.key) ? "protected" : "unshared" }
    }) }
  })
}

export function markLines(before: readonly ShownLine[], after: readonly ShownLine[]): ShownLine[] {
  const old = new Map(before.map(line => [line.id, line])), kept = new Set(after.map(line => line.id))
  return [...after.map((line): ShownLine => {
    const was = old.get(line.id)
    if (!was) return { ...line, mark: "added" }
    const cells = line.cells.map(cell => {
      const own = was.cells.find(item => item.id === cell.id)
      return own && !own.hidden && !cell.hidden && own.raw !== cell.raw ? { ...cell, before: own.label || "—" } : cell
    })
    return { ...line, cells, mark: cells.some(cell => cell.before) ? "changed" : "" }
  }), ...before.filter(line => !kept.has(line.id)).map((line): ShownLine => ({ ...line, mark: "removed" }))]
}

const firstShown = new Map<string, ShownLine[]>()

export function sinceShown(key: string, view: ItemView): ItemView {
  if (view.state !== "ready") return view
  const base = firstShown.get(key) ?? view.lines
  firstShown.set(key, base)
  const lines = markLines(base, view.lines)
  return { ...view, lines, changed: lines.some(line => line.mark) }
}

type ItemAsk = { key: string; columns: WorkColumn[]; value: string; unit: string; summed: string; label: string; total: string; from: string; now: string }

export function itemSheets(raw: unknown) {
  const { answers } = raw as { answers: { key: string; value: string }[] }
  return Array.from({ length: answers.length / 5 }, (_, at) => {
    const [plan, unit, rows, from, now] = answers.slice(at * 5, at * 5 + 5)
    return itemSheet({ key: plan!.key, unit: unit!.value, value: rows!.value, from: from!.value, now: now!.value, ...JSON.parse(plan!.value) as Pick<ItemAsk, "columns" | "summed" | "label" | "total"> })
  })
}

export type ItemSheet = ReturnType<typeof itemSheet>

export function newerList({ columns, summed, label, total, unit, from, now }: Omit<ItemAsk, "key" | "value">): ItemView[] {
  if (!from || from === now) return []
  const view = { label, columns: shownColumns(columns, summed), totalLabel: total }
  if (!now) return [{ ...view, state: "failed", lines: [], total: "", changed: false }]
  const [before, after] = [from, now].map(value => shownLines(columns, readLines(columns, value).filter(row => !row.blank), unit)) as [ShownLine[], ShownLine[]]
  const lines = markLines(before, after)
  return [{ ...view, state: "ready", lines, total: total ? totalOf(columns, summed, now, unit) : "", changed: lines.some(line => line.mark) }]
}

function totalOf(columns: readonly WorkColumn[], key: string, value: string, unit: string) {
  const summed = columns.find(column => column.key === key), rows = readLines(columns, value)
  return !summed ? "" : !rows.some(row => row.values[key] !== undefined) ? "—" : amountIn(sumOf(rows.map(row => row.values), key, scaleOf(JSON.parse(summed.type) as IrType)), unit)
}

function itemSheet(ask: ItemAsk) {
  const rows = readLines(ask.columns, ask.value)
  return {
    key: ask.key,
    rows: rows.map(row => ({ worked: ask.columns.filter(column => column.left).map(({ key }) => ({ id: key, label: row.values[key] === undefined ? "" : amountIn(String(row.values[key]), ask.unit), note: "" })), problems: row.problems })),
    total: totalOf(ask.columns, ask.summed, ask.value, ask.unit),
    newer: newerList(ask),
  }
}
