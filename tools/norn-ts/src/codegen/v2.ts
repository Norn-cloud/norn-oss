import { Cause, Data, Effect, Result } from "effect"
import { createHash } from "node:crypto"
import { join, resolve } from "node:path"
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "../file-system.ts"
import { currentProcess } from "../runtime-process.ts"

export class CodegenError extends Data.TaggedError("CodegenError")<{ message: string }> {
  constructor(readonly at: string, message: string) {
    super({ message: `${at}: ${message}` })
    this.name = "CodegenError"
  }
}

type Json = null | boolean | number | RawJSON | string | ReadonlyArray<Json> | { readonly [key: string]: Json }
type Node = { readonly [key: string]: unknown }
const record = (value: unknown): value is Node => typeof value === "object" && value !== null && !Array.isArray(value)
const compare = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0)
const doc = (text: string): string => text.replaceAll("*/", "*\\/").replace(/\s+/g, " ").trim()
const key = (name: string): string => JSON.stringify(name)
const pad = (depth: number): string => "  ".repeat(depth)
const pointer = (name: string): string => name.replaceAll("~", "~0").replaceAll("/", "~1")

function toJson(value: unknown, path = "$", seen: Set<object> = new Set()): Json {
  return Result.getOrThrowWith(Result.gen(function* () {
    switch (typeof value) {
      case "string":
      case "boolean": return value
      case "number":
        if (!Number.isFinite(value)) return yield* Result.fail(new CodegenError(path, `non-finite number ${value}`))
        return Object.is(value, -0) ? 0 : value
      case "object": {
        if (value === null || JSON.isRawJSON?.(value)) return value
        if (seen.has(value)) return yield* Result.fail(new CodegenError(path, "cycle in artifact JSON"))
        seen.add(value)
        return yield* Effect.runSync(Effect.ensuring(Effect.sync(() => Result.gen(function* () {
          if (Array.isArray(value)) return value.map((item, i) => toJson(item, `${path}[${i}]`, seen))
          const proto = Object.getPrototypeOf(value)
          if (proto !== Object.prototype && proto !== null) return yield* Result.fail(new CodegenError(path, "value is not plain JSON data"))
          const out: Record<string, Json> = {}
          for (const k of Object.keys(value).sort()) {
            if (k === "__proto__") return yield* Result.fail(new CodegenError(`${path}.${k}`, "__proto__ is not portable JSON"))
            const member = (value as Record<string, unknown>)[k]
            if (member !== undefined) out[k] = toJson(member, `${path}.${k}`, seen)
          }
          return out
        })), Effect.sync(() => { seen.delete(value) })))
      }
      default: return yield* Result.fail(new CodegenError(path, `${typeof value} is not JSON`))
    }
  }), error => error)
}

const canonicalJson = (value: unknown): string => `${JSON.stringify(toJson(value), null, 2)}\n`
const same = (a: unknown, b: unknown): boolean => canonicalJson(a) === canonicalJson(b)

function parseArtifactJson(text: string): unknown {
  return JSON.parse(text, (_key: string, value: unknown, context: { source?: string }) => {
    if (typeof value !== "number" || context.source === undefined) return value
    return Number.isFinite(value) && String(value) === context.source ? value : JSON.rawJSON(context.source)
  })
}

const isArtifact = (value: unknown): value is Envelope =>
  record(value) && typeof value["artifactId"] === "string" && typeof value["irVersion"] === "string" && typeof value["kind"] === "string"

const MAX_CORE_LETS = 4_096
const MAX_CORE_DEPTH = 128

function isCoreProgram(value: unknown): boolean {
  if (!record(value) || !Array.isArray(value["params"])) return false
  if (value["tables"] !== undefined && !Array.isArray(value["tables"])) return false
  const body = value["body"]
  return record(body) && Array.isArray(body["lets"]) && typeof body["result"] === "number" && Number.isInteger(body["result"])
}

function checkBlockBounds(block: unknown, depth: number, counter: { lets: number }): boolean {
  if (depth > MAX_CORE_DEPTH || !record(block)) return false
  if (!Array.isArray(block["lets"]) || typeof block["result"] !== "number" || !Number.isInteger(block["result"])) return false
  for (const entry of block["lets"]) {
    counter.lets += 1
    if (counter.lets > MAX_CORE_LETS || !record(entry) || !record(entry["op"])) return false
    const op = entry["op"]
    if (op["kind"] === "if" && (!checkBlockBounds(op["then"], depth + 1, counter) || !checkBlockBounds(op["otherwise"], depth + 1, counter))) return false
    if (op["kind"] === "fold" && !checkBlockBounds(op["step"], depth + 1, counter)) return false
  }
  return true
}

function pathReadsActor(path: unknown): boolean {
  if (!record(path) || typeof path["alias"] !== "string" || typeof path["property"] !== "string") return true
  if (path["alias"] === "actor") return true
  const hops = path["hops"]
  const noHops = hops === undefined || (Array.isArray(hops) && hops.length === 0)
  return path["alias"] === "self" && noHops && path["property"] === "actor"
}

function blockMayReadActor(block: unknown, depth: number): boolean {
  if (depth > MAX_CORE_DEPTH || !record(block) || !Array.isArray(block["lets"])) return true
  for (const entry of block["lets"]) {
    if (!record(entry) || !record(entry["op"])) return true
    const op = entry["op"]
    if ((op["kind"] === "read" || op["kind"] === "exists") && pathReadsActor(op["path"])) return true
    if (op["kind"] === "if" && (blockMayReadActor(op["then"], depth + 1) || blockMayReadActor(op["otherwise"], depth + 1))) return true
    if (op["kind"] === "fold" && blockMayReadActor(op["step"], depth + 1)) return true
  }
  return false
}

/** Fail-closed `actor` read analysis on typed `CoreProgram` wire ASTs. */
function mayReadActor(program: unknown): boolean {
  if (!isCoreProgram(program) || !record(program)) return true
  const counter = { lets: 0 }
  if (!checkBlockBounds(program["body"], 0, counter)) return true
  if (Array.isArray(program["tables"])) {
    for (const table of program["tables"]) {
      if (!record(table) || !Array.isArray(table["arms"])) return true
      for (const arm of table["arms"]) {
        if (!record(arm)) return true
        if (arm["guard"] !== undefined && !checkBlockBounds(arm["guard"], 1, counter)) return true
        if (!checkBlockBounds(arm["body"], 1, counter)) return true
      }
    }
  }
  if (blockMayReadActor(program["body"], 0)) return true
  if (Array.isArray(program["tables"])) {
    for (const table of program["tables"]) {
      if (!record(table) || !Array.isArray(table["arms"])) return true
      for (const arm of table["arms"]) {
        if (!record(arm)) return true
        if (arm["guard"] !== undefined && blockMayReadActor(arm["guard"], 1)) return true
        if (blockMayReadActor(arm["body"], 1)) return true
      }
    }
  }
  return false
}

const JSON_DOMAIN = "array,boolean,null,number,object,string"
const CLOSED_EMPTY = "Readonly<Record<string, never>>"
const LABELS = ["title", "description"]
const ADMITTED: ReadonlyMap<string, readonly string[]> = new Map([
  ["number", ["type", "nornType"]],
  ["object", ["type", "properties", "required", "additionalProperties"]],
  ["array", ["type", "items"]],
  ["string", ["type", "enum"]],
  ["integer", ["type"]],
  ["boolean", ["type"]],
  ["null", ["type"]],
])
const SCALARS = new Set(["string", "integer", "number", "boolean"])
type Mode = "input" | "output"

function schemaDoc(node: unknown): string | null {
  if (!record(node)) return null
  const notes = [node["title"], node["description"]].filter((v): v is string => typeof v === "string").map(doc)
  const text = notes.join(" — ")
  let decimal: string | null = null
  if (record(node["nornType"])) {
    const norn = node["nornType"]
    const parts = [`Exact decimal text${typeof norn["scale"] === "number" ? `, scale ${norn["scale"]}` : ""}`]
    if (record(norn["unit"]) && typeof norn["unit"]["code"] === "string") parts.push(`unit ${doc(norn["unit"]["code"])}`)
    decimal = `${parts.join(", ")}.`
  }
  return [text, decimal].filter((v): v is string => v !== null && v !== "").join(" ") || null
}

const DECIMAL_MEMBERS = new Set(["kind", "scale", "unit", "currencySource", "perUnit", "rounding", "additivity", "unitSource"])
const UNIT_SYSTEMS = ["ucum", "qudt"]
const ROUNDINGS = ["refuse", "toward_zero", "half_even", "half_away_from_zero", "floor"]
const ADDITIVITIES = ["undeclared", "additive", "semi_additive", "non_additive"]
const MEMBER_ID = /^[a-z][a-z0-9_]*$/
const unitCode = (unit: unknown): boolean => record(unit) && typeof unit["code"] === "string" && unit["code"] !== "" && !/\p{White_Space}/u.test(unit["code"])

function decimalShape(site: Node, refuse: (why: string) => never): void {
  const stray = Object.keys(site).find((member) => !DECIMAL_MEMBERS.has(member))
  if (stray !== undefined) refuse(`\`${stray}\` is not a Decimal member`)
  const scale = site["scale"]
  if (typeof scale !== "number" || !Number.isInteger(scale) || scale < 0) refuse("scale is not a whole number")
  for (const member of ["unit", "perUnit"]) {
    const unit = site[member]
    if (unit === undefined) continue
    if (!record(unit) || Object.keys(unit).some((k) => k !== "system" && k !== "code")) refuse(`${member} is not a unit reference`)
    const ref = unit as Node
    if (!UNIT_SYSTEMS.includes(ref["system"] as string)) refuse(`${member} names no unit system (${UNIT_SYSTEMS.join(", ")})`)
    if (typeof ref["code"] !== "string") refuse(`${member} has no code`)
  }
  const rounding = site["rounding"]
  if (rounding !== undefined && !ROUNDINGS.includes(rounding as string)) refuse(`rounding is not one of ${ROUNDINGS.join(", ")}`)
  const additivity = site["additivity"]
  if (additivity !== undefined) {
    const contract = additivity as Node
    const ratio = record(additivity) && contract["kind"] === "ratio"
      && typeof contract["numerator"] === "string" && typeof contract["denominator"] === "string" && Object.keys(contract).length === 3
    const plain = record(additivity) && ADDITIVITIES.includes(contract["kind"] as string) && Object.keys(contract).length === 1
    if (!ratio && !plain) refuse("additivity is not an aggregation contract")
  }
  const currencySource = site["currencySource"]
  if (currencySource !== undefined) {
    const source = currencySource as Node
    if (!record(currencySource) || Object.keys(source).some((k) => k !== "property" && k !== "links") || typeof source["property"] !== "string"
      || (source["links"] !== undefined && (!Array.isArray(source["links"]) || !source["links"].every((l) => typeof l === "string")))) refuse("currencySource is not a dimension path")
  }
  const unitSource = site["unitSource"]
  if (unitSource !== undefined && (!Array.isArray(unitSource) || !unitSource.every((id) => typeof id === "string"))) refuse("unitSource is not a list of property ids")
}

function decimalRefinement(norn: unknown, at: string): void {
  const refuse = (why: string): never => Result.getOrThrowWith(Result.gen(function* () { return yield* Result.fail(new CodegenError(at, `\`nornType\` is not a bounded Decimal refinement: ${why}`)) }), error => error)
  if (!record(norn) || norn["kind"] !== "decimal") refuse("it is not a decimal")
  const site = norn as Node
  decimalShape(site, refuse)
  if ((site["scale"] as number) > 18) refuse("scale is not an integer in 0..=18")
  const { unit, currencySource, perUnit } = site
  if (unit !== undefined && !unitCode(unit)) refuse("unit has no code")
  if (perUnit !== undefined && !unitCode(perUnit)) refuse("perUnit has no code")
  if (currencySource !== undefined) {
    const source = currencySource as { property: string; links?: readonly string[] }
    if (source.property.trim() === "" || (source.links ?? []).some((l) => l.trim() === "")) refuse("currencySource names no property")
  }
  if (unit !== undefined && currencySource !== undefined) refuse("a unit and a currency source are exclusive")
  if (perUnit !== undefined && (unit !== undefined || currencySource === undefined)) refuse("a per-unit rate needs a currency source and no unit")
}

function entityDecimal(type: Node, at: string): void {
  const refuse = (why: string): never => Result.getOrThrowWith(Result.gen(function* () { return yield* Result.fail(new CodegenError(at, why)) }), error => error)
  decimalShape(type, (why) => refuse(`a decimal is not well-formed: ${why}`))
  const scale = type["scale"] as number
  const exactProfile = type["perUnit"] !== undefined || (type["rounding"] !== undefined && type["rounding"] !== "refuse")
  const max = exactProfile ? 18 : 28
  if (scale > max) refuse(`a decimal's scale is not an integer in 0..=${max}${exactProfile ? " (a rate or a rounding decimal)" : ""}`)
  const { unit, currencySource, perUnit, unitSource } = type
  if (perUnit !== undefined && (currencySource === undefined || unit !== undefined || !unitCode(perUnit))) refuse("a per-unit rate needs a currency source, no unit and a code")
  if (unit !== undefined && !unitCode(unit)) refuse("a unit code must be non-blank without whitespace")
  if (Array.isArray(unitSource) && unitSource.length > 0) {
    if (unit !== undefined || currencySource !== undefined || perUnit !== undefined) refuse("a decimal with a static unit, a currency source or a rate declares no unit source")
    const ids = unitSource as string[]
    if (new Set(ids).size !== ids.length || ids.some((id) => !MEMBER_ID.test(id))) refuse("a unit source names distinct member ids matching [a-z][a-z0-9_]*")
  }
}

function schemaType(
  schema: unknown,
  at: string,
  depth: number,
  mode: Mode,
  root = false,
  omit: ReadonlySet<string> = new Set(),
  optional: ReadonlySet<string> = new Set(),
): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (!record(schema)) return yield* Result.fail(new CodegenError(at, "a schema node is not an object"))
    const type = schema["type"]
    if (Array.isArray(type)) return unionType(schema, type, at, depth, mode)
    const baseAllowed = typeof type === "string" ? ADMITTED.get(type) : undefined
    if (baseAllowed === undefined || typeof type !== "string") return yield* Result.fail(new CodegenError(at, `schema type ${JSON.stringify(type)} is not in the closed dialect`))
    const allowed = [...baseAllowed, ...(mode === "input" ? LABELS : []), ...(root && mode === "input" && type === "object" ? ["x-norn"] : [])]
    const unknown = Object.keys(schema).find((member) => !allowed.includes(member))
    if (unknown !== undefined) return yield* Result.fail(new CodegenError(at, `\`${unknown}\` is not admitted in a closed \`${type}\` schema`))
    for (const label of LABELS) {
      if (schema[label] !== undefined && typeof schema[label] !== "string") return yield* Result.fail(new CodegenError(at, `\`${label}\` is not a string`))
    }
    switch (type) {
      case "string": {
        const values = schema["enum"]
        if (values === undefined) return "string"
        if (!Array.isArray(values) || values.length === 0 || !values.every((v) => typeof v === "string") || new Set(values).size !== values.length) {
          return yield* Result.fail(new CodegenError(at, "`enum` is not a non-empty list of distinct strings"))
        }
        return values.map((v) => JSON.stringify(v)).join(" | ")
      }
      case "integer": return "number"
      case "number": {
        const norn = schema["nornType"]
        if (norn === undefined) return "number"
        decimalRefinement(norn, at)
        return "string"
      }
      case "boolean": return "boolean"
      case "null": return "null"
      case "array": return `ReadonlyArray<${schemaType(schema["items"], `${at}/items`, depth, mode)}>`
      case "object": return objectType(schema, at, depth, mode, omit, optional)
      default: return yield* Result.fail(new CodegenError(at, `schema type ${JSON.stringify(type)} is not in the closed dialect`))
    }
  }), error => error)
}

function unionType(schema: Node, members: readonly unknown[], at: string, depth: number, mode: Mode): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (!members.every((m) => typeof m === "string")) return yield* Result.fail(new CodegenError(at, "a type array holds a non-name"))
    const names = [...new Set(members as string[])].sort()
    if (names.length !== members.length) return yield* Result.fail(new CodegenError(at, "a type array repeats a name"))
    if (names.join() === JSON_DOMAIN) {
      if (mode !== "input") return yield* Result.fail(new CodegenError(at, "the JSON value domain leaf is admitted in an action input only"))
      if (Object.keys(schema).length !== 1) return yield* Result.fail(new CodegenError(at, "the JSON value domain leaf admits only `type`"))
      return "NornJson"
    }
    const inner = names.filter((name) => name !== "null")
    if (names.length !== 2 || inner.length !== 1) return yield* Result.fail(new CodegenError(at, `type array ${names.join(" | ")} is neither a nullable leaf nor the JSON value domain`))
    if (mode === "input" && !SCALARS.has(inner[0]!)) return yield* Result.fail(new CodegenError(at, `a nullable \`${inner[0]}\` is not admitted in an action input`))
    return `${schemaType({ ...schema, type: inner[0] }, at, depth, mode)} | null`
  }), error => error)
}

function objectType(schema: Node, at: string, depth: number, mode: Mode, omit: ReadonlySet<string>, optional: ReadonlySet<string>): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (schema["additionalProperties"] !== false) return yield* Result.fail(new CodegenError(at, "an object schema is not closed (`additionalProperties: false`)"))
    const properties = schema["properties"]
    if (!record(properties)) return yield* Result.fail(new CodegenError(at, "an object schema has no `properties` object"))
    const requiredList = schema["required"] ?? []
    if (!Array.isArray(requiredList) || !requiredList.every((name) => typeof name === "string" && Object.hasOwn(properties, name))) {
      return yield* Result.fail(new CodegenError(at, "`required` names a member the object does not declare"))
    }
    const required = new Set(requiredList as string[])
    const lines: string[] = []
    for (const name of Object.keys(properties).sort(compare)) {
      const child = properties[name]
      const rendered = schemaType(child, `${at}/properties/${pointer(name)}`, depth + 1, mode)
      if (omit.has(name)) continue
      const comment = schemaDoc(child)
      const present = required.has(name) && !optional.has(name)
      lines.push(`${comment === null ? "" : `${pad(depth + 1)}/** ${comment} */\n`}${pad(depth + 1)}readonly ${key(name)}${present ? "" : "?"}: ${rendered}`)
    }
    return lines.length === 0 ? CLOSED_EMPTY : `{\n${lines.join("\n")}\n${pad(depth)}}`
  }), error => error)
}

function callerInput(payload: Node, at: string): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    const schema = payload["inputSchema"]
    if (!record(schema)) return yield* Result.fail(new CodegenError(`${at}#/inputSchema`, "the input schema is not an object"))
    if (schema["type"] !== "object") return yield* Result.fail(new CodegenError(`${at}#/inputSchema`, "an action input is not a closed object"))
    const derive = payload["derive"] ?? []
    if (!Array.isArray(derive)) return yield* Result.fail(new CodegenError(`${at}#/derive`, "`derive` is not a list"))
    const omit = new Set<string>(), optional = new Set<string>()
    derive.forEach((step: unknown, index) => Result.getOrThrowWith(Result.gen(function* () {
      const inputRequired = record(step) ? step["inputRequired"] : undefined
      if (!record(step) || typeof step["field"] !== "string" || !isCoreProgram(step["expression"]) || (inputRequired !== undefined && typeof inputRequired !== "boolean")) {
        return yield* Result.fail(new CodegenError(`${at}#/derive/${index}`, "a derivation is not `{ field, expression, inputRequired }`"))
      }
      if (inputRequired ?? true) return
      if (mayReadActor(step["expression"])) omit.add(step["field"])
      else optional.add(step["field"])
    }), error => error))
    return schemaType(schema, `${at}#/inputSchema`, 2, "input", true, omit, optional)
  }), error => error)
}

interface Property { readonly id: string; readonly type: unknown; readonly constraints?: unknown; readonly description?: unknown }
const nullable = (type: string, constraints: unknown): string =>
  record(constraints) && constraints["nullable"] === true && !type.endsWith("| null") ? `${type} | null` : type

function propertyType(type: unknown, at: string, catalog: Catalog, depth: number, seen: readonly string[] = []): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (!record(type)) return yield* Result.fail(new CodegenError(at, "a property type is not an object"))
    switch (type["kind"]) {
      case "text": case "timestamp": case "date": case "duration": return "string"
      case "integer": return "number"
      case "decimal": entityDecimal(type, at); return "string"
      case "decimal-binding": return "string"
      case "boolean": return "boolean"
      case "json-ext": return "NornJson"
      case "enum": {
        const values = type["values"]
        if (!Array.isArray(values) || values.length === 0) return yield* Result.fail(new CodegenError(at, "an enum lists no values"))
        return values.map((v: { value?: unknown }) => Result.getOrThrowWith(Result.gen(function* () {
          if (typeof v?.value !== "string") return yield* Result.fail(new CodegenError(at, "an enum value is not a string"))
          return JSON.stringify(v.value)
        }), error => error)).join(" | ")
      }
      case "record": {
        const members = type["members"]
        if (!Array.isArray(members)) return yield* Result.fail(new CodegenError(at, "a record lists no members"))
        return fieldsType(members as Property[], at, catalog, depth, seen)
      }
      case "ref": {
        const name = type["name"]
        if (typeof name !== "string") return yield* Result.fail(new CodegenError(at, "a ref names no value type"))
        const shared = catalog.get(name)
        if (shared === undefined) return yield* Result.fail(new CodegenError(at, `value type \`${name}\` is in neither the set nor its base; pass its catalog with --base`))
        if (seen.includes(name)) return yield* Result.fail(new CodegenError(at, `value type \`${name}\` refers to itself`))
        shared.used = true
        return nullable(propertyType(shared.def.type, `${at}(${name})`, catalog, depth, [...seen, name]), shared.def.constraints)
      }
      default: return yield* Result.fail(new CodegenError(at, `property type ${JSON.stringify(type["kind"])} is not in EntityIR v2`))
    }
  }), error => error)
}

function fieldsType(properties: readonly Property[], at: string, catalog: Catalog, depth: number, seen: readonly string[] = []): string {
  if (properties.length === 0) return CLOSED_EMPTY
  const ids = new Set<string>()
  const lines = [...properties].sort((a, b) => compare(String(a?.id), String(b?.id))).map((property) => Result.getOrThrowWith(Result.gen(function* () {
    if (!record(property) || typeof property.id !== "string") return yield* Result.fail(new CodegenError(at, "a property has no id"))
    if (ids.has(property.id)) return yield* Result.fail(new CodegenError(at, `property \`${property.id}\` is declared twice`))
    ids.add(property.id)
    const type = nullable(propertyType(property.type, `${at}/${property.id}`, catalog, depth + 1, seen), property.constraints)
    const comment = typeof property.description === "string" ? `${pad(depth + 1)}/** ${doc(property.description)} */\n` : ""
    return `${comment}${pad(depth + 1)}readonly ${key(property.id)}: ${type}`
  }), error => error))
  return `{\n${lines.join("\n")}\n${pad(depth)}}`
}

interface ObjectTypeDef { readonly name: string; readonly extends?: string; readonly properties?: readonly Property[] }
interface Owned<T> { readonly artifact: Envelope; readonly value: T; readonly base: boolean; used?: boolean }
type Catalog = Map<string, Owned<unknown> & { readonly def: Property }>
interface Envelope { readonly artifactId: string; readonly irVersion: string; readonly kind: string; readonly version?: unknown; readonly payload?: unknown }
const ENTITY_MEMBERS = new Set(["entityVersion", "extensions", "mutationAuthority", "objectType", "interface", "objectTypeExtension", "propertyTypes", "markings"])
const ENTITY_SHAPES = ["objectType", "interface", "objectTypeExtension", "propertyTypes", "markings"]
type OwnedExtension = Owned<{ readonly target: string; readonly properties: readonly Property[] }>
interface Collected {
  readonly actions: Map<string, Owned<Node>>
  readonly objects: Map<string, Owned<ObjectTypeDef>>
  readonly extensions: OwnedExtension[]
  readonly extensionsByTarget: Map<string, OwnedExtension[]>
  readonly catalog: Catalog
}

function collect(set: readonly unknown[], base: readonly unknown[]): Collected {
  return Result.getOrThrowWith(Result.gen(function* () {
    const out: Collected = { actions: new Map(), objects: new Map(), extensions: [], extensionsByTarget: new Map(), catalog: new Map() }
    const envelopes = new Map<string, { readonly artifact: Envelope; readonly base: boolean }>()
    for (const [list, isBase] of [[set, false], [base, true]] as const) {
      for (const value of list) {
        if (!isArtifact(value)) return yield* Result.fail(new CodegenError(isBase ? "--base" : "$", "the set holds a document that is not an artifact envelope"))
        const prior = envelopes.get(value.artifactId)
        if (prior !== undefined) {
          if (prior.base === isBase && !same(prior.artifact, value)) return yield* Result.fail(new CodegenError(value.artifactId, "the artifact appears twice with different content"))
          continue
        }
        envelopes.set(value.artifactId, { artifact: value, base: isBase })
      }
    }
    const claim = <T>(map: Map<string, Owned<T>>, name: string, owned: Owned<T>, what: string) => Result.getOrThrowWith(Result.gen(function* () {
      const prior = map.get(name)
      if (prior !== undefined && !same(prior.value, owned.value)) {
        return yield* Result.fail(new CodegenError(owned.artifact.artifactId, `${what} \`${name}\` is also defined by ${prior.artifact.artifactId}`))
      }
      if (prior === undefined || (prior.base && !owned.base)) map.set(name, owned)
    }), error => error)
    for (const { artifact, base: isBase } of [...envelopes.values()].sort((a, b) => compare(a.artifact.artifactId, b.artifact.artifactId))) {
      const at = artifact.artifactId
      const payload = artifact.payload
      if (artifact.kind === "action") {
        if (!record(payload)) return yield* Result.fail(new CodegenError(at, "an action payload is not an object"))
        if (isBase) continue
        const actionId = payload["actionId"]
        if (typeof actionId !== "string") return yield* Result.fail(new CodegenError(at, "an action has no actionId"))
        if (out.actions.has(actionId)) return yield* Result.fail(new CodegenError(at, `action \`${actionId}\` is also defined by ${out.actions.get(actionId)!.artifact.artifactId}`))
        out.actions.set(actionId, { artifact, value: payload, base: false })
        continue
      }
      if (artifact.kind !== "entity") continue
      if (!record(payload)) return yield* Result.fail(new CodegenError(at, "an entity payload is not an object"))
      if ("fields" in payload || "objectKind" in payload) return yield* Result.fail(new CodegenError(at, "EntityIR v1 is not typed by codegen; recompile the type as EntityIR v2"))
      if (payload["entityVersion"] !== "2.0") return yield* Result.fail(new CodegenError(at, `entityVersion ${JSON.stringify(payload["entityVersion"])} is not EntityIR v2`))
      const stray = Object.keys(payload).find((member) => !ENTITY_MEMBERS.has(member))
      if (stray !== undefined) return yield* Result.fail(new CodegenError(at, `entity payload member \`${stray}\` is not EntityIR v2`))
      if (!ENTITY_SHAPES.some((shape) => shape in payload)) return yield* Result.fail(new CodegenError(at, "an entity payload declares no object type, interface, extension or catalog"))
      if ("objectType" in payload) {
        const type = payload["objectType"]
        if (!record(type) || typeof type["name"] !== "string") return yield* Result.fail(new CodegenError(at, "an object type has no name"))
        claim(out.objects, type["name"], { artifact, value: type as unknown as ObjectTypeDef, base: isBase }, "object type")
      }
      if ("objectTypeExtension" in payload) {
        const extension = payload["objectTypeExtension"]
        if (!record(extension) || typeof extension["target"] !== "string") return yield* Result.fail(new CodegenError(at, "an extension names no target"))
        const properties = extension["properties"] ?? []
        if (!Array.isArray(properties)) return yield* Result.fail(new CodegenError(at, "an extension's properties are not a list"))
        out.extensions.push({ artifact, value: { target: extension["target"], properties: properties as Property[] }, base: isBase })
      }
      if ("propertyTypes" in payload) {
        const defs = payload["propertyTypes"]
        if (!Array.isArray(defs)) return yield* Result.fail(new CodegenError(at, "`propertyTypes` is not a list"))
        for (const def of defs as Node[]) {
          if (!record(def) || typeof def["name"] !== "string") return yield* Result.fail(new CodegenError(at, "a shared value type has no name"))
          const property: Property = { id: def["name"], type: def["type"], constraints: def["constraints"], description: def["description"] }
          claim(out.catalog as Map<string, Owned<unknown>>, def["name"], { artifact, value: def, base: isBase, def: property } as Owned<unknown> & { def: Property }, "value type")
        }
      }
    }
    out.extensions.sort((a, b) => compare(a.artifact.artifactId, b.artifact.artifactId))
    for (const extension of out.extensions) {
      let bucket = out.extensionsByTarget.get(extension.value.target)
      if (!bucket) { bucket = []; out.extensionsByTarget.set(extension.value.target, bucket) }
      bucket.push(extension)
    }
    return out
  }), error => error)
}

function objectProperties(name: string, found: Collected, chain: readonly string[] = []): Property[] {
  return Result.getOrThrowWith(Result.gen(function* () {
    const owned = found.objects.get(name)
    if (owned === undefined) return yield* Result.fail(new CodegenError(chain.at(-1) ?? name, `supertype \`${name}\` is in neither the set nor its base; pass it with --base`))
    if (chain.includes(name)) return yield* Result.fail(new CodegenError(owned.artifact.artifactId, `\`extends\` cycles through \`${name}\``))
    owned.used = true
    const byId = new Map<string, Property>()
    const type = owned.value
    if (type.extends !== undefined) for (const p of objectProperties(type.extends, found, [...chain, name])) byId.set(p.id, p)
    for (const p of type.properties ?? []) byId.set(p.id, p)
    for (const extension of found.extensionsByTarget.get(name) ?? []) {
      extension.used = true
      for (const p of extension.value.properties) {
        if (byId.has(p.id)) return yield* Result.fail(new CodegenError(extension.artifact.artifactId, `extension member \`${p.id}\` shadows a member of \`${name}\``))
        byId.set(p.id, p)
      }
    }
    return [...byId.values()]
  }), error => error)
}

const ISLAND_VALUES: ReadonlyMap<string, string> = new Map([
  ["text", "string"], ["integer", "number"], ["number", "number"], ["boolean", "boolean"],
  ["date", "string"], ["timestamp", "string"], ["duration", "string"], ["json", "NornJson"],
])
const ISLAND_TIERS: ReadonlyMap<string, string> = new Map([
  ["opaque_island", "presentational"], ["contract_checked", "stateful"],
])

function islandMembers(fields: unknown, at: string): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (fields === undefined) return CLOSED_EMPTY
    if (!Array.isArray(fields)) return yield* Result.fail(new CodegenError(at, "members are not a list"))
    if (fields.length === 0) return CLOSED_EMPTY
    const lines = (fields as unknown[]).map((field) => Result.getOrThrowWith(Result.gen(function* () {
      if (!record(field) || typeof field["fieldId"] !== "string" || typeof field["type"] !== "string") return yield* Result.fail(new CodegenError(at, "a member has no fieldId or type"))
      const type = ISLAND_VALUES.get(field["type"])
      if (type === undefined) return yield* Result.fail(new CodegenError(`${at}/${field["fieldId"]}`, `value type \`${field["type"]}\` is outside the closed set`))
      return { id: field["fieldId"], text: `readonly ${key(field["fieldId"])}: ${field["required"] === true ? type : `${type} | null`}` }
    }), error => error)).sort((a, b) => compare(a.id, b.id))
    return `{ ${lines.map((line) => line.text).join("; ")} }`
  }), error => error)
}

function collectIslands(set: readonly unknown[]): { readonly artifacts: readonly Node[]; readonly lines: readonly string[] } {
  const artifacts: Node[] = []
  const rendered: Array<{ readonly id: string; readonly text: string }> = []
  for (const value of set) {
    if (!record(value) || value["kind"] !== "widget") continue
    const at = String(value["artifactId"])
    const payload = value["payload"]
    const ux = record(payload) ? payload["ux"] : undefined
    const catalog = record(ux) ? ux["catalog"] : undefined
    if (catalog === undefined) continue
    const entries = Result.getOrThrowWith(Result.gen(function* () {
      if (!Array.isArray(catalog)) return yield* Result.fail(new CodegenError(at, "the widget's catalog is not a list"))
      return (catalog as unknown[]).flatMap((entry) => Result.getOrThrowWith(Result.gen(function* () {
        if (!record(entry) || typeof entry["entryId"] !== "string" || typeof entry["trust"] !== "string") return yield* Result.fail(new CodegenError(at, "a catalog entry has no entryId or trust"))
        const tier = ISLAND_TIERS.get(entry["trust"])
        if (tier === undefined) return []
        const where = `${at}#/ux/catalog/${entry["entryId"]}`
        const events = entry["events"] === undefined ? [] : entry["events"]
        if (!Array.isArray(events)) return yield* Result.fail(new CodegenError(where, "events are not a list"))
        const eventLines = (events as unknown[]).map((event) => Result.getOrThrowWith(Result.gen(function* () {
          if (!record(event) || typeof event["eventId"] !== "string") return yield* Result.fail(new CodegenError(where, "an event has no eventId"))
          return { id: event["eventId"], text: `readonly ${key(event["eventId"])}: ${islandMembers(event["payload"], `${where}/${event["eventId"]}`)}` }
        }), error => error)).sort((a, b) => compare(a.id, b.id))
        const eventsType = eventLines.length === 0 ? CLOSED_EMPTY : `{ ${eventLines.map((line) => line.text).join("; ")} }`
        return [{ id: entry["entryId"], text: `    readonly ${key(entry["entryId"])}: { readonly tier: "${tier}"; readonly props: ${islandMembers(entry["props"], `${where}/props`)}; readonly events: ${eventsType} }` }]
      }), error => error)).sort((a, b) => compare(a.id, b.id))
    }), error => error)
    if (entries.length === 0) continue
    artifacts.push(value)
    rendered.push({ id: at, text: `  readonly ${key(at)}: {\n${entries.map((entry) => entry.text).join("\n")}\n  }` })
  }
  if (rendered.length === 0) return { artifacts, lines: [] }
  rendered.sort((a, b) => compare(a.id, b.id))
  return {
    artifacts,
    lines: [
      "/** Each widget id → each catalog island it declares: its tier, its typed props and its typed events. */",
      `export type WidgetIslands = {\n${rendered.map((widget) => widget.text).join("\n")}\n}`,
      "",
      "/** An island's `emit`: one of its declared events, with that event's typed payload. */",
      "export type IslandEmit<Events> = <K extends keyof Events & string>(event: K, payload: Events[K]) => void",
      "",
      "export type RequiredCatalogRegistry<W extends keyof WidgetIslands, States> = {",
      "  readonly [E in keyof WidgetIslands[W]]: WidgetIslands[W][E] extends { readonly tier: \"stateful\"; readonly props: infer P; readonly events: infer V }",
      "    ? (island: { readonly props: P; readonly emit: IslandEmit<V>; readonly states: States }) => unknown",
      "    : WidgetIslands[W][E] extends { readonly props: infer P; readonly events: infer V }",
      "      ? (island: { readonly props: P; readonly emit: IslandEmit<V> }) => unknown",
      "      : never",
      "}",
      "",
    ],
  }
}

const HEADER = [
  "// Generated by `norn codegen --ts`. Do not edit: change the definitions and regenerate.",
  "// Types only: this file declares no runtime value.",
  "",
  "/** Any JSON value: an open `json` leaf. */",
  "export type NornJson = null | boolean | number | string | ReadonlyArray<NornJson> | { readonly [key: string]: NornJson }",
  "",
]

export interface GenerateOptions {
  /** Artifacts that resolve value types, supertypes and extensions but are not typed themselves. */
  readonly base?: readonly unknown[]
}

/** The `.d.ts` text for an artifact set. Pure: the same set and base always yield the same bytes, in any order. */
export function generateTypes(artifacts: readonly unknown[], options: GenerateOptions = {}): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    const found = collect(artifacts, options.base ?? [])
    for (const extension of found.extensions) {
      if (!extension.base && !found.objects.has(extension.value.target)) return yield* Result.fail(new CodegenError(extension.artifact.artifactId, `extension target \`${extension.value.target}\` is in neither the set nor its base`))
    }
    const actionEntries = [...found.actions.keys()].sort(compare).map((actionId) => {
      const { artifact, value: payload } = found.actions.get(actionId)!
      const comment = schemaDoc(payload)
      const input = callerInput(payload, artifact.artifactId)
      const output = schemaType(payload["outputSchema"], `${artifact.artifactId}#/outputSchema`, 2, "output")
      return `${comment === null ? "" : `  /** ${comment} */\n`}  readonly ${key(actionId)}: {\n    readonly input: ${input}\n    readonly output: ${output}\n  }`
    })
    const objectEntries = [...found.objects.entries()].filter(([, owned]) => !owned.base).map(([name]) => name).sort(compare).map((name) => {
      const owned = found.objects.get(name)!
      return `  readonly ${key(name)}: ${fieldsType(objectProperties(name, found), owned.artifact.artifactId, found.catalog, 1)}`
    })
    const islands = collectIslands(artifacts)
    const typed = [
      ...found.actions.values(),
      ...[...found.objects.values()].filter((o) => !o.base || o.used),
      ...found.extensions.filter((e) => !e.base || e.used),
      ...[...found.catalog.values()].filter((c) => !c.base || c.used),
      ...islands.artifacts.map((artifact) => ({ artifact: artifact as unknown as Envelope })),
    ].map((owned) => ({ artifactId: owned.artifact.artifactId, version: String(owned.artifact.version), payload: owned.artifact.payload as Json }))
    const unique = [...new Map(typed.map((t) => [t.artifactId, t])).values()].sort((a, b) => compare(a.artifactId, b.artifactId))
    const digest = createHash("sha256").update(canonicalJson(unique)).digest("hex")
    const block = (entries: string[]) => (entries.length === 0 ? "{}" : `{\n${entries.join("\n")}\n}`)
    return [
      ...HEADER,
      "/** sha256 over the canonical JSON of the definitions this file types and every base definition they resolve through. */",
      `export type DefinitionsDigest = "sha256:${digest}"`,
      "",
      "/** Each action id → the input a caller sends (actor-derived fields excluded) and the output it declares. */",
      `export type ActionMap = ${block(actionEntries)}`,
      "",
      "/** Each object type → its stored fields (every field present; nullable ones may be `null`). */",
      `export type ObjectMap = ${block(objectEntries)}`,
      "",
      ...islands.lines,
      "/** The typed surface of this definition set. */",
      "export interface NornDefinitions {",
      "  readonly actions: ActionMap",
      "  readonly objects: ObjectMap",
      "  readonly definitionsDigest: DefinitionsDigest",
      "}",
      "",
    ].join("\n")
  }), error => error)
}

/** The artifacts of a compiled set: a JSON array (`norn compile --out`), one envelope, or a directory of envelopes. */
export function readArtifactSet(path: string): unknown[] {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (path.endsWith(".ts")) {
      return yield* Result.fail(new CodegenError(path, "compile TypeScript sources with `norn compile --out` (or `norn compile --client-out`) before running `norn-ts codegen --ts`"))
    }
    if (statSync(path).isDirectory()) {
      const files = readdirSync(path).filter((f) => f.endsWith(".json")).sort().map((f) => join(path, f))
      const out: unknown[] = []
      for (const file of files) {
        const value = parseArtifactJson(readFileSync(file, "utf8"))
        if (isArtifact(value)) out.push(value)
      }
      return out
    }
    const value = parseArtifactJson(readFileSync(path, "utf8"))
    if (Array.isArray(value)) return value
    if (isArtifact(value)) return [value]
    return yield* Result.fail(new CodegenError(path, "not an artifact set: expected a JSON array of artifact envelopes"))
  }), error => error)
}

const USAGE = "usage: norn-ts codegen --ts <artifacts.json|artifact-dir> [--base <artifacts.json|artifact-dir>]... [--out FILE.d.ts] [--check]\n"

/** `norn-ts codegen --ts`: emits deterministic types-only `.d.ts` for compiled EntityIR v2 / ActionIR JSON artifact sets. */
export function codegenCli(args: readonly string[]): Promise<number> {
  return Effect.runPromise(Effect.sync(() => {
    const positional: string[] = [], bases: string[] = []
    let ts = false, check = false, out: string | undefined
    for (let i = 0; i < args.length; i++) {
      const arg = args[i]!
      if (arg === "--ts") ts = true
      else if (arg === "--check") check = true
      else if (arg === "--out" || arg === "--base") {
        const value = args[++i]
        if (value === undefined) { currentProcess().stderr.write(USAGE); return 2 }
        if (arg === "--out") out = value
        else bases.push(value)
      } else if (arg.startsWith("-")) { currentProcess().stderr.write(USAGE); return 2 }
      else positional.push(arg)
    }
    const input = positional[0]
    if (!ts || input === undefined || positional.length > 1 || (check && out === undefined)) { currentProcess().stderr.write(USAGE); return 2 }
    for (const path of [input, ...bases]) {
      if (!existsSync(path)) { currentProcess().stderr.write(`codegen: ${path} does not exist\n`); return 2 }
    }
    const base = bases.flatMap((path) => readArtifactSet(resolve(path)))
    const artifacts = readArtifactSet(resolve(input))
    const text = generateTypes(artifacts, { base })
    if (out === undefined) { currentProcess().stdout.write(text); return 0 }
    if (check) {
      const current = existsSync(out) ? readFileSync(out, "utf8") : null
      if (current === text) return 0
      currentProcess().stderr.write(`codegen: ${out} ${current === null ? "is missing" : "is out of date"}; run norn-ts codegen --ts ${input} --out ${out}\n`)
      return 1
    }
    writeFileSync(out, text)
    return 0
  }).pipe(Effect.catchCause(cause => {
    const error = Cause.squash(cause)
    if (error instanceof CodegenError) { currentProcess().stderr.write(`codegen: ${error.message}\n`); return Effect.succeed(1) }
    return Effect.die(error)
  })))
}
