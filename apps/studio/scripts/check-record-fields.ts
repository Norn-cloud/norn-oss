import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { AppDesign, AppField, Comparison } from "../exact/blueprint.ts"
import { amountOf, currencies, fieldEntry, fieldGap, fieldParts, storedValue, typedSamples } from "../exact/record-fields.ts"
import { holdsForRecord, matchesRecord, supportsComparison } from "../exact/record-model.ts"
import { currencyDigits } from "../exact/work-items.ts"
import { exclusions } from "./studio-examples.ts"
import { observeCases } from "./studio-trace.ts"
import { actorOf } from "./studio-scenario.ts"

type Rule = AppDesign["model"]["rules"][number]
type Row = Record<string, string>

const engine = readFileSync(join(import.meta.dir, "../../../crates/norn-ir/src/entity_v2/property.rs"), "utf8")
const listed = new Set([.../ISO_4217[^=]*= &?\[([^\]]*)\]/.exec(engine)![1]!.matchAll(/"([A-Z]{3})"/g)].map(match => match[1]!))
const seed = Number(process.env.SEED ?? 1)
let state = seed >>> 0
const random = (below: number) => {
  state = state + 0x6d2b79f5 >>> 0
  let mixed = Math.imul(state ^ state >>> 15, state | 1)
  mixed ^= mixed + Math.imul(mixed ^ mixed >>> 7, mixed | 61)
  return ((mixed ^ mixed >>> 14) >>> 0) % below
}
const pick = <T>(items: readonly T[]) => items[random(items.length)]!
const people = [{ id: "ana", roles: ["editor"] }, { id: "ben", roles: ["editor"] }]
const named = people.map(person => actorOf(person.id))

const fields: AppField[] = [
  { key: "price", label: "Price", kind: "money", required: true },
  { key: "quote", label: "Quote", kind: "money", required: false },
  { key: "fee", label: "Fee", kind: "money", required: true, currency: "EUR" },
  { key: "cap", label: "Cap", kind: "money", required: false, currency: "EUR" },
  { key: "coins", label: "Coins", kind: "money", required: true, currency: "JPY" },
  { key: "owner", label: "Owner", kind: "person", required: true },
  { key: "helper", label: "Helper", kind: "person", required: false },
  { key: "origin", label: "Origin", kind: "link", required: false, target: "company_origin" },
  { key: "parts", label: "Parts", kind: "link", required: false, many: true, target: "company_origin" },
]
const amounts = (field: AppField) => field.currency ? [field.currency] : ["EUR", "USD", "KWD", "JPY"]
function value(field: AppField): string {
  if (!field.required && !random(4)) return ""
  if (field.kind === "person") return pick(named)
  if (field.kind === "link") return field.many ? ["LINK-1", "LINK-2", "LINK-3"].slice(0, 1 + random(3)).join(",") : "LINK-1"
  const currency = pick(amounts(field)), digits = currencyDigits(currency), whole = pick(["0", "1", "99", "100", "101", "1000000000"])
  const fraction = digits && whole !== "1000000000" && random(2) ? "." + pick(["0", "9", "01", "99", "999"].filter(part => part.length <= digits)) : ""
  return (whole !== "0" && random(6) === 0 ? "-" : "") + whole + fraction + (field.currency ? "" : " " + currency)
}

for (const code of currencies) assert.ok(listed.has(code), code + " is offered in Studio but the engine refuses it")
for (let turn = 0; turn < 4000; turn++) {
  const field = pick(fields), text = pick([value(field), ...typedSamples(field, field.kind === "money" ? [value({ ...field, required: true })] : [])])
  if (fieldGap(field, text)) continue
  const entry = fieldEntry(field, text), parts = fieldParts(field)
  assert.deepEqual(Object.keys(entry).sort(), parts.map(part => part.name).sort(), "every stored part is written")
  for (const part of parts) assert.ok(part.optional || entry[part.name] !== null, field.key + " wrote nothing into a required part")
  assert.equal(storedValue(field, entry), text, "what is stored reads back as it was entered")
  const amount = entry[field.key]
  if (field.kind === "money" && typeof amount === "string" && !amount.includes("."))
    assert.deepEqual(amountOf(field, storedValue(field, { ...entry, [field.key]: Number(amount) })), amountOf(field, text), "a whole amount read back as a number keeps its value")
  if (field.kind === "money" && text) assert.equal(amountOf(field, text)?.currency, field.currency ?? text.slice(-3))
}

const operators: Comparison["operator"][] = ["present", "eq", "ne", "gt", "ge", "lt", "le"]
function comparison(): Comparison {
  const field = pick(fields), operator = pick(operators.filter(item => supportsComparison(field.kind, item)))
  if (operator === "present") return { field: field.key, operator, value: "" }
  const peers = fields.filter(peer => peer.key !== field.key && peer.kind === field.kind && !(peer.currency && field.currency && peer.currency !== field.currency))
  return peers.length && random(3) === 0 ? { field: field.key, operator, value: pick(peers).key, other: true } : { field: field.key, operator, value: value({ ...field, required: true }) }
}
let apart = 0
for (let round = 0; round < 4000; round++) {
  const test = comparison(), field = fields.find(item => item.key === test.field)!, other = fields.find(item => test.other && item.key === test.value)
  if (field.kind !== "money" || test.operator === "present") continue
  const row = Object.fromEntries(fields.map(item => [item.key, value({ ...item, required: true })]))
  const stored = Object.assign({}, ...fields.map(item => fieldEntry(item, row[item.key]!)))
  if (amountOf(field, row[field.key])!.currency === (other ? amountOf(other, row[other.key]) : amountOf(field, test.value))!.currency) continue
  assert.ok(holdsForRecord(fields, stored, test) && !matchesRecord(fields, stored, test), "a limit reaches only amounts in its own currency " + JSON.stringify({ seed, test, row }))
  apart++
}
assert.ok(apart > 100, "few sampled comparisons crossed currencies")

function allowed(app: AppDesign, rule: Rule, row: Row, user: string) {
  const stored = Object.assign({}, ...fields.map(field => fieldEntry(field, row[field.key]!)))
  if (!(rule.when ?? []).every(test => matchesRecord(fields, stored, test))) return true
  return rule.kind ? !exclusions(app, rule.on, row, "", "", people.map(person => person.id)).has(user) : holdsForRecord(fields, stored, rule)
}

let compared = 0
if (process.argv.includes("--engine")) for (let round = 0; round < 6; round++) {
  const rules = Array.from({ length: 12 }, (_, index): Rule => ({
    key: "rule_" + index, label: "Rule " + index, on: "step_" + index, ...comparison(),
    ...(random(4) ? {} : { kind: pick(["different_person", "only_person"] as const), field: pick(["owner", "helper"]), operator: "present" as const, value: "", other: undefined }),
    ...(random(3) ? {} : { when: [comparison()] }),
  })).map(rule => JSON.parse(JSON.stringify(rule)) as Rule)
  const app: AppDesign = {
    id: "typed", source: "company_typed", name: "Typed", title: "Typed", space: "Checks", kind: "records", size: 12, accent: "indigo", pipeline: null, destinations: {},
    bindings: { editor: "company_typed_editor" },
    model: { fields, roles: [{ key: "editor", label: "Editor", create: true, edit: true }], rules, initial: "draft",
      steps: rules.map((_, index) => ({ key: "step_" + index, label: "Step " + index, from: "draft", to: "done_" + index, role: "editor", independent: false })) },
  }
  const trials = rules.flatMap(rule => Array.from({ length: 12 }, () => ({ rule, user: pick(people).id, row: Object.fromEntries(fields.map(field => [field.key, value(field)])) })))
  const seen = observeCases(app, trials.map(({ rule, user, row }) => [
    { action: "create", user, expect: "ok", values: { reference: "sample", ...row } }, { action: rule.on, user, expect: "ok", values: { previous: "1" } },
  ]), people)
  for (const [index, { rule, user, row }] of trials.entries()) {
    const [created, decided] = seen[index]!, expected = allowed(app, rule, row, user), detail = JSON.stringify({ seed, rule, row, user, created, decided })
    assert.equal(created!.outcome, "allowed", "a valid record was refused " + detail)
    assert.equal(decided!.outcome, expected ? "allowed" : "refused", "Studio and the engine disagree " + detail)
    if (!expected) assert.equal(decided!.code, "company_typed." + rule.key, detail)
    compared++
  }
}
console.log(`Record field checks passed: ${currencies.length} currencies known to the engine, 4000 sampled values read back, ${apart} comparisons across currencies limit nothing${compared ? `, ${compared} sampled rule decisions equal to the engine's` : ""} (seed ${seed}).`)
