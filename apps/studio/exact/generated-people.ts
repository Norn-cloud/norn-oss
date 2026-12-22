const actorParam = "__norn_actor_id"
const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown) => typeof value === "string" ? value : ""
const list = (value: unknown) => (Array.isArray(value) ? value : []).filter(dict)

export type Slot = { kind: "actor" } | { kind: "input"; key: string } | { kind: "field"; key: string; binding: string; type: string; property: string } | null
export type Program = { result: number; ops: Map<number, Record<string, unknown>>; slot: (id: unknown) => Slot }

export function programOf(rule: unknown, types: ReadonlyMap<string, string>): Program | null {
  const program = dict(rule) && dict(rule.program) ? rule.program : undefined
  if (!program || !dict(program.body) || typeof program.body.result !== "number") return null
  const params = list(program.params).map(param => text(param.name))
  const ops = new Map<number, Record<string, unknown>>()
  const collect = (body: unknown) => {
    if (!dict(body)) return
    for (const step of list(body.lets)) {
      if (typeof step.id !== "number" || !dict(step.op)) continue
      ops.set(step.id, step.op)
      for (const nested of Object.values(step.op)) collect(nested)
    }
  }
  collect(program.body)
  return { result: program.body.result, ops, slot: id => {
    const op = typeof id === "number" ? ops.get(id) : undefined
    if (op?.kind === "param" && typeof op.param === "number") {
      const name = params[op.param] ?? ""
      return name === actorParam ? { kind: "actor" } : name ? { kind: "input", key: name } : null
    }
    if (op?.kind === "read" && dict(op.path)) {
      const type = types.get(text(op.path.alias))
      const binding = text(op.path.alias), property = text(op.path.property)
      if (Array.isArray(op.path.hops) && op.path.hops.length) return null
      return type && property ? { kind: "field", key: type + "." + property, binding, type, property } : null
    }
    return null
  } }
}

export function personEvidence(artifacts: readonly Record<string, unknown>[]) {
  const people = new Map<string, Set<string>>()
  const mark = (key: string, duties: Iterable<string> = []) => {
    const known = people.get(key)
    const next = known ?? new Set<string>()
    const size = next.size
    for (const duty of duties) next.add(duty)
    people.set(key, next)
    return !known || next.size !== size
  }
  const copies: [from: string, to: string][] = []
  for (const artifact of artifacts) {
    const payload = dict(artifact.payload) ? artifact.payload : {}
    if (artifact.kind === "policy") for (const rule of list(payload.rules)) for (const term of list(rule.allOf)) {
      const resource = dict(term.resource) ? term.resource : undefined
      if (!resource || !text(rule.resourceType) || !dict(resource.value) || resource.value.principalAttribute !== "subject_id") continue
      const actions = (Array.isArray(rule.actions) ? rule.actions : []).map(text).filter(id => id && !id.startsWith("norn."))
      mark("field:" + text(rule.resourceType) + "." + text(resource.name), resource.op === "eq" ? actions : [])
    }
    if (artifact.kind !== "action") continue
    const extensions = dict(payload.extensions) ? payload.extensions : {}
    const ext = extensions["norn.v2/1.0.0"]
    const action = dict(ext) && dict(ext.action) ? ext.action : undefined
    const contract = action && dict(action.contract) ? action.contract : undefined
    const id = text(contract?.actionId) || text(payload.actionId)
    if (!action || !contract || !id) continue
    const types = new Map(list(contract.bindings).map(binding => [text(binding.name), text(binding.objectType)]))
    const keyOf = (slot: Slot) => slot?.kind === "field" ? "field:" + slot.key : slot?.kind === "input" ? "input:" + id + "." + slot.key : ""
    for (const condition of list(action.preconditions)) {
      const program = programOf(condition.rule, types)
      if (!program) continue
      const required = new Set<number>()
      const reach = (step: unknown) => {
        const op = typeof step === "number" && !required.has(step) ? program.ops.get(step) : undefined
        if (!op) return
        required.add(step as number)
        if (op.kind === "bin" && op.fun === "or") { reach(op.lhs); reach(op.rhs) }
      }
      reach(program.result)
      for (const [step, op] of program.ops) {
        if (op.kind !== "bin" || (op.fun !== "eq" && op.fun !== "ne")) continue
        const sides = [program.slot(op.lhs), program.slot(op.rhs)]
        if (!sides.some(side => side?.kind === "actor")) continue
        const key = sides.map(keyOf).find(Boolean)
        if (key) mark(key, op.fun === "ne" && required.has(step) ? [id] : [])
      }
    }
    for (const write of list(action.writes)) {
      const target = "field:" + text(write.objectType) + "." + text(write.property)
      const program = programOf(write.rule, types)
      const slot = program?.slot(program.result) ?? null
      if (slot?.kind === "actor") mark(target)
      else if (keyOf(slot)) copies.push([keyOf(slot), target])
    }
  }
  for (let changed = true; changed;) {
    changed = false
    for (const [from, to] of copies) {
      if (people.has(to) && from.startsWith("input:") && mark(from, people.get(to))) changed = true
      if (people.has(from) && mark(to)) changed = true
    }
  }
  const keys = (prefix: string) => [...people].filter(([key]) => key.startsWith(prefix)).map(([key, duties]) => [key.slice(prefix.length), duties] as const)
  return { fields: new Set(keys("field:").map(([key]) => key)), inputs: new Set(keys("input:").map(([key]) => key)),
    duties: new Map(keys("input:").filter(([, duties]) => duties.size).map(([key, duties]) => [key, [...duties].sort()])) }
}
