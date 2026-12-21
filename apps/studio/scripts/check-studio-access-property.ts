import { readFile, rm } from "node:fs/promises"
import { join } from "node:path"
import { Database } from "bun:sqlite"
import { login, studioFixture } from "./check-studio-authoring.ts"
import { buildQualityWorkflow } from "./check-studio-actions.ts"
import { signJwt } from "./operations-host.ts"
import { accessRelation, admits, type AccessRelation } from "../exact/access-relation.ts"
import type { Blueprint } from "../exact/studio-schema.ts"
import type { AccessMatrix } from "../exact/access-matrix.ts"

type Session = Awaited<ReturnType<typeof login>>
type Values = Record<string, unknown>
type Reply = { status: number; code: string; values: Values | undefined }
type Principal = { id: string; roles: string[]; kind: "role" | "person" }

const argument = (name: string, fallback: number) => {
  const index = process.argv.indexOf(name)
  return index > 0 ? Number(process.argv[index + 1]) : fallback
}
const rounds = argument("--rounds", 16), seed = argument("--seed", 20261221), opsPerRound = argument("--ops", 6)
const typed = ["quality", "depot.north"] as const
const apps = { register: "company_register", requests: "company_requests", till: "treasury" } as const
const namespaces = new Set<string>([...typed, "depot", ...Object.values(apps)])
const persons = ["sam", "kim", "pat", "jo"]
const scope = "?orgId=company&environmentId=dev"

function random(state: number) {
  return () => {
    state = (state + 0x6d2b79f5) | 0
    let value = Math.imul(state ^ (state >>> 15), 1 | state)
    value = (value + Math.imul(value ^ (value >>> 7), 61 | value)) ^ value
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296
  }
}

async function build(alex: Session) {
  await buildQualityWorkflow(alex)
  await alex.run("ontology", "quality/object/Inspection/field/+", "add", { name: "opened_by", kind: "text" }, "")
  await alex.run("declarations", "quality/action/open/writes/+", "save", { target: "inspection.opened_by", value: "actor" }, "")
  await alex.run("ontology", "+", "save", { namespace: "depot.north", access: "__new__", accessId: "desk", readerRoles: "company_register_editor" }, "")
  await alex.run("ontology", "depot.north/object/+", "save", { name: "Parcel" }, "")
  await alex.run("ontology", "depot.north/object/Parcel/implements/+", "create", { interface: "core.Process" }, "")
  for (const name of ["code", "logged_by"]) await alex.run("ontology", "depot.north/object/Parcel/field/+", "add", { name, kind: "text" }, "")
  const declare = (item: string, values: Record<string, string>) => alex.run("declarations", "depot.north/" + item, "save", values, "")
  for (const [id, mode] of [["log", "produce"], ["stamp", "pin"]] as const) {
    await declare("action/+", { id, label: "" })
    await declare("action/" + id + "/bindings/+", { name: "parcel", object: "Parcel", mode })
    await declare("action/" + id + "/inputs/+", { name: "code", type: "Parcel.code" })
    await declare("action/" + id + "/writes/+", { target: "parcel.code", value: "input.code" })
  }
  await declare("action/log/writes/+", { target: "parcel.logged_by", value: "actor" })
  await alex.run("apps", "+records", "create", { title: "Requests", workflow: "approval" }, "")
  await alex.run("apps", "+cash-count", "create", { title: "Till" }, "")
  for (const namespace of typed) await alex.run("security", "@", "add-access-policy", {}, "domain/" + namespace)
  await alex.run("separation", "+", "choose", { action: "quality.close" }, "domain/quality")
  await alex.run("separation", "new:quality.close", "save", { rule: "independentActor", field: "opened_by" }, "domain/quality")
}

function stored(home: string) {
  const db = new Database(join(home, "cells/company/studio.sqlite"))
  try {
    const draft = db.query("SELECT content FROM draft").get() as { content: string } | null
    const live = db.query("SELECT content FROM release WHERE active=1 ORDER BY revision DESC LIMIT 1").get() as { content: string } | null
    return { draft: draft ? JSON.parse(draft.content) as Blueprint : undefined,
      live: live ? (JSON.parse(live.content) as { blueprint: Blueprint }).blueprint : undefined }
  } finally { db.close() }
}

function heldRoles(project: Blueprint, user: string) {
  const roles = new Set(project.assignments.filter(item => item.user === user).map(item => item.duty))
  for (const group of project.groups ?? []) if (group.members.includes(user)) for (const duty of group.duties) roles.add(duty)
  return [...roles].sort()
}

async function cell(home: string, url: string, origin: string) {
  const key = await readFile(join(home, "issuer.pem"), "utf8")
  const session = (id: string) => ({ user: { id, name: id, email: "" }, organization: null, environmentId: "dev", amr: "password", pin: "" })
  const token = (id: string, roles: string[], admin = false) =>
    signJwt(key, url, { id: "company", environmentId: "dev" }, session(id) as Parameters<typeof signJwt>[3], roles, 120, admin)
  const reply = async (response: Response): Promise<Reply> => {
    const text = await response.text()
    let data: Record<string, unknown> = {}
    try { data = JSON.parse(text) } catch { data = {} }
    const refusal = (data.refusal ?? data) as { code?: string }
    return { status: response.status, code: response.status === 200 ? "ok" : refusal.code ?? "", values: data.values as Values | undefined }
  }
  const act = (id: string, roles: string[], action: string, ids: Record<string, string>, input: Values) =>
    fetch(origin + "/v2/actions/" + action + scope, { method: "POST", headers: { authorization: "Bearer " + token(id, roles), "content-type": "application/json" },
      body: JSON.stringify({ ids, input, idempotencyKey: crypto.randomUUID() }) }).then(reply)
  const read = (id: string, roles: string[], type: string, key: string) =>
    fetch(origin + "/v1/objects/" + type + "/" + key + scope, { headers: { authorization: "Bearer " + token(id, roles) } }).then(reply)
  const definitions = async () => {
    const response = await fetch(origin + "/v1/definitions" + scope, { headers: { authorization: "Bearer " + token("studio-recovery", [], true) } })
    if (!response.ok) throw Error("Could not read the installed definitions: " + response.status)
    return (await response.json() as { artifacts: unknown[] }).artifacts
  }
  return { act, read, definitions }
}

type Cell = Awaited<ReturnType<typeof cell>>
type Staged = { ids: Record<string, string>; input: Values; target: { type: string; key: string } | undefined }

function planner(relation: AccessRelation, schemas: Map<string, Record<string, { kind: string; lo?: unknown; values?: string[]; scale?: number }>>, client: Cell, seeders: string[]) {
  let counter = 0
  const fresh = (prefix: string) => prefix + "-" + (++counter).toString(36) + "-" + Math.floor(Math.random() * 1e6).toString(36)
  const inputFor = (action: string, overrides: Values) => {
    const schema = schemas.get(action) ?? {}
    const input: Values = {}
    for (const [name, type] of Object.entries(schema)) {
      if (name in overrides) input[name] = overrides[name]
      else if (type.kind === "enum") input[name] = type.values?.[0]
      else if (type.kind === "int") input[name] = name === "score" ? 80 : Number(type.lo ?? 0)
      else if (type.kind === "decimal") input[name] = (0).toFixed(type.scale ?? 2)
      else input[name] = "x"
    }
    return input
  }
  type Chain = { keys: Map<string, string>; revisions: Map<string, number> }
  const prepare = (action: string, chain: Chain, overrides: Values = {}): Staged => {
    const spec = relation.actions.find(item => item.id === action)
    if (!spec) throw Error("Unknown action " + action)
    const ids: Record<string, string> = {}
    let target: Staged["target"]
    const records = action.startsWith(apps.register + ".") || action.startsWith(apps.requests + ".")
    for (const binding of spec.bindings) {
      if (records && binding.name === "event") continue
      if (binding.mode === "produce") {
        const key = action.startsWith(apps.till + ".register_account") ? fresh("acct") : fresh(binding.name)
        ids[binding.name] = key
        chain.keys.set(binding.object, key)
      } else {
        const key = chain.keys.get(binding.object)
        if (!key) throw Error("No staged " + binding.object + " for " + action)
        ids[binding.name] = key
      }
      target ??= { type: binding.object, key: ids[binding.name]! }
    }
    const extra: Values = { ...overrides }
    if (records) {
      const object = spec.bindings.find(binding => binding.name === "record")!.object
      const previous = chain.revisions.get(object) ?? 0
      if (spec.bindings.some(binding => binding.name === "event")) ids.event = ids.record + "-" + (previous + 1)
      if (previous) extra.previous = previous
      else extra.reference = ids.record
    }
    if (action === apps.till + ".register_account") extra.resource_code = ids.account
    return { ids, input: inputFor(action, extra), target }
  }
  const advance = (action: string, chain: Chain) => {
    const object = relation.actions.find(item => item.id === action)?.bindings.find(binding => binding.name === "record")?.object
    if (object) chain.revisions.set(object, (chain.revisions.get(object) ?? 0) + 1)
  }
  const roles = [...new Set(relation.grants.filter(grant => namespaces.has(grant.namespace)).map(grant => grant.role))]
  const steps = (action: string, prober: string): { action: string; actor: string; overrides?: Values }[] => {
    const [a, b] = seeders as [string, string]
    const [namespace, name] = [action.slice(0, action.lastIndexOf(".")), action.slice(action.lastIndexOf(".") + 1)]
    if (namespace === "quality") return name === "open" ? [] : name === "review" ? [{ action: "quality.open", actor: a }]
      : [{ action: "quality.open", actor: a }, { action: "quality.review", actor: b }]
    if (namespace === "depot.north") return name === "log" ? [] : [{ action: "depot.north.log", actor: a }]
    if (namespace === "depot") return []
    if (namespace === apps.till) {
      const cashier = (who: string) => ({ assigned_cashier_id: "user:" + who })
      const order = ["register_account", "open_shift", "submit_count", "reconcile_count", "close_shift"]
      return order.slice(0, order.indexOf(name)).map(step => ({ action: namespace + "." + step,
        actor: step === "submit_count" ? b : a, ...(step === "register_account" ? { overrides: cashier(name === "submit_count" ? prober : b) } : {}) }))
    }
    if (name === "create") return []
    const flow = relation.actions.filter(item => item.namespace === namespace).map(item => item.id.slice(namespace.length + 1))
    const before = ["create", ...flow.filter(step => !["create", "edit"].includes(step))]
    return name === "edit" ? [{ action: namespace + ".create", actor: a }] : before.slice(0, before.indexOf(name)).map(step => ({ action: namespace + "." + step, actor: a }))
  }
  async function stage(action: string, prober: string): Promise<Staged | string> {
    const chain: Chain = { keys: new Map(), revisions: new Map() }
    for (const step of steps(action, prober)) {
      const staged = prepare(step.action, chain, step.overrides)
      const answer = await client.act(step.actor, roles, step.action, staged.ids, staged.input)
      if (answer.status !== 200) return step.action + " " + answer.status + " " + answer.code
      advance(step.action, chain)
    }
    const overrides = action === apps.till + ".register_account" ? { assigned_cashier_id: "user:" + prober } : {}
    return prepare(action, chain, overrides)
  }
  return { stage, roles }
}

async function surfaces(alex: Session, project: Blueprint) {
  const shown = new Map<string, string>(), covered = new Set<string>()
  const column = (id: string) => id.replace(/^run:/, "")
  const take = (matrix: AccessMatrix | undefined, kind: "role" | "user", principal: (row: string) => string | undefined) => {
    if (!matrix) return
    const columns = (matrix.actions ?? []).map(action => column(action.id))
    for (const id of columns) covered.add(kind + " " + id)
    for (const row of matrix.rows) {
      const key = principal(row.id)
      if (key) row.cells.forEach((cell, index) => shown.set(key + " " + (columns[index] ?? column(cell.id)), cell.state))
    }
  }
  const role = (row: string) => row.startsWith("role:") ? row : undefined
  for (const app of [...typed.map(namespace => "domain/" + namespace), "register", "requests"])
    take((await alex.get("security", "@", app).catch(() => undefined))?.matrices?.[0], "role", role)
  for (const [app, source] of Object.entries(apps)) {
    const bindings = project.objects.find(object => object.source === source)?.bindings ?? {}
    take((await alex.get("roles", "", app).catch(() => undefined))?.matrices?.[0], "role", row =>
      row.startsWith("role:company:") ? "role:" + row.slice(13) : bindings[row.slice(5)] ? "role:" + bindings[row.slice(5)] : undefined)
    take((await alex.get("people", "", app).catch(() => undefined))?.matrices?.[0], "user", row => row.startsWith("user:") ? row : undefined)
  }
  return (principal: Principal, action: string) => {
    const key = (principal.kind === "role" ? "role:" + principal.roles[0] : "user:" + principal.id) + " " + action
    return shown.get(key) ?? (covered.has((principal.kind === "role" ? "role " : "user ") + action) ? "none" : undefined)
  }
}

type Op = { name: string; run: () => Promise<unknown> }
type Step = () => Op

function operations(alex: Session, draft: () => Blueprint, next: () => number) {
  const pick = <T>(items: readonly T[]) => items[Math.floor(next() * items.length)]!
  const roles = () => draft().duties.map(duty => duty.id)
  const domain = (namespace: string) => (draft().domains ?? []).find(item => item.namespace === namespace)
  const declared = (namespace: string, kind: string) => (domain(namespace)?.declarations ?? []).filter(item => item.kind === kind).map(item => item.id)
  const access = (namespace: string) => domain(namespace)?.access?.slice(namespace.length + 1) || "none"
  const app = (namespace: string) => "domain/" + namespace
  const options = async (section: string, item: string, where: string, key: string) =>
    (await alex.get(section, item, where)).fields.find(field => field.key === key)?.options.map(option => option.id).filter(Boolean) ?? []
  const toggle = (namespace: string, policy: string, field: string): Op => ({ name: "toggle " + field + " in " + policy, run: async () => {
    const panel = await alex.get("security", "policy:" + policy, app(namespace))
    const current = panel.fields.find(item => item.key === field)
    if (!current) throw Error("The policy offers no " + field + ".")
    return alex.submit(panel, "save", { [field]: current.value === "yes" ? "no" : "yes" })
  } })
  const condition = (namespace: string, policy: string, values: Record<string, string> = {}): Op => ({ name: "condition in " + policy + " " + JSON.stringify(values), run: async () => {
    const where = app(namespace), item = "policy:" + policy
    const chosen = { when_role: values.when_role ?? pick(await options("security", item, where, "when_role")),
      when_action: values.when_action ?? pick(await options("security", item, where, "when_action")),
      when_field: values.when_field ?? pick(await options("security", item, where, "when_field")), when_value: values.when_value ?? pick(["80", "open", "x", "user:sam"]) }
    return alex.run("security", item, "add-condition", chosen, where)
  } })
  const separate = (namespace: string, action: string, rule: string): Op => ({ name: rule + " on " + action, run: async () => {
    await alex.run("separation", "+", "choose", { action }, app(namespace))
    return alex.run("separation", "new:" + action, "save", { rule, field: namespace === "quality" ? "opened_by" : "logged_by" }, app(namespace))
  } })
  const setAccess = (namespace: string, value: string): Op => ({ name: "access of " + namespace + " → " + value, run: () => alex.run("ontology", namespace, "save", { access: value }, "") })
  let created = 0
  const random: Record<string, (namespace: string) => Op> = {
    createRole: namespace => ({ name: "create role", run: () => alex.run("security", "+role", "create-role", { label: "Role " + ++created, key: "role_" + created }, app(namespace)) }),
    deleteRole: namespace => {
      const role = pick(roles().filter(id => id.startsWith("role_")).concat(["role_none"]))
      return { name: "delete role " + role, run: () => alex.run("security", "role:" + role, "delete-role", {}, app(namespace)) }
    },
    grant: namespace => toggle(namespace, pick(declared(namespace, "policy").concat(["none"])), "act:" + pick(roles()) + ":" + namespace + "." + pick(declared(namespace, "action"))),
    reader: namespace => toggle(namespace, pick(declared(namespace, "policy").concat(["none"])), "read:" + pick(roles())),
    member: namespace => toggle(namespace, access(namespace), "read:" + pick(roles())),
    members: namespace => {
      const members = roles().filter(() => next() < 0.4).join(",")
      return { name: "members of " + namespace + " → " + members, run: () => alex.run("ontology", namespace, "save", { readerRoles: members }, "") }
    },
    condition: namespace => condition(namespace, pick(declared(namespace, "policy").concat(["none"]))),
    createPolicy: namespace => ({ name: "create policy", run: () => alex.run("security", "+policy", "create-policy", { label: "Policy " + ++created, key: "p" + created, reader: pick(roles()) }, app(namespace)) }),
    deletePolicy: namespace => {
      const policy = pick(declared(namespace, "policy").concat(["none"]))
      return { name: "delete policy " + policy, run: () => alex.run("security", "policy:" + policy, "delete", {}, app(namespace)) }
    },
    accessPolicy: namespace => ({ name: "add access policy", run: () => alex.run("security", "@", "add-access-policy", {}, app(namespace)) }),
    access: namespace => {
      const other = typed.find(item => item !== namespace)!
      return setAccess(namespace, pick([...declared(namespace, "policy").map(id => namespace + "." + id), namespace + ".sub.desk", other + "." + access(other)]))
    },
    separation: namespace => separate(namespace, namespace + "." + pick(declared(namespace, "action")), pick(["makerChecker", "independentActor"])),
    unseparate: namespace => {
      const rule = pick(declared(namespace, "separation").concat(["none"]))
      return { name: "delete separation " + rule, run: () => alex.run("separation", "rule:" + rule, "delete", {}, app(namespace)) }
    },
    assign: () => {
      const user = pick(persons), duty = pick(roles())
      return { name: "assign " + user + " " + duty, run: () => alex.run("people", "+", "save", { user, duty }, "register") }
    },
    group: () => {
      const key = "team_" + ++created, duty = pick(roles()), member = pick(persons)
      return { name: "group " + key + " with " + duty + " for " + member, run: async () => {
        await alex.run("groups", "+", "save", { label: "Team " + created, key }, "register")
        await alex.run("groups", key, "add-duty", { duty }, "register")
        return alex.run("groups", key, "add-member", { member }, "register")
      } }
    },
    independent: () => {
      const value = pick(["yes", "no"])
      return { name: "independent approval " + value, run: () => alex.run("workflow", "approve", "save", { independent: value }, "requests") }
    },
  }
  const forced: Step[][] = [
    [() => ({ name: "create role inspector", run: () => alex.run("security", "+role", "create-role", { label: "Inspector", key: "inspector" }, app("quality")) }),
      () => toggle("quality", access("quality"), "act:inspector:quality.review"),
      () => ({ name: "create policy audit", run: () => alex.run("security", "+policy", "create-policy", { label: "Audit", key: "audit", reader: "inspector" }, app("quality")) }),
      () => setAccess("quality", "quality.audit")],
    [() => condition("quality", access("quality"), { when_role: "inspector", when_action: "quality.close", when_field: "score", when_value: "80" }),
      () => toggle("quality", access("quality"), "read:inspector")],
    [() => separate("quality", "quality.review", "makerChecker"),
      () => ({ name: "delete the access policy of quality", run: () => alex.run("security", "policy:" + access("quality"), "delete", {}, app("quality")) })],
    [() => setAccess("quality", "quality.sub.desk"), () => setAccess("quality", "depot.north." + access("depot.north")), () => setAccess("depot.north", "quality." + access("quality")),
      () => ({ name: "access of quality → new policy sub.desk", run: () => alex.run("ontology", "quality", "save", { access: "__new__", accessId: "sub.desk" }, "") }),
      () => ({ name: "domain depot with access north.desk, the policy of depot.north", run: async () => {
        await alex.run("ontology", "+", "save", { namespace: "depot", access: "__new__", accessId: "north." + access("depot.north") }, "")
        await alex.run("ontology", "depot/object/+", "save", { name: "Box" }, "")
        await alex.run("ontology", "depot/object/Box/implements/+", "create", { interface: "core.Process" }, "")
        await alex.run("ontology", "depot/object/Box/field/+", "add", { name: "code", kind: "text" }, "")
        const declare = (item: string, values: Record<string, string>) => alex.run("declarations", "depot/" + item, "save", values, "")
        await declare("action/+", { id: "pack", label: "" })
        await declare("action/pack/bindings/+", { name: "box", object: "Box", mode: "produce" })
        await declare("action/pack/inputs/+", { name: "code", type: "Box.code" })
        await declare("action/pack/writes/+", { target: "box.code", value: "input.code" })
        return alex.run("security", "+policy", "create-policy", { label: "Shelf", key: "shelf", reader: "company_register_editor" }, "domain/depot")
      } })],
  ]
  const randomRound = () => Array.from({ length: opsPerRound }, (): Step => () => random[pick(Object.keys(random))]!(pick(typed)))
  return { forced, randomRound }
}

async function publish(alex: Session) {
  await alex.run("releases", "@", "review", {}, "")
  const review = await alex.get("releases", "@", "")
  if (!review.controls.some(control => control.id === "publish")) throw Error("No publish control · " + review.notes.join(" | ").slice(0, 400))
  const widening = review.fields.some(field => field.key === "widening")
  return alex.submit(review, "publish", widening ? { widening: "confirm" } : {})
}

export async function accessProperty() {
  const { start, home } = await studioFixture(false)
  const host = await start()
  const next = random(seed)
  const report = { log: [] as string[], unchanged: 0, unstagedWhy: new Map<string, number>(), rounds: 0, published: 0, publishRefused: [] as string[], applied: 0, refusedOps: 0, probes: 0, reads: 0, unstaged: 0,
    mismatches: [] as string[], surfaceMismatches: [] as string[], roleActionPairs: new Set<string>(), roleTypePairs: new Set<string>() }
  try {
    const alex = await login(host, "alex")
    await build(alex)
    const draft = () => stored(home).draft ?? stored(home).live!
    const ops = operations(alex, draft, next)
    const origin = host.cell("company")
    if (!origin) throw Error("The fixture host exposes no local cell.")
    const client = await cell(home, host.url, origin)
    const plan = [...ops.forced, ...Array.from({ length: rounds }, () => ops.randomRound())]
    plan.unshift([])
    for (const [round, list] of plan.entries()) {
      report.rounds++
      for (const step of list) {
        let op: Op = { name: "unbuilt", run: async () => undefined }
        try { op = step(); await op.run(); report.applied++; report.log.push(round + " applied · " + op.name) }
        catch (error) { report.refusedOps++; report.log.push(round + " refused · " + op.name + " · " + (error instanceof Error ? error.message : String(error)).replace(/^Studio .*? \d{3} /, "").slice(0, 160)) }
      }
      if (!stored(home).draft) { report.unchanged++; continue }
      const project = draft()
      const shown = await surfaces(alex, project)
      try { await publish(alex); report.published++ }
      catch (error) {
        report.publishRefused.push("round " + round + ": " + (error instanceof Error ? error.message : String(error)).slice(0, 400))
        if (!report.published) throw Error("The first release did not publish: " + report.publishRefused.at(-1))
        await alex.run("releases", "@", "discard", { discard: "confirm" }, "").catch(() => undefined)
        continue
      }
      const live = stored(home).live!
      const relation = accessRelation(await client.definitions())
      const schemas = new Map<string, Record<string, { kind: string }>>()
      for (const artifact of await client.definitions() as { artifactId: string; payload?: { extensions?: Record<string, { action?: { inputSchema?: Record<string, { kind: string }> } }> } }[]) {
        const extension = Object.entries(artifact.payload?.extensions ?? {}).find(([key]) => key.startsWith("norn.v2"))?.[1]
        if (extension?.action && artifact.artifactId.endsWith(".action")) schemas.set(artifact.artifactId.slice(0, -".action".length), extension.action.inputSchema ?? {})
      }
      const seeders = ["seed-a", "seed-b"]
      const { stage, roles } = planner(relation, schemas, client, seeders)
      const principals: Principal[] = [...live.duties.map(duty => duty.id), ...roles].filter((role, index, list) => list.indexOf(role) === index)
        .map(role => ({ id: "probe-" + role.replaceAll("_", "-").slice(0, 40), roles: [role], kind: "role" as const }))
      for (const person of persons) {
        const held = heldRoles(live, person)
        if (held.length) principals.push({ id: person, roles: held, kind: "person" })
      }
      const actions = relation.actions.filter(action => namespaces.has(action.namespace)).map(action => action.id)
      for (const action of relation.actions.filter(item => item.access && (!item.access.startsWith(item.namespace + ".") || relation.actions.some(other => other.namespace !== item.namespace && other.access === item.access))))
        report.mismatches.push("round " + round + " · " + action.id + " is admitted through " + action.access + ", a policy of another namespace")
      const rows = new Map<string, { key: string; values: Values }>()
      for (const principal of principals) for (const action of actions) {
        const staged = await stage(action, principal.id)
        if (typeof staged === "string") { report.unstaged++; report.unstagedWhy.set(action + " ← " + staged, (report.unstagedWhy.get(action + " ← " + staged) ?? 0) + 1); continue }
        const before = staged.target && relation.actions.find(item => item.id === action)?.bindings.find(binding => binding.mode !== "produce")
          ? await client.read(seeders[0]!, roles, staged.target.type, staged.target.key) : undefined
        const row = before?.values ?? {}
        const expected = admits(relation, principal.roles, "run", action, row, "user:" + principal.id)
        const answer = await client.act(principal.id, principal.roles, action, staged.ids, staged.input)
        report.probes++
        if (principal.kind === "role") report.roleActionPairs.add(principal.roles[0] + " " + action)
        const actual = answer.status === 200 ? true : answer.status === 403 && answer.code === "action.permission_denied" ? false : undefined
        if (actual === undefined || expected !== actual)
          report.mismatches.push("round " + round + " · " + principal.id + " [" + principal.roles.join(",") + "] " + action + " · relation " + expected + " · cell " + answer.status + " " + answer.code)
        const state = shown(principal, action)
        if (state && actual !== undefined && (state === "none" ? actual : state === "granted" ? !actual : false))
          report.surfaceMismatches.push("round " + round + " · " + principal.id + " " + action + " · shown " + state + " · cell " + answer.status + " " + answer.code)
        if (answer.status === 200) for (const binding of relation.actions.find(item => item.id === action)?.bindings ?? [])
          if (staged.ids[binding.name] && !rows.has(binding.object)) rows.set(binding.object, { key: staged.ids[binding.name]!, values: {} })
      }
      for (const principal of principals) for (const [type, row] of rows) {
        const seen = await client.read(seeders[0]!, roles, type, row.key)
        const expected = admits(relation, principal.roles, "read", type, seen.values ?? {}, "user:" + principal.id)
        const answer = await client.read(principal.id, principal.roles, type, row.key)
        report.reads++
        if (principal.kind === "role") report.roleTypePairs.add(principal.roles[0] + " " + type)
        const actual = answer.status === 200 ? true : (answer.status === 404 && answer.code === "object.not_found") || (answer.status === 403 && answer.code === "authz.denied") ? false : undefined
        if (actual === undefined || expected !== actual)
          report.mismatches.push("round " + round + " · " + principal.id + " [" + principal.roles.join(",") + "] read " + type + " · relation " + expected + " · cell " + answer.status + " " + answer.code)
      }
    }
  } finally {
    await host.close()
    await rm(home, { recursive: true, force: true })
  }
  return report
}

if (import.meta.main) {
  const report = await accessProperty()
  for (const line of report.log) console.log("op " + line)
  console.log("rounds " + report.rounds + " · unchanged " + report.unchanged + " · published " + report.published + " · operations applied " + report.applied + " · refused " + report.refusedOps)
  console.log("action probes " + report.probes + " · read probes " + report.reads + " · unstaged " + report.unstaged)
  console.log("role×action pairs " + report.roleActionPairs.size + " · role×object type pairs " + report.roleTypePairs.size)
  for (const [why, count] of report.unstagedWhy) console.log("unstaged " + count + " · " + why)
  for (const line of report.publishRefused) console.log("publish refused · " + line)
  for (const line of report.mismatches.slice(0, 40)) console.log("MISMATCH · " + line)
  for (const line of report.surfaceMismatches.slice(0, 40)) console.log("SHOWN · " + line)
  console.log("relation mismatches " + report.mismatches.length + " · surface mismatches " + report.surfaceMismatches.length)
  if (report.mismatches.length || report.surfaceMismatches.length || !report.published || report.unstaged > report.probes) process.exitCode = 1
}
