import { currentProcess, exit } from "../runtime-process.ts"
import { Result } from "effect"
import { ValidationError } from "../validation.ts"
/**
 * Typed client codegen: renders a signed `generated/norn.ts` with one row type (marked properties are
 * `Masked` and say so in their JSDoc), branded id codec and row decoder per object type, one typed
 * caller (with its consumption mode and required confirmation) and refusal union per action, and one
 * row type and `view.<name>` query per view, from the compiled v2 module (or the client schema derived from it). Regenerate instead of editing; the header carries the sha256 the
 * `no-generated-edits` lint rule checks.
 *
 *     bun src/codegen/v2.ts <compiled-output-or-client-schema.json> <generated/norn.ts>
 */
import { createHash } from "node:crypto"
import { readFileSync, writeFileSync } from "../file-system.ts"
import { basename } from "node:path"
import type { Consumption, FieldSchema, RequiredConfirmation } from "../client/index.ts"

/** The fields of one object type (properties, its lifecycle `status`, links) and each marked property's markings. */
export interface ClientObject {
  readonly fields: Readonly<Record<string, FieldSchema>>
  readonly markings: Readonly<Record<string, ReadonlyArray<string>>>
}

/**
 * One action: the object type of each bound object, its input schema, the payload of every refusal it
 * may raise, the strictest consumption mode of the object types it consumes, and how a UI confirms it.
 */
export interface ClientAction {
  readonly ids: Readonly<Record<string, string>>
  readonly input: Readonly<Record<string, FieldSchema>>
  readonly refusals: Readonly<Record<string, Readonly<Record<string, FieldSchema>>>>
  readonly consumption: Consumption
  readonly requiredConfirmation: RequiredConfirmation
}

/** One view: its typed output columns and its default and largest row limits. */
export interface ClientView {
  readonly fields: Readonly<Record<string, FieldSchema>>
  readonly defaultLimit: number
  readonly maxLimit: number
}

/** Everything a typed client needs, keyed by qualified object type, action id and view id. */
export interface ClientSchema {
  readonly objects: Readonly<Record<string, ClientObject>>
  readonly actions: Readonly<Record<string, ClientAction>>
  readonly views?: Readonly<Record<string, ClientView>>
}

type Json = Readonly<Record<string, unknown>>

const isRecord = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value)
const record = (value: unknown): Json => (isRecord(value) ? value : {})
const text = (value: unknown, what: string): string => Result.getOrThrowWith(Result.gen(function* () {
    if (typeof value !== "string") return yield* Result.fail(new ValidationError(`client schema: ${what} must be a string`))
    return value
  }), error => error)
const entries = (value: unknown): ReadonlyArray<[string, unknown]> => Object.entries(record(value))
const strings = (value: unknown, what: string): ReadonlyArray<string> => (Array.isArray(value) ? value.map((item) => text(item, what)) : [])
const CONSUMPTION: ReadonlyArray<Consumption> = ["unrestricted", "affine", "linear"]
const CONFIRMATION: ReadonlyArray<RequiredConfirmation> = ["none", "click", "typed"]
/** `value` as one of `allowed`; the first (least strict) when it is not a string. */
const mode = <T extends string>(allowed: ReadonlyArray<T>, value: unknown, what: string): T => Result.getOrThrowWith(Result.gen(function* () {
    const least = allowed[0]
    if (least === undefined) return yield* Result.fail(new ValidationError(`client schema: no ${what} is known`))
    if (typeof value !== "string") return least
    const found = allowed.find((item) => item === value)
    if (found === undefined) return yield* Result.fail(new ValidationError(`client schema: unknown ${what} ${JSON.stringify(value)}`))
    return found
  }), error => error)
/** Whether `ui` (an object of flags or a list of effect names) declares the effect `name`. */
const flagged = (ui: unknown, name: string): boolean => (Array.isArray(ui) ? ui.includes(name) : record(ui)[name] === true)
const nonEmpty = (value: unknown): boolean => Array.isArray(value) && value.length > 0

/**
 * ACTION-CATALOG-UI-1: an action that declares a destructive or irreversible effect is confirmed by
 * typing; one that consumes a restricted object, moves a ledgered quantity, issues a command or moves
 * money, by a click; any other needs no confirmation.
 */
const confirmationOf = (consumption: Consumption, ui: unknown, effects: boolean): RequiredConfirmation => {
  if (flagged(ui, "destructive") || flagged(ui, "irreversible")) return "typed"
  return consumption !== "unrestricted" || effects || nonEmpty(record(ui)["money"]) ? "click" : "none"
}

const markingsOf = (properties: unknown): Record<string, ReadonlyArray<string>> =>
  Object.fromEntries(
    entries(properties)
      .map(([name, property]): [string, ReadonlyArray<string>] => [name, strings(record(property)["markings"], "a marking")])
      .filter(([, marks]) => marks.length > 0),
  )

/** The client field of one serialized `CoreType` (or client field), without store-only details (rounding, units). */
export function fieldOf(type: unknown): FieldSchema {
  return Result.getOrThrowWith(Result.gen(function* () {
    const ty = record(type)
    const kind = text(ty["kind"], "a core type kind")
    const bounds = (value: unknown): { readonly scale: number; readonly lo: string; readonly hi: string } => {
      const spec = record(value)
      return { scale: Number(spec["scale"]), lo: text(spec["lo"], "lo"), hi: text(spec["hi"], "hi") }
    }
    switch (kind) {
      case "bool":
      case "currency":
      case "instant":
      case "date":
      case "duration":
      case "json-ext":
        return { kind }
      case "int": {
        const bound = (raw: unknown): number | `${bigint}` => Result.getOrThrowWith(Result.gen(function* () {
            if (typeof raw === "number" && Number.isSafeInteger(raw)) return raw
            if (typeof raw === "string" && raw.length <= 20 && /^-?[1-9]\d+$/.test(raw)) {
              const n = BigInt(raw)
              if (String(n) === raw && BigInt.asIntN(64, n) === n && (n < Number.MIN_SAFE_INTEGER || n > Number.MAX_SAFE_INTEGER)) return `${n}` as const
            }
            return yield* Result.fail(new ValidationError("client schema requires canonical signed integer bounds"))
          }), error => error)
        const lo = bound(ty["lo"])
        const hi = bound(ty["hi"])
        if (BigInt(lo) > BigInt(hi)) return yield* Result.fail(new ValidationError("client schema integer bounds are inverted"))
        return { kind, lo, hi }
      }
      case "decimal":
        return { kind, ...bounds(ty) }
      case "quantity":
        return { kind, amount: bounds(ty["amount"]) }
      case "text":
        return { kind, maxBytes: Number(ty["maxBytes"]) }
      case "enum":
        return { kind, values: Array.isArray(ty["values"]) ? ty["values"].map((value) => text(value, "an enum value")) : [] }
      case "option":
        return { kind, inner: fieldOf(ty["inner"]) }
      case "list":
        return { kind, elem: fieldOf(ty["elem"]), maxLen: Number(ty["maxLen"]) }
      case "record":
        return { kind, members: Object.fromEntries(entries(ty["members"]).map(([name, member]) => [name, fieldOf(member)])) }
      case "link":
      case "links":
        return { kind, target: text(ty["target"], "a link target") }
      default:
        return yield* Result.fail(new ValidationError(`client schema: unknown core type kind ${JSON.stringify(kind)}`))
    }
  }), error => error)
}

const fields = (value: unknown): Readonly<Record<string, FieldSchema>> => Object.fromEntries(entries(value).map(([name, field]) => [name, fieldOf(field)]))

const linkField = (link: unknown): FieldSchema => {
  const spec = record(link)
  const target = text(spec["target"], "a link target")
  const cardinality = record(spec["cardinality"])
  if (cardinality["to"] === "many") return { kind: "links", target }
  return cardinality["required"] === true ? { kind: "link", target } : { kind: "option", inner: { kind: "link", target } }
}

/** The client schema of a compiled v2 module (`norn_authoring::compiler::v2::Output` as JSON). */
export function clientSchemaFromOutput(output: unknown): ClientSchema {
  const objects: Record<string, ClientObject> = {}
  const actions: Record<string, ClientAction> = {}
  const views: Record<string, ClientView> = {}
  const declared = new Map<string, Readonly<Record<string, FieldSchema>>>()
  const consumptions = new Map<string, Consumption>()
  const ledgered = new Set<string>()
  const definitions = record(output)["definitions"]
  const all = Array.isArray(definitions) ? definitions.map(record) : []
  for (const { kind, payload } of all) {
    const body = record(payload)
    if (kind === "refusal") declared.set(text(body["code"], "a refusal code"), fields(body["payload"]))
    if (kind === "object") consumptions.set(text(body["name"], "an object name"), mode(CONSUMPTION, body["consumption"], "consumption mode"))
    if (kind === "ledger") ledgered.add(`${String(body["objectType"])}\u0000${String(body["property"])}`)
  }
  for (const { kind, payload } of all) {
    const body = record(payload)
    if (kind === "object") {
      const fieldMap: Record<string, FieldSchema> = {}
      for (const [name, property] of entries(body["properties"])) fieldMap[name] = fieldOf(record(property)["type"])
      for (const [name, link] of entries(body["links"])) fieldMap[name] = linkField(link)
      objects[text(body["name"], "an object name")] = { fields: fieldMap, markings: markingsOf(body["properties"]) }
    } else if (kind === "action") {
      const contract = record(body["contract"])
      const bindings = (Array.isArray(contract["bindings"]) ? contract["bindings"] : []).map(record)
      const ids = Object.fromEntries(bindings.map((binding) => [text(binding["name"], "a binding"), text(binding["objectType"], "a binding type")]))
      const input = fields(body["inputSchema"])
      const refusals = Object.fromEntries(strings(body["refusals"], "a refusal code").map((code) => [code, declared.get(code) ?? {}]))
      const consumed = bindings.filter((binding) => binding["mode"] === "consume").map((binding) => CONSUMPTION.indexOf(consumptions.get(String(binding["objectType"])) ?? "unrestricted"))
      const consumption = CONSUMPTION[Math.max(0, ...consumed)] ?? "unrestricted"
      const writes = Array.isArray(body["writes"]) ? body["writes"].map(record) : []
      const quantities = nonEmpty(body["transfers"]) || writes.some((write) => ledgered.has(`${String(write["objectType"])}\u0000${String(write["property"])}`))
      const requiredConfirmation = confirmationOf(consumption, body["uiEffects"], quantities || nonEmpty(body["commands"]))
      actions[text(contract["actionId"], "an action id")] = { ids, input, refusals, consumption, requiredConfirmation }
    } else if (kind === "view") {
      const select = Array.isArray(body["select"]) ? body["select"].map(record) : []
      views[text(body["viewId"], "a view id")] = {
        fields: Object.fromEntries(select.map((column) => [text(column["name"], "a view column"), fieldOf(column["ty"])])),
        defaultLimit: Number(body["defaultLimit"]),
        maxLimit: Number(body["maxLimit"]),
      }
    }
  }
  return { objects, actions, views }
}

const IDENT = /^[A-Za-z_$][\w$]*$/u
const key = (name: string): string => (IDENT.test(name) ? name : JSON.stringify(name))
const sorted = <V>(map: Readonly<Record<string, V>>): ReadonlyArray<[string, V]> =>
  Object.entries(map).sort(([lhs], [rhs]) => (lhs < rhs ? -1 : lhs > rhs ? 1 : 0))
const pascal = (name: string): string => name.replace(/(?:^|[_.])([a-z0-9])/giu, (_, ch: string) => ch.toUpperCase())
const camel = (name: string): string => {
  const out = pascal(name)
  return out.charAt(0).toLowerCase() + out.slice(1)
}
const localName = (qualified: string): string => qualified.slice(qualified.lastIndexOf(".") + 1)

/** The TypeScript type a decoded field has; records the brand types it needs in `uses`. */
function typeOf(field: FieldSchema, uses: Set<string>): string {
  switch (field.kind) {
    case "bool":
      return "boolean"
    case "int":
      return "number"
    case "decimal":
    case "quantity":
      uses.add("Decimal")
      return "Decimal"
    case "date":
      uses.add("CalendarDate")
      return "CalendarDate"
    case "currency":
    case "instant":
    case "duration":
    case "text":
      return "string"
    case "enum":
      return field.values.length === 0 ? "never" : [...field.values].sort().map((value) => JSON.stringify(value)).join(" | ")
    case "option":
      return `${typeOf(field.inner, uses)} | null`
    case "list":
      return `ReadonlyArray<${typeOf(field.elem, uses)}>`
    case "record":
      return `{ ${sorted(field.members).map(([name, member]) => `readonly ${key(name)}: ${typeOf(member, uses)}`).join("; ")} }`
    case "json-ext":
      return "unknown"
    case "link":
      uses.add("ObjectId")
      return `ObjectId<${JSON.stringify(field.target)}>`
    case "links":
      uses.add("ObjectId")
      return `ReadonlyArray<ObjectId<${JSON.stringify(field.target)}>>`
  }
}

const shape = (
  fields: Readonly<Record<string, FieldSchema>>,
  uses: Set<string>,
  indent: string,
  markings: Readonly<Record<string, ReadonlyArray<string>>> = {},
): string =>
  sorted(fields)
    .map(([name, field]) => {
      const marks = markings[name] ?? []
      if (marks.length === 0) return `${indent}readonly ${key(name)}: ${typeOf(field, uses)}`
      uses.add("Masked")
      const member = `${indent}readonly ${key(name)}: Masked<${typeOf(field, uses)}>`
      return `${indent}/** Marked ${marks.map((mark) => `\`${mark}\``).join(", ")}: masked unless the caller may reveal it. */\n${member}`
    })
    .join("\n")

const literal = (value: unknown): string => JSON.stringify(value)

function renderObject(type: string, object: ClientObject, uses: Set<string>): string {
  const name = pascal(localName(type))
  const marked = sorted(object.markings).filter(([, marks]) => marks.length > 0)
  const markings = marked.length === 0 ? "" : `, ${literal(Object.fromEntries(marked))}`
  return [
    `/** A decoded \`${type}\` row. */`,
    `export interface ${name}Row {`,
    shape(object.fields, uses, "  ", object.markings),
    "}",
    "",
    `/** \`${type}\`: its branded id codec and row decoder. */`,
    `export const ${name} = {`,
    `  id: objectIdOf(${literal(type)}),`,
    `  decoder: objectDecoder<${name}Row, ${literal(type)}>(${literal(type)}, ${literal(Object.fromEntries(sorted(object.fields)))}${markings}),`,
    "} as const",
  ].join("\n")
}

/** The union of every refusal `id` may raise, each with its typed payload. */
function renderRefusals(id: string, action: ClientAction, uses: Set<string>): string {
  const doc = `/** Every refusal \`${id}\` may raise, with its typed payload. */\nexport type ${pascal(localName(id))}Refusal =`
  const arms = sorted(action.refusals).map(([code, payload]) =>
    Object.keys(payload).length === 0
      ? `  | { readonly code: ${literal(code)} }`
      : `  | { readonly code: ${literal(code)}; readonly payload: ${typeOf({ kind: "record", members: payload }, uses)} }`,
  )
  return arms.length === 0 ? `${doc} never` : [doc, ...arms].join("\n")
}

function renderAction(id: string, action: ClientAction, uses: Set<string>): string {
  const name = pascal(localName(id))
  const ids = Object.fromEntries(Object.entries(action.ids).map(([binding, target]) => [binding, { kind: "link", target } as const]))
  return [
    `/** A \`${id}\` call: the id of every bound object and the checked input. */`,
    `export interface ${name}Call {`,
    "  readonly ids: {",
    shape(ids, uses, "    "),
    "  }",
    "  readonly input: {",
    shape(action.input, uses, "    "),
    "  }",
    "}",
    "",
    renderRefusals(id, action, uses),
    "",
    `/** The typed caller of \`${id}\`; \`${camel(localName(id))}.refused(refusal)\` narrows a refusal to \`${name}Refusal\`. */`,
    `export const ${camel(localName(id))} = actionCaller<${name}Call, unknown, ${literal(id)}, ${name}Refusal>(${literal(id)}, ${literal(action.ids)}, ${literal(action.input)}, ${literal(Object.fromEntries(sorted(action.refusals).map(([code, payload]) => [code, Object.fromEntries(sorted(payload))])))}, ${literal({ consumption: action.consumption, requiredConfirmation: action.requiredConfirmation })})`,
  ].join("\n")
}

/** One row type per view and the `view` object of every view's typed query. */
function renderViews(views: ReadonlyArray<[string, ClientView]>, uses: Set<string>): ReadonlyArray<string> {
  if (views.length === 0) return []
  const rows = views.map(([id, view]) => [`/** A row of view \`${id}\`. */`, `export interface ${pascal(localName(id))}ViewRow {`, shape(view.fields, uses, "  "), "}"].join("\n"))
  const queries = views.map(
    ([id, view]) =>
      `  ${camel(localName(id))}: viewQuery<${pascal(localName(id))}ViewRow, ${literal(id)}>(${literal(id)}, ${literal(Object.fromEntries(sorted(view.fields)))}, ${view.defaultLimit}, ${view.maxLimit}),`,
  )
  return [...rows, ["/** Every view's typed query: `view.<name>({ limit })`. */", "export const view = {", ...queries, "} as const"].join("\n")]
}

const reserved = new Set(
  `arguments await break case catch class const continue debugger default delete do else enum eval export extends false finally for function if
  implements import in instanceof interface let new null package private protected public return static super switch this throw true try typeof var
  void while with yield actionCaller objectDecoder objectIdOf viewQuery CalendarDate Decimal Masked ObjectId`.split(/\s+/),
)

/** `name` when it is dot-separated ASCII identifiers, so it can neither close a JSDoc comment nor form a malformed export. */
const checked = (name: string): string => Result.getOrThrowWith(Result.gen(function* () {
    if (!name.split(".").every((segment) => /^[a-z]\w*$/i.test(segment))) return yield* Result.fail(new ValidationError(`client schema: ${JSON.stringify(name)} is not a dotted ASCII identifier`))
    return name
  }), error => error)

/** Refuses an export that is declared twice or takes a reserved or imported name. */
function checkExports(schema: ClientSchema): void {
  return Result.getOrThrowWith(Result.gen(function* () {
    const exports = new Set<string>()
    const names = [
      ...sorted(schema.objects).flatMap(([type]) => [`${pascal(localName(checked(type)))}Row`, pascal(localName(type))]),
      ...sorted(schema.actions).flatMap(([id]) => [`${pascal(localName(checked(id)))}Call`, `${pascal(localName(id))}Refusal`, camel(localName(id))]),
      ...sorted(schema.views ?? {}).flatMap(([id]) => [`${pascal(localName(checked(id)))}ViewRow`, `view.${camel(localName(id))}`]),
      ...(Object.keys(schema.views ?? {}).length > 0 ? ["view"] : []),
    ]
    for (const object of Object.values(schema.objects)) for (const marks of Object.values(object.markings)) marks.forEach(checked)
    for (const action of Object.values(schema.actions)) Object.keys(action.refusals).forEach(checked)
    for (const name of names) {
      if (reserved.has(name)) return yield* Result.fail(new ValidationError(`client schema: export ${JSON.stringify(name)} is a reserved name`))
      if (exports.has(name)) return yield* Result.fail(new ValidationError(`client schema: export ${JSON.stringify(name)} is declared twice`))
      exports.add(name)
    }
  }), error => error)
}

/** The signed `generated/norn.ts` source of `schema`; `from` names the authoring module. */
export function renderClient(schema: ClientSchema, from: string): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (/[\n\r\u2028\u2029]/.test(from)) return yield* Result.fail(new ValidationError("client schema: the module name holds a line terminator"))
    checkExports(schema)
    const uses = new Set<string>()
    const sections = [
      ...sorted(schema.objects).map(([type, object]) => renderObject(type, object, uses)),
      ...sorted(schema.actions).map(([id, action]) => renderAction(id, action, uses)),
      ...renderViews(sorted(schema.views ?? {}), uses),
    ]
    const brands = [...uses].sort().map((name) => `type ${name}`)
    const values = [
      Object.keys(schema.actions).length > 0 ? "actionCaller" : "",
      ...(Object.keys(schema.objects).length > 0 ? ["objectDecoder", "objectIdOf"] : []),
      Object.keys(schema.views ?? {}).length > 0 ? "viewQuery" : "",
    ].filter((name) => name !== "")
    const imports = [...values, ...brands]
    const body =
      imports.length === 0 ? "export {}\n" : [`import { ${imports.join(", ")} } from "@norn/authoring/client"`, "", sections.join("\n\n"), ""].join("\n")
    const digest = createHash("sha256").update(body).digest("hex")
    return `// @generated by norn-ts codegen v2 from ${from}; regenerate, do not edit. sha256:${digest}\n${body}`
  }), error => error)
}

/** Reads a compiled module, or a checked-in client schema, into a normalized client schema. */
export function readClientSchema(json: unknown): ClientSchema {
  const value = record(json)
  if (Array.isArray(value["definitions"])) return clientSchemaFromOutput(value)
  return {
    objects: Object.fromEntries(
      entries(value["objects"]).map(([type, object]) => [
        type,
        {
          fields: fields(record(object)["fields"]),
          markings: Object.fromEntries(entries(record(object)["markings"]).map(([name, marks]) => [name, strings(marks, "a marking")])),
        },
      ]),
    ),
    actions: Object.fromEntries(
      entries(value["actions"]).map(([id, action]) => [
        id,
        {
          ids: Object.fromEntries(entries(record(action)["ids"]).map(([name, type]) => [name, text(type, "a binding type")])),
          input: fields(record(action)["input"]),
          refusals: Object.fromEntries(entries(record(action)["refusals"]).map(([code, payload]) => [code, fields(payload)])),
          consumption: mode(CONSUMPTION, record(action)["consumption"], "consumption mode"),
          requiredConfirmation: mode(CONFIRMATION, record(action)["requiredConfirmation"], "required confirmation"),
        },
      ]),
    ),
    views: Object.fromEntries(
      entries(value["views"]).map(([id, view]) => [
        id,
        { fields: fields(record(view)["fields"]), defaultLimit: Number(record(view)["defaultLimit"]), maxLimit: Number(record(view)["maxLimit"]) },
      ]),
    ),
  }
}

if (import.meta.main) {
  const [input, output] = currentProcess().argv.slice(2)
  if (input === undefined || output === undefined) {
    currentProcess().stderr.write("usage: bun src/codegen/v2.ts <compiled-output-or-client-schema.json> <generated/norn.ts>\n")
    exit(2)
  }
  const json: unknown = JSON.parse(readFileSync(input, "utf8"))
  const module = record(json)["module"]
  writeFileSync(output, renderClient(readClientSchema(json), typeof module === "string" ? module : basename(input)))
}
