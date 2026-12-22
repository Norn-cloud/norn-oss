import { readFile, rm } from "node:fs/promises"
import { join } from "node:path"
import { Database } from "bun:sqlite"
import { login, studioFixture } from "./check-studio-authoring.ts"
import { buildQualityWorkflow } from "./check-studio-actions.ts"
import { signJwt } from "./operations-host.ts"
import { accessRelation, admits } from "../exact/access-relation.ts"
import { accessOracle, type AccessOracle, type Shown } from "./access-oracle.ts"
import type { Blueprint } from "../exact/studio-schema.ts"
import type { AccessMatrix } from "../exact/access-matrix.ts"

type Session = Awaited<ReturnType<typeof login>>
type Values = Record<string, unknown>
type Reply = { status: number; code: string; version: number; values: Values | undefined; data: Values }
type Principal = { id: string; roles: string[]; kind: "role" | "person" }

const argument = (name: string, fallback: number) => {
  const index = process.argv.indexOf(name)
  return index > 0 ? Number(process.argv[index + 1]) : fallback
}
const rounds = argument("--rounds", 16), seed = argument("--seed", 20261221), opsPerRound = argument("--ops", 6)
const typed = ["quality", "depot.north"] as const
const governed = [...typed, "company_requests"] as const
const panel = (namespace: string) => namespace === "company_requests" ? "requests" : "domain/" + namespace
const apps = { register: "company_register", requests: "company_requests", till: "treasury" } as const
const namespaces = new Set<string>([...typed, "depot", ...Object.values(apps)])
const persons = ["sam", "kim", "pat", "jo"]
const authored = new Set(["opened_by", "logged_by", "packed_by", "created_by"])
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
  await alex.run("ontology", "depot.north/object/+", "save", { name: "Crate" }, "")
  await alex.run("ontology", "depot.north/object/Crate/implements/+", "create", { interface: "core.Process" }, "")
  for (const name of ["tag", "packed_by"]) await alex.run("ontology", "depot.north/object/Crate/field/+", "add", { name, kind: "text" }, "")
  await declare("action/+", { id: "pack", label: "" })
  await declare("action/pack/bindings/+", { name: "crate", object: "Crate", mode: "produce" })
  await declare("action/pack/inputs/+", { name: "tag", type: "Crate.tag" })
  await declare("action/pack/writes/+", { target: "crate.tag", value: "input.tag" })
  await declare("action/pack/writes/+", { target: "crate.packed_by", value: "actor" })
  await declare("action/+", { id: "load", label: "" })
  await declare("action/load/bindings/+", { name: "parcel", object: "Parcel", mode: "pin" })
  await declare("action/load/bindings/+", { name: "crate", object: "Crate", mode: "pin" })
  await declare("action/load/writes/+", { target: "parcel.code", value: "crate.tag" })
  await alex.run("apps", "+records", "create", { title: "Requests", workflow: "approval" }, "")
  await alex.run("apps", "+cash-count", "create", { title: "Till" }, "")
  for (const namespace of typed) await alex.run("security", "@", "add-access-policy", {}, "domain/" + namespace)
  await alex.run("separation", "+", "choose", { action: "quality.close" }, "domain/quality")
  await alex.run("separation", "new:quality.close", "save", { rule: "independentActor", field: "opened_by" }, "domain/quality")
  await alex.run("separation", "+", "choose", { action: "depot.north.load" }, "domain/depot.north")
  await alex.run("separation", "new:depot.north.load", "save", { rule: "independentActor", field: "packed_by", binding: "crate" }, "domain/depot.north")
  await alex.run("markings", "+", "save", { label: "Parcel code", key: "parcel_code", "field:Parcel:code": "yes" }, "domain/depot.north")
  await alex.run("security", "policy:desk", "save", { "reveal:company_register_editor:parcel_code": "yes" }, "domain/depot.north")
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
    return { status: response.status, code: response.status === 200 ? "ok" : refusal.code ?? "", version: Number(data.version ?? 0), values: data.values as Values | undefined, data }
  }
  const act = (id: string, roles: string[], action: string, ids: Record<string, string>, input: Values) =>
    fetch(origin + "/v2/actions/" + action + scope, { method: "POST", headers: { authorization: "Bearer " + token(id, roles), "content-type": "application/json" },
      body: JSON.stringify({ ids, input, idempotencyKey: crypto.randomUUID() }) }).then(reply)
  const read = (id: string, roles: string[], type: string, key: string) =>
    fetch(origin + "/v1/objects/" + type + "/" + key + scope, { headers: { authorization: "Bearer " + token(id, roles) } }).then(reply)
  const reveal = (id: string, roles: string[], type: string, key: string, property: string, version: number) =>
    fetch(origin + "/v1/objects/" + type + "/" + key + "/reveal" + scope, { method: "POST",
      headers: { authorization: "Bearer " + token(id, roles), "content-type": "application/json", "if-match": `"${version}"` },
      body: JSON.stringify({ property, expectedVersion: version, purpose: "Access property check", idempotencyKey: crypto.randomUUID() }) }).then(reply)
  const definitions = async () => {
    const response = await fetch(origin + "/v1/definitions" + scope, { headers: { authorization: "Bearer " + token("studio-recovery", [], true) } })
    if (!response.ok) throw Error("Could not read the installed definitions: " + response.status)
    return (await response.json() as { artifacts: unknown[] }).artifacts
  }
  return { act, read, reveal, definitions }
}

type Cell = Awaited<ReturnType<typeof cell>>
type Staged = { ids: Record<string, string>; input: Values; bound: Record<string, Values>; target: { type: string; key: string } | undefined }
type Skip = { step: string; answer: string; expected: boolean }

function planner(oracle: AccessOracle, roles: string[], client: Cell, seeders: readonly [string, string, string]) {
  let counter = 0
  const fresh = (prefix: string) => prefix + "-" + (++counter).toString(36) + "-" + Math.floor(Math.random() * 1e6).toString(36)
  const inputFor = (action: string, overrides: Values) => {
    const input: Values = {}
    for (const [name, type] of Object.entries(oracle.actions.get(action)!.schema)) {
      if (name in overrides) input[name] = overrides[name]
      else if (type.kind === "enum") input[name] = type.values?.[0]
      else if (type.kind === "int") input[name] = name === "score" ? 80 : Number(type.lo ?? 0)
      else if (type.kind === "decimal") input[name] = (0).toFixed(type.scale ?? 2)
      else input[name] = "x"
    }
    return input
  }
  type Chain = { keys: Map<string, string>; revisions: Map<string, number>; makers: Map<string, string> }
  const prepare = async (action: string, chain: Chain, overrides: Values = {}): Promise<Staged> => {
    const spec = oracle.actions.get(action)
    if (!spec) throw Error("Unknown action " + action)
    const ids: Record<string, string> = {}, bound: Record<string, Values> = {}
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
        const seen = await client.read(seeders[0], roles, binding.object, key)
        const masked = Object.keys((seen.data.masked ?? {}) as Values).filter(field => authored.has(field) && chain.makers.has(key))
        if (seen.status === 200) bound[binding.name] = { ...seen.values, ...Object.fromEntries(masked.map(field => [field, "user:" + chain.makers.get(key)])) }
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
    return { ids, input: inputFor(action, extra), bound, target }
  }
  const advance = (action: string, chain: Chain) => {
    const object = oracle.actions.get(action)?.bindings.find(binding => binding.name === "record")?.object
    if (object) chain.revisions.set(object, (chain.revisions.get(object) ?? 0) + 1)
  }
  const steps = (action: string, prober: string, maker: string): { action: string; actor: string; overrides?: Values }[] => {
    const [a, b] = seeders
    const [namespace, name] = [action.slice(0, action.lastIndexOf(".")), action.slice(action.lastIndexOf(".") + 1)]
    if (namespace === "quality") return name === "open" ? [] : name === "review" ? [{ action: "quality.open", actor: maker }]
      : [{ action: "quality.open", actor: maker }, { action: "quality.review", actor: b }]
    if (namespace === "depot.north") return name === "log" || name === "pack" ? []
      : [{ action: "depot.north.log", actor: maker }, ...(name === "load" ? [{ action: "depot.north.pack", actor: maker }] : [])]
    if (namespace === "depot") return []
    if (namespace === apps.till) {
      const cashier = name === "submit_count" || maker === prober ? prober : b
      const order = ["register_account", "open_shift", "submit_count", "reconcile_count", "close_shift"]
      return order.slice(0, order.indexOf(name)).map(step => ({ action: namespace + "." + step, actor: step === "submit_count" ? cashier : a,
        ...(step === "register_account" ? { overrides: { assigned_cashier_id: "user:" + cashier } } : {}) }))
    }
    if (name === "create") return []
    const flow = [...oracle.actions.values()].filter(item => item.namespace === namespace).map(item => item.id.slice(namespace.length + 1))
    const before = ["create", ...flow.filter(step => !["create", "edit"].includes(step))]
    return name === "edit" ? [{ action: namespace + ".create", actor: maker }]
      : before.slice(0, before.indexOf(name)).map((step, index) => ({ action: namespace + "." + step, actor: index ? seeders[index % seeders.length]! : maker }))
  }
  async function stage(action: string, prober: string, maker: string = seeders[0]): Promise<Staged | Skip> {
    const chain: Chain = { keys: new Map(), revisions: new Map(), makers: new Map() }
    for (const step of steps(action, prober, maker)) {
      const staged = await prepare(step.action, chain, step.overrides)
      const answer = await client.act(step.actor, roles, step.action, staged.ids, staged.input)
      if (answer.status !== 200) return { step: step.action, answer: answer.status + " " + answer.code, expected: oracle.runs(step.action, roles, staged.bound, "user:" + step.actor) }
      for (const binding of oracle.actions.get(step.action)!.bindings) if (binding.mode === "produce" && staged.ids[binding.name]) chain.makers.set(staged.ids[binding.name]!, step.actor)
      advance(step.action, chain)
    }
    return prepare(action, chain, action === apps.till + ".register_account" ? { assigned_cashier_id: "user:" + prober } : {})
  }
  async function plant(type: string, field: string): Promise<{ key: string; secret: string } | undefined> {
    const maker = [...oracle.actions.values()].find(action => action.bindings[0]?.object === type && action.schema[field]?.kind === "text" && action.bindings.every(binding => binding.mode === "produce"))
    if (!maker) return undefined
    const secret = fresh("secret"), staged = await prepare(maker.id, { keys: new Map(), revisions: new Map(), makers: new Map() }, { [field]: secret })
    const answer = await client.act(seeders[0], roles, maker.id, staged.ids, staged.input)
    return answer.status === 200 ? { key: staged.target!.key, secret } : undefined
  }
  return { stage, plant }
}

async function surfaces(alex: Session, project: Blueprint) {
  const shown = new Map<string, string>(), covered = new Map<string, Set<string>>()
  const column = (id: string) => id.replace(/^run:/, "").replace(/^share:/, "declassify:")
  const take = (matrix: AccessMatrix | undefined, surface: string, kind: "role" | "user", principal: (row: string) => string | undefined) => {
    if (!matrix || matrix.count === "Unavailable") throw Error("Studio shows no access matrix on " + surface + ".")
    const columns = (matrix.actions ?? []).map(action => column(action.id))
    for (const id of columns) covered.set(kind + " " + id, (covered.get(kind + " " + id) ?? new Set()).add(surface))
    for (const row of matrix.rows) {
      const key = principal(row.id)
      if (key) row.cells.forEach((cell, index) => shown.set([surface, key, columns[index]].join(" "), cell.state))
    }
  }
  const role = (row: string) => row.startsWith("role:") ? row : undefined
  const domains = [...typed, ...(project.domains ?? []).some(domain => domain.namespace === "depot") ? ["depot"] : []]
  for (const app of [...domains.map(panel), "register", "requests"])
    take((await alex.get("security", "@", app)).matrices?.[0], "security@" + app, "role", role)
  for (const source of Object.values(apps)) {
    const app = project.apps.find(item => item.source === source)!.id, bindings = project.objects.find(object => object.source === source)!.bindings
    take((await alex.get("roles", "", app)).matrices?.[0], "roles@" + app, "role", row =>
      row.startsWith("role:company:") ? "role:" + row.slice(13) : bindings[row.slice(5)] ? "role:" + bindings[row.slice(5)] : undefined)
    take((await alex.get("people", "", app)).matrices?.[0], "people@" + app, "user", row => row.startsWith("user:") ? row : undefined)
  }
  return (principal: Principal, target: string) => {
    const kind = principal.kind === "role" ? "role" : "user"
    return [...covered.get(kind + " " + target) ?? []].map(surface => ({ surface,
      state: shown.get([surface, kind === "role" ? "role:" + principal.roles[0] : "user:" + principal.id, target].join(" ")) ?? "none" }))
  }
}

type Op = { name: string; run: () => Promise<unknown> }
type Step = () => Op

function operations(alex: Session, draft: () => Blueprint, next: () => number) {
  const pick = <T>(items: readonly T[]) => items[Math.floor(next() * items.length)]!
  const roles = () => draft().duties.map(duty => duty.id)
  const domain = (namespace: string) => (draft().domains ?? []).find(item => item.namespace === namespace)
  const stages = () => draft().objects.find(object => object.source === apps.requests)!.model.steps.map(step => step.key)
  const declared = (namespace: string, kind: string) => namespace === apps.requests && kind === "action" ? ["create", "edit", ...stages()] : (domain(namespace)?.declarations ?? []).filter(item => item.kind === kind).map(item => item.id)
  const access = (namespace: string) => domain(namespace)?.access?.slice(namespace.length + 1) || "none"
  const app = panel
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
    return alex.run("separation", "new:" + action, "save", { rule, field: namespace === "quality" ? "opened_by" : namespace === apps.requests ? "created_by" : action.endsWith(".pack") ? "packed_by" : "logged_by" }, app(namespace))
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
      if (namespace === apps.requests) return random.reader!(namespace)
      const members = roles().filter(() => next() < 0.4).join(",")
      return { name: "members of " + namespace + " → " + members, run: () => alex.run("ontology", namespace, "save", { readerRoles: members }, "") }
    },
    condition: namespace => condition(namespace, pick(declared(namespace, "policy").concat(["none"]))),
    createPolicy: namespace => ({ name: "create policy", run: () => alex.run("security", "+policy", "create-policy", { label: "Policy " + ++created, key: "p" + created, reader: pick(roles()) }, app(namespace)) }),
    deletePolicy: namespace => {
      const policy = pick(declared(namespace, "policy").concat(["none"]))
      return { name: "delete policy " + policy, run: () => alex.run("security", "policy:" + policy, "delete", {}, app(namespace)) }
    },
    accessPolicy: namespace => namespace === apps.requests ? random.grant!(namespace) : ({ name: "add access policy", run: () => alex.run("security", "@", "add-access-policy", {}, app(namespace)) }),
    access: namespace => {
      if (namespace === apps.requests) return random.reveal!(namespace)
      const other = typed.find(item => item !== namespace)!
      return setAccess(namespace, pick([...declared(namespace, "policy").map(id => namespace + "." + id), namespace + ".sub.desk", other + "." + access(other)]))
    },
    separation: namespace => separate(namespace, namespace + "." + pick(declared(namespace, "action")), pick(["makerChecker", "independentActor"])),
    unseparate: namespace => {
      const rule = pick(declared(namespace, "separation").concat(["none"]))
      return { name: "delete separation " + rule, run: () => alex.run("separation", "rule:" + rule, "delete", {}, app(namespace)) }
    },
    reveal: namespace => toggle(namespace, pick(declared(namespace, "policy").concat(["none"])), pick(["reveal", "share"]) + ":" + pick(roles()) + ":" + pick(declared(namespace, "marking").concat(["none"]))),
    mark: namespace => {
      const [object, field] = pick(namespace === "quality" ? [["Inspection", "opened_by"]] : namespace === apps.requests ? [["Record", "name"]] : [["Parcel", "code"], ["Crate", "tag"]] as const)
      const id = "m" + ++created
      return { name: "mark " + namespace + "." + object + "." + field, run: () => alex.run("markings", "+", "save", { label: "Mark " + created, key: id, ["field:" + object + ":" + field]: "yes" }, app(namespace)) }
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
  const requests = (values: Record<string, string>): Op => ({ name: "requests audit " + JSON.stringify(values), run: () => alex.run("security", "policy:audit", "save", values, "requests") })
  const forced: Step[][] = [
    [() => ({ name: "create role checker", run: () => alex.run("security", "+role", "create-role", { label: "Checker", key: "checker" }, "requests") }),
      () => ({ name: "mark requests name", run: () => alex.run("markings", "+", "save", { label: "Private name", key: "private_name", "field:Record:name": "yes" }, "requests") }),
      () => ({ name: "create requests policy audit", run: () => alex.run("security", "+policy", "create-policy", { label: "Audit", key: "audit", reader: "checker" }, "requests") }),
      () => requests({ ["act:checker:" + apps.requests + ".approve"]: "yes", "reveal:checker:private_name": "yes" }),
      () => separate(apps.requests, apps.requests + ".submit", "makerChecker"),
      () => ({ name: "assign pat checker", run: () => alex.run("people", "+", "save", { user: "pat", duty: "checker" }, "register") })],
    [() => ({ name: "create role inspector", run: () => alex.run("security", "+role", "create-role", { label: "Inspector", key: "inspector" }, app("quality")) }),
      () => toggle("quality", access("quality"), "act:inspector:quality.review"),
      () => ({ name: "create policy audit", run: () => alex.run("security", "+policy", "create-policy", { label: "Audit", key: "audit", reader: "inspector" }, app("quality")) }),
      () => setAccess("quality", "quality.audit")],
    [() => condition("quality", access("quality"), { when_role: "inspector", when_action: "quality.close", when_field: "opened_by", when_value: "user:seed-a" }),
      () => toggle("quality", access("quality"), "read:inspector")],
    [() => separate("quality", "quality.review", "makerChecker"),
      () => ({ name: "delete the access policy of quality", run: () => alex.run("security", "policy:" + access("quality"), "delete", {}, app("quality")) })],
    [() => ({ name: "mark quality opened_by", run: () => alex.run("markings", "+", "save", { label: "Opener", key: "opener", "field:Inspection:opened_by": "yes" }, app("quality")) })],
    [() => toggle("quality", access("quality"), "reveal:inspector:opener"),
      () => ({ name: "mark depot.north packed_by with the parcel code marking", run: () => alex.run("markings", "marking:parcel_code", "save", { "field:Crate:packed_by": "yes" }, app("depot.north")) })],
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
  const randomRound = () => Array.from({ length: opsPerRound }, (): Step => () => random[pick(Object.keys(random))]!(pick(governed)))
  return { forced, randomRound }
}

async function publish(alex: Session) {
  await alex.run("releases", "@", "review", {}, "")
  const review = await alex.get("releases", "@", "")
  if (!review.controls.some(control => control.id === "publish")) throw Error("No publish control · " + review.notes.join(" | ").slice(0, 400))
  const widening = review.fields.some(field => field.key === "widening")
  return alex.submit(review, "publish", widening ? { widening: "confirm" } : {})
}

const expectedRefusals = [/ grants nothing\. /, / stays active in the cell /, /the cell keeps every installed policy\./, /reveals to no role/, /v2\.ifc\./]
const domainRefusal = /\.(independent_step|cashier_cannot_reconcile|not_assigned_cashier)$/

export async function accessProperty() {
  const { start, home } = await studioFixture(false)
  const host = await start()
  const next = random(seed)
  const tally = { rounds: 0, unchanged: 0, published: 0, applied: 0, refusedOps: 0, probes: 0, personalProbes: 0, primaryRefusals: 0, secondRefusals: 0, unclearedRefusals: 0, workflowRefusals: 0,
    reads: 0, planted: 0, masked: 0, reveals: 0, revealed: 0, revealRefusals: 0, cells: 0, constrainedCells: 0, skipped: 0 }
  const report = { tally, log: [] as string[], skips: new Map<string, number>(), publishRefused: [] as string[], unprobed: [] as string[], unexpected: [] as string[],
    mismatches: [] as string[], surfaceMismatches: [] as string[], roleActionPairs: new Set<string>(), roleTypePairs: new Set<string>() }
  try {
    const alex = await login(host, "alex")
    await build(alex)
    const draft = () => stored(home).draft ?? stored(home).live!
    const ops = operations(alex, draft, next)
    const origin = host.cell("company")
    if (!origin) throw Error("The fixture host exposes no local cell.")
    const client = await cell(home, host.url, origin)
    const plan = [[], ...ops.forced, ...Array.from({ length: rounds }, () => ops.randomRound())]
    for (const [round, list] of plan.entries()) {
      tally.rounds++
      for (const step of list) {
        let op: Op = { name: "unbuilt", run: async () => undefined }
        try { op = step(); await op.run(); tally.applied++; report.log.push(round + " applied · " + op.name) }
        catch (error) { tally.refusedOps++; if (round === 1) report.unexpected.push("required operation refused · " + op.name); report.log.push(round + " refused · " + op.name + " · " + (error instanceof Error ? error.message : String(error)).replace(/^Studio .*? \d{3} /, "").slice(0, 160)) }
      }
      if (!stored(home).draft) { tally.unchanged++; continue }
      try { await publish(alex); tally.published++ }
      catch (error) {
        const why = "round " + round + ": " + (error instanceof Error ? error.message : String(error)).slice(0, 400)
        report.publishRefused.push(why)
        if (!tally.published || !expectedRefusals.some(pattern => pattern.test(why))) report.unexpected.push("publish refused · " + why)
        if (!tally.published) break
        await alex.run("releases", "@", "discard", { discard: "confirm" }, "").catch(() => undefined)
        continue
      }
      const live = stored(home).live!
      const shown = await surfaces(alex, live)
      const definitions = await client.definitions()
      const relation = accessRelation(definitions), oracle = accessOracle(definitions)
      const seeders = ["seed-a", "seed-b", "seed-c"] as const
      const roles = live.duties.map(duty => duty.id)
      const { stage, plant } = planner(oracle, roles, client, seeders)
      const principals: Principal[] = roles.map(role => ({ id: "probe-" + role.replaceAll("_", "-").slice(0, 40), roles: [role], kind: "role" as const }))
      for (const person of persons) principals.push({ id: person, roles: heldRoles(live, person), kind: "person" })
      const actions = [...oracle.actions.values()].filter(action => namespaces.has(action.namespace))
      const types = [...oracle.types.values()].filter(type => namespaces.has(type.namespace))
      const markings = [...new Set(types.flatMap(type => type.fields.flatMap(field => field.markings)))]
      if ([...oracle.actions.keys()].some(id => !relation.actions.some(item => item.id === id)) || [...oracle.types.keys()].some(id => !relation.objects.some(item => item.id === id))) report.mismatches.push("round " + round + " · the relation misses an installed action or object")
      for (const action of actions) if (action.policy.slice(0, -".policy".length).split(".").slice(0, -1).join(".") !== action.namespace)
        report.mismatches.push("round " + round + " · " + action.id + " is admitted through " + action.policy + ", a policy of another namespace")
      const columns = [...actions.map(action => action.id), ...types.map(type => "read:" + type.id), ...markings.flatMap(marking => ["reveal:" + marking, "declassify:" + marking])]
      for (const principal of principals) for (const column of columns) {
        const expected: Shown = oracle.state(column, principal.roles), found = shown(principal, column)
        if (!found.length && (principal.kind === "role" || Object.values(apps).some(namespace => column.replace(/^\w+:/, "").startsWith(namespace + "."))))
          report.surfaceMismatches.push("round " + round + " · no surface shows " + column + " for " + principal.id)
        for (const { surface, state } of found) {
          tally.cells++
          if (expected === "constrained") tally.constrainedCells++
          if (state !== expected) report.surfaceMismatches.push("round " + round + " · " + surface + " · " + principal.id + " " + column + " · shown " + state + " · installed rules " + expected)
        }
      }
      const rows = new Map<string, string>()
      const attempt = async (principal: Principal, action: string, personal: boolean) => {
        const staged = await stage(action, principal.id, personal ? principal.id : undefined)
        if ("step" in staged) {
          tally.skipped++
          const why = action + " ← " + staged.step + " " + staged.answer
          report.skips.set(why, (report.skips.get(why) ?? 0) + 1)
          if (staged.expected) report.unexpected.push("round " + round + " · skipped " + principal.id + " " + why + " although the installed rules admit the step")
          return
        }
        const caller = "user:" + principal.id, spec = oracle.actions.get(action)!, primary = oracle.primary(action)?.name ?? ""
        const expected = oracle.runs(action, principal.roles, staged.bound, caller)
        const claimed = admits(relation, principal.roles, "run", action, staged.bound[primary] ?? {}, caller, staged.bound)
        const answer = await client.act(principal.id, principal.roles, action, staged.ids, staged.input)
        tally.probes++
        if (principal.kind === "role") report.roleActionPairs.add(principal.roles[0] + " " + action)
        const workflow = domainRefusal.test(answer.code)
        const actual = answer.status === 200 || workflow ? true : answer.status === 403 && ["action.permission_denied", "ifc.v2.uncleared"].includes(answer.code) ? false : undefined
        if (answer.code === "ifc.v2.uncleared") tally.unclearedRefusals++
        if (personal) {
          tally.personalProbes++
          if (workflow) tally.workflowRefusals++
          if (actual === false && oracle.state(action, principal.roles) !== "none")
            spec.makers.some(maker => maker.binding !== primary && staged.bound[maker.binding]?.[maker.field] === caller) ? tally.secondRefusals++ : tally.primaryRefusals++
        }
        if (actual === undefined || expected !== actual || claimed !== actual)
          report.mismatches.push("round " + round + (personal ? " · own record" : "") + " · " + principal.id + " [" + principal.roles.join(",") + "] " + action + " · installed rules " + expected + " · relation " + claimed + " · cell " + answer.status + " " + answer.code)
        if (answer.status === 200) for (const binding of spec.bindings) if (staged.ids[binding.name] && !rows.has(binding.object)) rows.set(binding.object, staged.ids[binding.name]!)
      }
      for (const principal of principals) for (const action of actions) {
        await attempt(principal, action.id, false)
        const produced = action.bindings.every(binding => binding.mode === "produce")
        if (!produced && (oracle.personal(action.id) || action.namespace === apps.requests)) await attempt(principal, action.id, true)
      }
      for (const [type, key] of rows) {
        const seen = await client.read(seeders[0], roles, type, key)
        for (const principal of principals) {
          const caller = "user:" + principal.id
          const expected = oracle.reads(type, principal.roles, seen.values ?? {}, caller), claimed = admits(relation, principal.roles, "read", type, seen.values ?? {}, caller)
          const answer = await client.read(principal.id, principal.roles, type, key)
          tally.reads++
          if (principal.kind === "role") report.roleTypePairs.add(principal.roles[0] + " " + type)
          const actual = answer.status === 200 ? true : (answer.status === 404 && answer.code === "object.not_found") || (answer.status === 403 && answer.code === "authz.denied") ? false : undefined
          if (actual === undefined || expected !== actual || claimed !== actual)
            report.mismatches.push("round " + round + " · " + principal.id + " [" + principal.roles.join(",") + "] read " + type + " · installed rules " + expected + " · relation " + claimed + " · cell " + answer.status + " " + answer.code)
        }
      }
      for (const type of types) for (const field of type.fields.filter(item => item.markings.length)) {
        const planted = await plant(type.id, field.id), key = planted?.key ?? rows.get(type.id)
        if (!key) { report.unprobed.push("round " + round + " · " + type.id + "." + field.id); continue }
        if (planted) tally.planted++
        const seen = await client.read(seeders[0], roles, type.id, key)
        if (field.id !== "label" && !(field.id in (seen.values ?? {}))) { report.unprobed.push("round " + round + " · " + type.id + "." + field.id + " holds no value"); continue }
        for (const principal of principals) {
          const who = "round " + round + " · " + principal.id + " [" + principal.roles.join(",") + "] ", caller = "user:" + principal.id
          const readable = oracle.reads(type.id, principal.roles, seen.values ?? {}, caller)
          const cleared = readable && field.markings.every(marking => oracle.clears("reveal", marking, principal.roles))
          const stated = readable && field.markings.every(marking => admits(relation, principal.roles, "reveal", marking, {}, caller) === true)
          const answer = await client.read(principal.id, principal.roles, type.id, key)
          const masked = (answer.data.masked as Record<string, { revealable?: boolean }> | undefined)?.[field.id]
          if (readable && (!masked || masked.revealable !== cleared) || planted && JSON.stringify(answer.data).includes(planted.secret))
            report.mismatches.push(who + "sees " + type.id + "." + field.id + " as " + JSON.stringify(answer.data.values) + " · mask " + JSON.stringify(masked) + " · may reveal " + cleared)
          else if (masked) tally.masked++
          const result = await client.reveal(principal.id, principal.roles, type.id, key, field.id, seen.version)
          const opened = result.status === 200 ? true : result.status === 403 && result.code === "authz.denied" ? false : undefined
          tally.reveals++
          if (opened) tally.revealed++
          else if (readable) tally.revealRefusals++
          if (opened !== cleared || stated !== cleared || opened && planted && !JSON.stringify(result.data).includes(planted.secret))
            report.mismatches.push(who + "reveal " + type.id + "." + field.id + " · installed rules " + cleared + " · relation " + stated + " · cell " + result.status + " " + result.code)
        }
      }
    }
  } finally {
    await host.close()
    await rm(home, { recursive: true, force: true })
  }
  for (const name of ["constrainedCells", "primaryRefusals", "secondRefusals", "unclearedRefusals", "workflowRefusals", "planted", "masked", "revealed", "revealRefusals"] as const)
    if (!tally[name]) report.unexpected.push("no probe reached " + name)
  return report
}

if (import.meta.main) {
  const report = await accessProperty()
  for (const line of report.log) console.log("op " + line)
  console.log(Object.entries(report.tally).map(([name, count]) => name + " " + count).join(" · "))
  console.log("role×action pairs " + report.roleActionPairs.size + " · role×object type pairs " + report.roleTypePairs.size)
  for (const [why, count] of report.skips) console.log("skipped " + count + " · " + why)
  for (const line of report.publishRefused) console.log("publish refused · " + line)
  for (const line of report.unprobed) console.log("no record to reveal · " + line)
  for (const line of report.unexpected.slice(0, 40)) console.log("UNEXPECTED · " + line)
  for (const line of report.mismatches.slice(0, 40)) console.log("MISMATCH · " + line)
  for (const line of report.surfaceMismatches.slice(0, 40)) console.log("SHOWN · " + line)
  console.log("relation mismatches " + report.mismatches.length + " · surface mismatches " + report.surfaceMismatches.length + " · unexpected " + report.unexpected.length)
  if (report.mismatches.length || report.surfaceMismatches.length || report.unexpected.length) process.exitCode = 1
}
