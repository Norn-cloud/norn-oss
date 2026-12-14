import { Data, Result } from "effect"
export class CodegenError extends Data.TaggedError("CodegenError")<{ message: string }> {
  constructor(readonly at: string, message: string) {
    super({ message: `${at}: ${message}` })
    this.name = "CodegenError"
  }
}

type Node = { readonly [key: string]: unknown }
const record = (value: unknown): value is Node => typeof value === "object" && value !== null && !Array.isArray(value)
const compare = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0)
const key = (name: string): string => JSON.stringify(name)

/** The TypeScript type of one machine value type (`WidgetValueType`), as the page's engine yields it. */
const VALUE_TYPES: ReadonlyMap<string, string> = new Map([
  ["text", "string"],
  ["integer", "number"],
  // The engine's JSON value; an exact decimal reads as a JS number here, as the page's fields do.
  ["number", "number"],
  ["boolean", "boolean"],
  ["date", "string"],
  ["timestamp", "string"],
  ["duration", "string"],
  ["json", "NornJson"],
])

const TIERS: ReadonlyMap<string, string> = new Map([
  ["opaque_island", "presentational"],
  ["contract_checked", "stateful"],
])

function members(fields: unknown, at: string): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (fields === undefined) return "Readonly<Record<string, never>>"
    if (!Array.isArray(fields)) return yield* Result.fail(new CodegenError(at, "members are not a list"))
    if (fields.length === 0) return "Readonly<Record<string, never>>"
    const lines = (fields as unknown[]).map((field) => Result.getOrThrowWith(Result.gen(function* () {
        if (!record(field) || typeof field.fieldId !== "string" || typeof field.type !== "string") return yield* Result.fail(new CodegenError(at, "a member has no fieldId or type"))
        const type = VALUE_TYPES.get(field.type)
        if (type === undefined) return yield* Result.fail(new CodegenError(`${at}/${field.fieldId}`, `value type \`${field.type}\` is outside the closed set`))
        return { id: field.fieldId, text: `readonly ${key(field.fieldId)}: ${field.required === true ? type : `${type} | null`}` }
      }), error => error)).sort((a, b) => compare(a.id, b.id))
    return `{ ${lines.map((line) => line.text).join("; ")} }`
  }), error => error)
}

/** The islands one widget's contract declares, as a `WidgetIslands` member; null when it declares none. */
function widgetIslands(artifact: Node): { readonly id: string; readonly text: string } | null {
  return Result.getOrThrowWith(Result.gen(function* () {
    const at = String(artifact.artifactId)
    const payload = artifact.payload
    const ux = record(payload) ? payload.ux : undefined
    const catalog = record(ux) ? ux.catalog : undefined
    if (catalog === undefined) return null
    if (!Array.isArray(catalog)) return yield* Result.fail(new CodegenError(at, "the widget's catalog is not a list"))
    const entries = (catalog as unknown[]).flatMap((entry) => Result.getOrThrowWith(Result.gen(function* () {
        if (!record(entry) || typeof entry.entryId !== "string" || typeof entry.trust !== "string") return yield* Result.fail(new CodegenError(at, "a catalog entry has no entryId or trust"))
        const tier = TIERS.get(entry.trust)
        if (tier === undefined) return []
        const where = `${at}#/ux/catalog/${entry.entryId}`
        const events = entry.events === undefined ? [] : entry.events
        if (!Array.isArray(events)) return yield* Result.fail(new CodegenError(where, "events are not a list"))
        const eventLines = (events as unknown[]).map((event) => Result.getOrThrowWith(Result.gen(function* () {
            if (!record(event) || typeof event.eventId !== "string") return yield* Result.fail(new CodegenError(where, "an event has no eventId"))
            return { id: event.eventId, text: `readonly ${key(event.eventId)}: ${members(event.payload, `${where}/${event.eventId}`)}` }
          }), error => error)).sort((a, b) => compare(a.id, b.id))
        const eventsType = eventLines.length === 0 ? "Readonly<Record<string, never>>" : `{ ${eventLines.map((line) => line.text).join("; ")} }`
        return [{ id: entry.entryId, text: `    readonly ${key(entry.entryId)}: { readonly tier: "${tier}"; readonly props: ${members(entry.props, `${where}/props`)}; readonly events: ${eventsType} }` }]
      }), error => error)).sort((a, b) => compare(a.id, b.id))
    if (entries.length === 0) return null
    return { id: at, text: `  readonly ${key(at)}: {\n${entries.map((entry) => entry.text).join("\n")}\n  }` }
  }), error => error)
}

/** Collect every widget artifact declaring catalog islands and its generated `.d.ts` lines in one pass. */
export function collectIslands(set: readonly unknown[]): { readonly artifacts: readonly Node[]; readonly lines: readonly string[] } {
  const artifacts: Node[] = []
  const rendered: Array<{ readonly id: string; readonly text: string }> = []
  for (const value of set) {
    if (!record(value) || value.kind !== "widget") continue
    const islands = widgetIslands(value)
    if (islands === null) continue
    artifacts.push(value)
    rendered.push(islands)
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
      "/**",
      " * The islands a renderer must be given to draw widget `W` (`@norn/react`'s `NornAppRenderer` `islands`):",
      " * every entry, none extra, each typed by its entry. A presentational island takes `{ props, emit }`; a",
      " * stateful one also `states`, the page's server states as `States` (`@norn/react`'s `IslandStates`).",
      " */",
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
