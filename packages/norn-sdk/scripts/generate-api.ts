import { Data, Effect, Schema } from "effect"
import { readFileSync, writeFileSync } from "node:fs"

type Node = { readonly [key: string]: unknown }
type Shape = { readonly properties: ReadonlyMap<string, unknown>; readonly required: ReadonlySet<string>; readonly rest: unknown }
type Alternative = Shape | "null"

class Unsupported extends Data.TaggedError("Unsupported")<{ readonly problems: readonly string[] }> {}
class Usage extends Data.TaggedError("Usage")<{ readonly message: string }> {}

const METHODS = ["get", "put", "post", "delete", "options", "head", "patch", "trace"] as const
const PARAMETERS = ["query", "header", "path", "cookie"] as const
const SCHEMA_KEYS = new Set([
  "$ref", "type", "description", "title", "properties", "required", "additionalProperties", "propertyNames", "items",
  "enum", "oneOf", "anyOf", "allOf", "format", "minimum", "maximum", "pattern", "minLength", "maxLength", "default",
  "deprecated", "x-enumDescriptions",
])
const NULL = "Schema.Null"
const PREFIX = "#/components/schemas/"

const isNode = (value: unknown): value is Node => typeof value === "object" && value !== null && !Array.isArray(value)
const nodes = (value: unknown): readonly unknown[] => Array.isArray(value) ? value : []
const strings = (value: unknown): readonly string[] => nodes(value).filter((item): item is string => typeof item === "string")
const literal = (value: unknown) => JSON.stringify(value)
const key = (name: string) => /^[A-Za-z_$][\w$]*$/.test(name) ? name : literal(name)
const status = (code: string) => /^\d+$/.test(code) ? code : literal(code)
const local = (name: string) => `$${name}`

class Generator {
  readonly problems: string[] = []
  readonly inline: string[] = []
  usesDefault = false
  usesPattern = false

  readonly components: ReadonlyMap<string, unknown>

  constructor(components: ReadonlyMap<string, unknown>) {
    this.components = components
  }

  problem(at: string, reason: string): string {
    this.problems.push(`${at}: ${reason}`)
    return "Schema.Never"
  }

  reference(node: Node, at: string): string | undefined {
    const ref = node["$ref"]
    if (typeof ref !== "string") return undefined
    const name = ref.startsWith(PREFIX) ? ref.slice(PREFIX.length) : ref
    return this.components.has(name) ? local(name) : this.problem(at, `unresolved reference ${ref}`)
  }

  union(members: readonly string[]): string {
    const unique = [...new Set(members)]
    const values = unique.filter((member) => member !== NULL)
    if (unique.length === 1) return unique[0] ?? "Schema.Never"
    if (unique.length === 2 && values.length === 1) return `Schema.NullOr(${values[0] ?? "Schema.Never"})`
    return `Schema.Union([${unique.join(", ")}])`
  }

  schema(value: unknown, at: string): string {
    if (!isNode(value)) return this.problem(at, "a schema is not an object")
    for (const name of Object.keys(value)) if (!SCHEMA_KEYS.has(name)) this.problem(at, `keyword ${name} is not supported`)
    const ref = this.reference(value, at)
    if (ref !== undefined) return ref
    const composed = ["allOf", "oneOf", "anyOf"].filter((name) => name in value)
    if (composed.length > 1 || (composed.length === 1 && ("type" in value || "properties" in value))) {
      return this.problem(at, "a composition mixes keywords")
    }
    if ("allOf" in value) {
      return this.union(this.alternatives(value, at).map((item) => item === "null" ? NULL : this.object(item, at)))
    }
    for (const name of ["oneOf", "anyOf"]) {
      if (name in value) return this.union(nodes(value[name]).map((member, index) => this.schema(member, `${at}/${name}/${index}`)))
    }
    const types = typeof value["type"] === "string" ? [value["type"]] : strings(value["type"])
    if ("enum" in value) {
      const values = nodes(value["enum"])
      const members = [`Schema.Literals([${values.map(literal).join(", ")}])`]
      if (types.includes("null") && !values.includes(null)) members.push(NULL)
      return this.union(members)
    }
    if (types.length === 0) return "Schema.Unknown"
    return this.union(types.map((type) => this.typed(type, value, at)))
  }

  checks(base: string, value: Node, at: string): string {
    const checks: string[] = []
    if (typeof value["minimum"] === "number") checks.push(`Schema.isGreaterThanOrEqualTo(${value["minimum"]})`)
    if (typeof value["maximum"] === "number") checks.push(`Schema.isLessThanOrEqualTo(${value["maximum"]})`)
    if (typeof value["minLength"] === "number") checks.push(`Schema.isMinLength(${value["minLength"]})`)
    if (typeof value["maxLength"] === "number") checks.push(`Schema.isMaxLength(${value["maxLength"]})`)
    if (typeof value["pattern"] === "string") {
      this.usesPattern = true
      checks.push(`pattern(${literal(value["pattern"])})`)
    }
    if (checks.length > 0 && !["Schema.String", "Schema.Int", "Schema.Finite"].includes(base)) this.problem(at, "checks on a non-scalar")
    return checks.length === 0 ? base : `${base}.check(${checks.join(", ")})`
  }

  typed(type: string, value: Node, at: string): string {
    switch (type) {
      case "string": return this.checks("Schema.String", value, at)
      case "integer": return this.checks("Schema.Int", value, at)
      case "number": return this.checks("Schema.Finite", value, at)
      case "boolean": return "Schema.Boolean"
      case "null": return NULL
      case "array": return `Schema.mutable(Schema.Array(${"items" in value ? this.schema(value["items"], `${at}/items`) : "Schema.Unknown"}))`
      case "object": return this.object(this.shape(value, at), at)
      default: return this.problem(at, `type ${type} is not supported`)
    }
  }

  shape(value: Node, at: string): Shape {
    const names = value["propertyNames"]
    if (names !== undefined && !(isNode(names) && Object.keys(names).length === 1 && names["type"] === "string")) {
      this.problem(at, "propertyNames other than strings")
    }
    const properties = isNode(value["properties"]) ? new Map(Object.entries(value["properties"])) : new Map<string, unknown>()
    const rest = value["additionalProperties"]
    return { properties, required: new Set(strings(value["required"])), rest: rest === false ? undefined : rest }
  }

  object(shape: Shape, at: string): string {
    const rest = shape.rest === undefined ? undefined : shape.rest === true ? "Schema.Unknown" : this.schema(shape.rest, `${at}/additionalProperties`)
    if (shape.properties.size === 0) return `Schema.Record(Schema.String, ${rest ?? "Schema.Never"})`
    if (rest !== undefined) return this.problem(at, "properties with additionalProperties")
    const fields = [...shape.properties].map(([name, property]) =>
      `${key(name)}: ${this.field(property, shape.required.has(name), `${at}/properties/${name}`)}`)
    return `Schema.Struct({ ${fields.join(", ")} })`
  }

  field(property: unknown, required: boolean, at: string): string {
    const schema = this.schema(property, at)
    if (required) return schema
    if (isNode(property) && "default" in property) {
      this.usesDefault = true
      return `${schema}.pipe(Schema.withDecodingDefaultKey(Effect.succeed(${literal(property["default"])} as const)))`
    }
    return `Schema.optionalKey(${schema})`
  }

  alternatives(value: unknown, at: string): readonly Alternative[] {
    if (!isNode(value)) {
      this.problem(at, "a schema is not an object")
      return []
    }
    const ref = value["$ref"]
    if (typeof ref === "string") return this.alternatives(this.components.get(ref.slice(PREFIX.length)), ref)
    if ("allOf" in value) {
      return nodes(value["allOf"]).reduce<readonly Alternative[]>(
        (product, member, index) => product.flatMap((left) =>
          this.alternatives(member, `${at}/allOf/${index}`).flatMap((right) => {
            if (left === "null" || right === "null") return []
            return [this.merge(left, right, at)]
          })),
        [{ properties: new Map(), required: new Set(), rest: undefined }],
      )
    }
    for (const name of ["oneOf", "anyOf"]) {
      if (name in value) return nodes(value[name]).flatMap((member, index) => this.alternatives(member, `${at}/${name}/${index}`))
    }
    const types = typeof value["type"] === "string" ? [value["type"]] : strings(value["type"])
    return types.flatMap((type): readonly Alternative[] => {
      if (type === "null") return ["null"]
      if (type === "object") return [this.shape(value, at)]
      this.problem(at, `allOf over ${type}`)
      return []
    })
  }

  merge(left: Shape, right: Shape, at: string): Shape {
    if (left.rest !== undefined || right.rest !== undefined) this.problem(at, "allOf over additionalProperties")
    const properties = new Map(left.properties)
    for (const [name, property] of right.properties) {
      if (properties.has(name) && literal(properties.get(name)) !== literal(property)) this.problem(at, `allOf redefines ${name}`)
      properties.set(name, property)
    }
    return { properties, required: new Set([...left.required, ...right.required]), rest: undefined }
  }

  named(name: string, value: unknown, at: string): string {
    if (isNode(value)) {
      const ref = this.reference(value, at)
      if (ref !== undefined) return `typeof ${ref}.Type`
    }
    this.inline.push(`const ${name} = ${this.schema(value, at)}`)
    return `typeof ${name}.Type`
  }

  operation(id: string, operation: Node, at: string): string {
    const lines = [`  ${key(id)}: {`, "    parameters: {"]
    const parameters = nodes(operation["parameters"]).filter(isNode)
    for (const location of PARAMETERS) {
      const group = parameters.filter((parameter) => parameter["in"] === location)
      if (group.length === 0) {
        lines.push(`      ${location}?: never`)
        continue
      }
      const object = {
        type: "object",
        properties: Object.fromEntries(group.map((parameter) => [String(parameter["name"]), parameter["schema"]])),
        required: group.filter((parameter) => parameter["required"] === true).map((parameter) => String(parameter["name"])),
      }
      const optional = object.required.length === 0 ? "?" : ""
      lines.push(`      ${location}${optional}: ${this.named(local(`${id}$${location}`), object, `${at}/parameters/${location}`)}`)
    }
    lines.push("    }")
    const body = operation["requestBody"]
    if (isNode(body)) {
      const optional = body["required"] === true ? "" : "?"
      lines.push(`    requestBody${optional}: { content: { ${this.content(id, "body", body["content"], `${at}/requestBody`)} } }`)
    } else {
      lines.push("    requestBody?: never")
    }
    lines.push("    responses: {")
    const responses = isNode(operation["responses"]) ? Object.entries(operation["responses"]) : []
    for (const [code, response] of responses) {
      const content = isNode(response) ? response["content"] : undefined
      const rendered = isNode(content) ? `content: { ${this.content(id, code, content, `${at}/responses/${code}`)} }` : "content?: never"
      lines.push(`      ${status(code)}: { headers: { [name: string]: unknown }; ${rendered} }`)
    }
    lines.push("    }", "  }")
    return lines.join("\n")
  }

  content(id: string, part: string, content: unknown, at: string): string {
    const entries = isNode(content) ? Object.entries(content) : []
    return entries.map(([type, media], index) =>
      `${literal(type)}: ${this.named(local(`${id}$${part}$${index}`), isNode(media) && "schema" in media ? media["schema"] : {}, `${at}/${type}`)}`).join("; ")
  }
}

const order = (components: ReadonlyMap<string, unknown>): readonly string[] => {
  const done = new Set<string>()
  const sorted: string[] = []
  const visit = (name: string, trail: ReadonlySet<string>) => {
    if (done.has(name) || trail.has(name)) return
    const refs = new Set<string>()
    const collect = (value: unknown) => {
      if (Array.isArray(value)) value.forEach(collect)
      else if (isNode(value)) {
        const ref = value["$ref"]
        if (typeof ref === "string" && ref.startsWith(PREFIX)) refs.add(ref.slice(PREFIX.length))
        Object.values(value).forEach(collect)
      }
    }
    collect(components.get(name))
    for (const ref of refs) visit(ref, new Set([...trail, name]))
    done.add(name)
    sorted.push(name)
  }
  for (const name of components.keys()) visit(name, new Set())
  return sorted
}

export const generate = (spec: unknown) => Effect.gen(function* () {
  const document = isNode(spec) ? spec : {}
  const schemas = isNode(document["components"]) && isNode(document["components"]["schemas"]) ? document["components"]["schemas"] : {}
  const components = new Map(Object.entries(schemas))
  const generator = new Generator(components)
  const declarations = order(components).map((name) => `const ${local(name)} = ${generator.schema(components.get(name), `${PREFIX}${name}`)}`)
  const paths: string[] = []
  const operations: string[] = []
  for (const [route, item] of Object.entries(isNode(document["paths"]) ? document["paths"] : {})) {
    const entry = isNode(item) ? item : {}
    const lines = [`  ${literal(route)}: {`, `    parameters: { ${PARAMETERS.map((location) => `${location}?: never`).join("; ")} }`]
    for (const method of METHODS) {
      const operation = entry[method]
      if (!isNode(operation)) {
        lines.push(`    ${method}?: never`)
        continue
      }
      const id = operation["operationId"]
      if (typeof id !== "string") {
        generator.problem(`${route}/${method}`, "operationId is missing")
        continue
      }
      lines.push(`    ${method}: operations[${literal(id)}]`)
      operations.push(generator.operation(id, operation, `${route}/${method}`))
    }
    lines.push("  }")
    paths.push(lines.join("\n"))
  }
  if (generator.problems.length > 0) return yield* new Unsupported({ problems: generator.problems })
  const imports = generator.usesDefault ? "Effect, Schema" : "Schema"
  return [
    `import { ${imports} } from "effect"`,
    "",
    ...(generator.usesPattern ? ["const pattern = (source: string) => Schema.isPattern(new RegExp(source))", ""] : []),
    ...declarations,
    ...generator.inline,
    "",
    `export const schemas = {\n${[...components.keys()].map((name) => `  ${key(name)}: ${local(name)},`).join("\n")}\n}`,
    "",
    `export interface paths {\n${paths.join("\n")}\n}`,
    "export type webhooks = Record<string, never>",
    "export interface components {",
    `  schemas: {\n${[...components.keys()].map((name) => `    ${key(name)}: typeof ${local(name)}.Type`).join("\n")}\n  }`,
    "  responses: never",
    "  parameters: never",
    "  requestBodies: never",
    "  headers: never",
    "  pathItems: never",
    "}",
    "export type $defs = Record<string, never>",
    `export interface operations {\n${operations.join("\n")}\n}`,
    "",
  ].join("\n")
})

const main = Effect.gen(function* () {
  const [input, output] = Bun.argv.slice(2)
  if (input === undefined || output === undefined) return yield* new Usage({ message: "usage: generate-api.ts <openapi.json> <out.ts>" })
  const text = yield* Effect.try(() => readFileSync(input, "utf8"))
  const spec = yield* Schema.decodeUnknownEffect(Schema.fromJsonString(Schema.Unknown))(text)
  const source = yield* generate(spec)
  yield* Effect.try(() => writeFileSync(output, source))
})

if (import.meta.main) await Effect.runPromise(main)
