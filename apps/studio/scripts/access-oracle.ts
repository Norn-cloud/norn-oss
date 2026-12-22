type Row = Record<string, unknown>
type Test = { field: string; op: string; value: string; principal: boolean }
type Rule = { policy: string; roles: string[]; actions: string[]; resource: string; markings: string[]; tests: Test[]; opaque: boolean }
export type OracleAction = { id: string; namespace: string; policy: string; bindings: { name: string; mode: string; object: string }[]
  makers: { binding: string; field: string; object: string }[]; writes: { object: string; field: string }[]; schema: Record<string, { kind: string; lo?: unknown; values?: string[]; scale?: number }> }
export type OracleType = { id: string; namespace: string; markings: string[]; fields: { id: string; markings: string[] }[] }
export type Shown = "granted" | "constrained" | "none"

const dict = (value: unknown): value is Row => typeof value === "object" && value !== null && !Array.isArray(value)
const rows = (value: unknown) => Array.isArray(value) ? value.filter(dict) : []
const strings = (value: unknown) => Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : []
const namespaceOf = (id: string) => id.slice(0, Math.max(0, id.lastIndexOf(".")))
const held = (entry: Row, key: string) => dict(entry[key]) ? strings((entry[key] as Row).anyOf) : undefined

export function accessOracle(artifacts: readonly unknown[]) {
  const actions = new Map<string, OracleAction>(), types = new Map<string, OracleType>(), rules: Rule[] = []
  for (const artifact of rows(artifacts)) {
    const payload = dict(artifact.payload) ? artifact.payload : {}
    const extension = Object.entries(dict(payload.extensions) ? payload.extensions : {}).find(([key]) => key.startsWith("norn.v2"))?.[1]
    const v2 = dict(extension) ? extension : {}
    if (artifact.kind === "action") {
      const action = dict(v2.action) ? v2.action : {}, id = String(payload.actionId)
      actions.set(id, { id, namespace: namespaceOf(id), policy: String(dict(payload.access) ? payload.access.artifactId : ""),
        bindings: rows(dict(action.contract) ? action.contract.bindings : []).map(item => ({ name: String(item.name), mode: String(item.mode), object: String(item.objectType) })),
        makers: rows(v2.makerChecker).map(item => ({ binding: String(item.binding), field: String(item.requesterField),
          object: String(rows(dict(action.contract) ? action.contract.bindings : []).find(bound => bound.name === item.binding)?.objectType) })),
        writes: rows(action.writes).map(item => ({ object: String(item.objectType), field: String(item.property) })),
        schema: (dict(action.inputSchema) ? action.inputSchema : {}) as OracleAction["schema"] })
    }
    if (artifact.kind === "entity" && dict(v2.object)) {
      const id = String(v2.object.name)
      types.set(id, { id, namespace: namespaceOf(id), markings: strings(v2.object.markings), fields: Object.entries(dict(v2.object.properties) ? v2.object.properties : {})
        .map(([name, field]) => ({ id: name, markings: dict(field) ? strings(field.markings) : [] })) })
    }
    if (artifact.kind === "policy") for (const rule of rows(payload.rules)) {
      const entries = rows(rule.allOf)
      const tests = entries.flatMap((entry): Test[] => {
        if (!dict(entry.resource)) return []
        const { name, op, value } = entry.resource
        return [{ field: String(name), op: String(op), value: String(dict(value) ? value.principalAttribute : value), principal: dict(value) }]
      })
      rules.push({ policy: String(artifact.artifactId), roles: entries.flatMap(entry => held(entry, "role") ?? []), actions: strings(rule.actions), resource: String(rule.resourceType),
        markings: entries.flatMap(entry => held(entry, "marking") ?? []), tests, opaque: entries.some(entry => !entry.role && !entry.marking && !entry.resource) })
    }
  }
  const mine = (roles: readonly string[], keep: (rule: Rule) => boolean) => rules.filter(rule => keep(rule) && rule.roles.some(role => roles.includes(role)))
  const running = (action: string, roles: readonly string[]) => mine(roles, rule => rule.actions.includes(action) && rule.policy === actions.get(action)?.policy)
  const reading = (type: string, roles: readonly string[]) => mine(roles, rule => rule.actions.includes("norn.read") && rule.resource === type)
  const clearing = (verb: string, marking: string, roles: readonly string[]) => mine(roles, rule => rule.actions.includes("norn." + verb) && rule.markings.includes(marking))
  const carried = (object: string, field: string) => [...types.get(object)?.markings ?? [], ...types.get(object)?.fields.find(item => item.id === field)?.markings ?? []]
  const compared = (action: string) => actions.get(action)!.makers.flatMap(({ object, field }) => carried(object, field))
  const open = (action: string) => compared(action).every(marking => actions.get(action)!.writes.every(write => carried(write.object, write.field).includes(marking)))
  const cleared = (action: string, roles: readonly string[]) => open(action) && compared(action).every(marking => clearing("reveal", marking, roles).length > 0)
  const passes = (rule: Rule, row: Row, caller: string) => !rule.opaque && rule.tests.every(test => {
    const actual = row[test.field], expected = test.principal ? test.value === "subject_id" ? caller : undefined : test.value
    if (actual === undefined || actual === null || expected === undefined) return false
    if (test.op !== "eq" && test.op !== "ne") throw Error("The oracle cannot decide " + test.op + ".")
    return (String(actual) === expected) === (test.op === "eq")
  })
  const primary = (action: string) => ["consume", "pin", "produce"].map(mode => actions.get(action)!.bindings.find(item => item.mode === mode)).find(Boolean)
  const shown = (found: Rule[], checked = false): Shown => !found.length ? "none" : !checked && found.some(rule => !rule.tests.length && !rule.opaque) ? "granted" : "constrained"
  return {
    actions, types, primary,
    personal: (action: string) => !!actions.get(action)!.makers.length || rules.some(rule => rule.policy === actions.get(action)!.policy && rule.actions.includes(action) && rule.tests.some(test => test.principal)),
    runs: (action: string, roles: readonly string[], bound: Record<string, Row>, caller: string) =>
      running(action, roles).some(rule => passes(rule, bound[primary(action)?.name ?? ""] ?? {}, caller)) && cleared(action, roles) &&
      actions.get(action)!.makers.every(({ binding, field }) => typeof bound[binding]?.[field] === "string" && bound[binding]![field] !== caller),
    reads: (type: string, roles: readonly string[], row: Row, caller: string) => reading(type, roles).some(rule => passes(rule, row, caller)),
    clears: (verb: "reveal" | "declassify", marking: string, roles: readonly string[]) => clearing(verb, marking, roles).length > 0,
    state: (column: string, roles: readonly string[]): Shown => {
      const [verb, target] = column.includes(":") ? column.split(":") as [string, string] : ["run", column]
      if (verb === "read") return shown(reading(target, roles))
      if (verb === "reveal" || verb === "declassify") return shown(clearing(verb, target, roles))
      return actions.has(target) && !open(target) ? "none" : shown(running(target, roles), !!actions.get(target)?.makers.length)
    },
  }
}
export type AccessOracle = ReturnType<typeof accessOracle>
