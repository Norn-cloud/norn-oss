export type ImpactFields = Readonly<Record<string, string | boolean | number>>

/** Required fields: `destination`, `fields`. */
export interface ImpactProjection {
  readonly destination: string
  readonly fields: ReadonlyArray<{ readonly field: string; readonly property: string }>
}

export type ImpactObservation = {
  readonly key: string
  readonly action: string
  readonly inputVersion: string
} & (
  | { readonly outcome: "allowed" | "unchanged"; readonly values: ImpactFields }
  | { readonly outcome: "refused" | "conflict"; readonly reason: string }
)

/** Required fields: `observations`. Optional fields: `projection`. */
export interface ImpactRun {
  readonly observations: ReadonlyArray<ImpactObservation>
  readonly projection?: ImpactProjection
}

export type ImpactInput =
  | { readonly origin: "unavailable" }
  | {
      readonly origin: "declared" | "authenticated"
      readonly version: string
      readonly current: ImpactRun
      readonly candidate: ImpactRun
      readonly totals: ReadonlyArray<string>
    }

/** Required fields: `destination`, `updateMask`, `patch`. */
export interface ImpactPatch {
  readonly destination: string
  readonly updateMask: ReadonlyArray<string>
  readonly patch: ImpactFields
}

/** Required fields: `key`, `change`, `fields`. Optional fields: `current`, `candidate`, `proposed`. */
export interface ImpactRow {
  readonly key: string
  readonly change: "added" | "updated" | "removed" | "conflict" | "unchanged"
  readonly current?: ImpactObservation
  readonly candidate?: ImpactObservation
  readonly fields: ReadonlyArray<string>
  readonly proposed?: ImpactPatch
}

/** Required fields: `field`, `current`, `candidate`, `difference`. */
export interface ImpactTotal {
  readonly field: string
  readonly current: string
  readonly candidate: string
  readonly difference: string
}

export type ImpactEvidence =
  | { readonly coverage: "unavailable" }
  | {
      readonly coverage: "complete" | "partial"
      readonly origin: "declared" | "authenticated"
      readonly version: string
      readonly rows: ReadonlyArray<ImpactRow>
      readonly totals: ReadonlyArray<ImpactTotal>
    }

const name = (value: string) => /^[A-Za-z]\w{0,63}$/u.test(value) && value !== "prototype" && !Object.hasOwn(Object.prototype, value)

export function validImpactProjection(projection: ImpactProjection): boolean {
  const { destination, fields } = projection
  return destination.length <= 160 && /^[A-Za-z][\w-]*(?:\/[\w-]+)*$/u.test(destination) &&
    fields.length > 0 && fields.length <= 64 && fields.every(({ property, field }) => name(property) && name(field)) &&
    new Set(fields.map(({ property }) => property)).size === fields.length
}

function index(run: ImpactRun) {
  if (run.projection && !validImpactProjection(run.projection)) return undefined
  const byKey = new Map<string, ImpactObservation>()
  const order = (item: ImpactObservation) => JSON.stringify([item.inputVersion, item.action])
  for (const item of run.observations) {
    if (!item.inputVersion || !item.key || !item.action) return undefined
    if (item.outcome === "allowed" || item.outcome === "unchanged") {
      if (!item.values || Array.isArray(item.values) || typeof item.values !== "object" ||
        Object.entries(item.values).some(([field, value]) => !name(field) ||
          !(typeof value === "boolean" || typeof value === "string" || Number.isSafeInteger(value)))) return undefined
      if (run.projection && !project(run.projection, item)) return undefined
    } else if ((item.outcome !== "refused" && item.outcome !== "conflict") || !item.reason || "values" in item) return undefined
    const previous = byKey.get(item.key)
    if (!previous) byKey.set(item.key, item)
    else {
      const first = order(previous) < order(item) ? previous : item
      byKey.set(item.key, { key: item.key, inputVersion: first.inputVersion, action: first.action,
        outcome: "conflict", reason: "duplicate_key" })
    }
  }
  return byKey
}

const values = (row: ImpactObservation | undefined) => row && "values" in row ? row.values : undefined

function difference(current?: ImpactFields, candidate?: ImpactFields) {
  const fields = new Set([...Object.keys(current ?? {}), ...Object.keys(candidate ?? {})])
  return [...fields].sort().filter(field => current?.[field] !== candidate?.[field])
}

function project(binding: ImpactProjection | undefined, row: ImpactObservation | undefined) {
  const input = values(row)
  if (!binding || !row || !input) return undefined
  const fields: [string, string | number | boolean][] = []
  for (const { field, property } of binding.fields) {
    const value = input[field]
    if (value === undefined || !Object.hasOwn(input, field)) return undefined
    fields.push([property, value])
  }
  return Object.fromEntries(fields)
}

function proposedPatch(current: ImpactRun, candidate: ImpactRun, from?: ImpactObservation, to?: ImpactObservation) {
  const next = candidate.projection
  if (!next || to?.outcome !== "allowed") return undefined
  const before = current.projection?.destination === next.destination ? project(current.projection, from) : undefined
  const after = project(next, to)
  if (!after || !/^[\w-]+$/u.test(to.key)) return null
  const updateMask = Object.keys(after).sort().filter(property => before?.[property] !== after[property])
  if (!updateMask.length) return undefined
  return {
    destination: next.destination + "/" + to.key,
    updateMask,
    patch: Object.fromEntries(updateMask.map(property => [property, after[property]!])),
  }
}

function sum(rows: ReadonlyArray<ImpactRow>, side: "current" | "candidate", field: string) {
  let total = 0n
  for (const row of rows) {
    if (row.change === "conflict") continue
    const record = values(row[side])
    if (!record) continue
    if (field === "") total++
    else {
      const value = record[field]
      if (typeof value !== "number" || !Number.isSafeInteger(value)) return undefined
      total += BigInt(value)
    }
  }
  return total
}

export function compareImpact(input: ImpactInput): ImpactEvidence {
  const unavailable = { coverage: "unavailable" } as const
  if ((input.origin !== "declared" && input.origin !== "authenticated") || !input.version ||
    input.totals.some(field => !name(field))) return unavailable
  const before = index(input.current), after = index(input.candidate)
  if (!before || !after) return unavailable
  const rows: ImpactRow[] = []
  let partial = false
  for (const key of [...new Set([...before.keys(), ...after.keys()])].sort()) {
    const current = before.get(key), candidate = after.get(key)
    const pair = { key, ...(current && { current }), ...(candidate && { candidate }) }
    if (current?.outcome === "conflict" || candidate?.outcome === "conflict") {
      partial = true
      rows.push({ ...pair, change: "conflict", fields: [] })
      continue
    }
    const original = values(current), changed = values(candidate)
    const fields = difference(original, changed)
    const proposed = proposedPatch(input.current, input.candidate, current, candidate)
    if (proposed === null) return unavailable
    const change = original && !changed ? "removed" : !original && changed ? "added" : fields.length ? "updated" : "unchanged"
    rows.push({ ...pair, change, fields, ...(proposed && { proposed }) })
  }
  const totals: ImpactTotal[] = []
  for (const field of [...new Set(["", ...input.totals])].sort()) {
    const current = sum(rows, "current", field), candidate = sum(rows, "candidate", field)
    if (current === undefined || candidate === undefined) {
      partial = true
      continue
    }
    totals.push({ field, current: String(current), candidate: String(candidate), difference: String(candidate - current) })
  }
  return { coverage: partial ? "partial" : "complete", origin: input.origin, version: input.version, rows, totals }
}

/** Required fields: `role`, `capability`. */
export interface ImpactCapability {
  readonly role: string
  readonly capability: string
}

export function compareCapabilities(current: ReadonlyArray<ImpactCapability>, candidate: ReadonlyArray<ImpactCapability>) {
  const indexByRole = (items: ReadonlyArray<ImpactCapability>) =>
    new Map(items.map(item => [JSON.stringify([item.role, item.capability]), item]))
  const before = indexByRole(current), after = indexByRole(candidate)
  return [...new Set([...before.keys(), ...after.keys()])].sort().flatMap(key => {
    const gain = after.get(key), loss = before.get(key)
    if (gain && loss) return []
    return [{ ...(gain ?? loss!), change: gain ? "gained" as const : "lost" as const }]
  })
}
