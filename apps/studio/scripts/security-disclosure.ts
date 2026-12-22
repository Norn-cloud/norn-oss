import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { Blueprint, CompanyObject } from "../exact/blueprint.ts"
import { isRecordDate, isRecordInteger, recordTextFits } from "../exact/record-model.ts"
import { recordAccess } from "../exact/records.ts"
import { dutyName, readSecurity } from "../exact/security-model.ts"
import { modelProgram } from "./model-source.ts"
import { nativeCli } from "./native-cli.ts"
import { securityLowering } from "./security-source.ts"

export type DisclosureResult = "visible" | "masked" | "revealed" | "refused"
export type DisclosureField = { field: string; label: string; marking: string; result: DisclosureResult; shown: string }
export type DisclosurePreview = { readable: boolean; fields: DisclosureField[]; lines: string[] }

type StepReport = { step?: number; op?: string; passed?: boolean; error?: string }
type Sample = string | number | boolean

const controls = /[\x00-\x1f\x7f\u2028\u2029\u202a-\u202e\u2066-\u2069]/
const reference = "studio-preview-1"
const purpose = "Studio disclosure preview"
function fail(message: string): never { throw Error(message) }

function sampleInput(object: CompanyObject, values: Record<string, string>) {
  if (!values || typeof values !== "object" || Array.isArray(values)) fail("Sample values must be a field map.")
  const fields = object.model.fields
  const keys = fields.map(field => field.key)
  const missing = keys.filter(key => !Object.hasOwn(values, key))
  const extra = Object.keys(values).filter(key => !keys.includes(key))
  if (missing.length || extra.length) fail(`Sample values must contain exactly ${keys.join(", ")}${missing.length ? `; missing ${missing.join(", ")}` : ""}${extra.length ? `; remove ${extra.join(", ")}` : ""}.`)
  const input: Record<string, Sample> = {}
  for (const field of fields) {
    const raw = values[field.key]
    if (typeof raw !== "string") fail(`Value ${field.key} must be text.`)
    if (field.kind === "text") {
      if (!recordTextFits(raw) || controls.test(raw) || (field.required && !raw.trim())) fail(`Enter a valid value for ${field.label}.`)
      input[field.key] = raw
    } else if (field.kind === "int") {
      if (!isRecordInteger(raw)) fail(`Enter a whole number for ${field.label}.`)
      input[field.key] = Number(raw)
    } else if (field.kind === "bool") {
      if (raw !== "true" && raw !== "false") fail(`Enter true or false for ${field.label}.`)
      input[field.key] = raw === "true"
    } else {
      if (!isRecordDate(raw)) fail(`Enter a real YYYY-MM-DD date for ${field.label}.`)
      input[field.key] = raw
    }
  }
  return input
}

function authorDuty(project: Blueprint, object: CompanyObject) {
  const create = object.source + ".create"
  const generated = recordAccess(object).actions.find(action => action.key === "create")?.roles[0]
  const granted = readSecurity(project).policies.filter(policy => policy.namespace === object.source)
    .flatMap(policy => policy.spec.grants.filter(grant => grant.action === create && !grant.when?.length).map(grant => grant.role))[0]
  return generated ?? granted ?? fail("Give a duty permission to create " + object.name + " before previewing disclosure.")
}

export function runScenario(source: string, steps: unknown[]): StepReport[] {
  const staging = mkdtempSync(join(tmpdir(), "norn-disclosure-"))
  try {
    writeFileSync(join(staging, "model.ts"), source, { mode: 0o600, flag: "wx" })
    writeFileSync(join(staging, "scenario.json"), JSON.stringify({
      name: "studio-disclosure-preview", org: "org_demo", env: "dev", pack: { source: "./model.ts" }, steps,
    }), { mode: 0o600, flag: "wx" })
    const result = Bun.spawnSync([nativeCli(), "test", "--foundation", "--json", join(staging, "scenario.json")], { cwd: staging, timeout: 30_000 })
    const stdout = result.stdout.toString()
    const detail = () => (result.stderr.toString() || stdout).replaceAll(staging, "scratch").trim().slice(0, 1000)
    let report: { scenarios?: { steps?: StepReport[] }[] }
    try { report = JSON.parse(stdout) }
    catch { return fail(`Disclosure preview failed: ${detail()}`) }
    const reported = report.scenarios?.[0]?.steps
    if (!Array.isArray(reported) || reported.length !== steps.length) fail(`Disclosure preview did not report every step: ${detail()}`)
    return reported
  } finally {
    rmSync(staging, { recursive: true, force: true })
  }
}

const refusal = /refused \(\d{3}\)|object\.not_found/

function maskedValue(error: string, field: string) {
  const prefix = `fields assertion failed: field \`${field}\` mismatch: expected `
  if (!error.startsWith(prefix)) return null
  const got = error.lastIndexOf(", got ")
  if (got < prefix.length) return null
  const raw = error.slice(got + 6).trim()
  try {
    const value: unknown = JSON.parse(raw)
    return value === null ? "" : typeof value === "string" ? value : JSON.stringify(value)
  } catch { return raw }
}

export function disclosurePreview(project: Blueprint, source: string, role: string, values: Record<string, string>): DisclosurePreview {
  const object = project.objects.find(item => item.kind === "records" && item.source === source)
  if (!object) fail("Choose a record object to preview.")
  const duty = project.duties.find(item => item.id === role)
  if (!duty) fail("Choose a company duty to preview.")
  const input = sampleInput(object, values)
  const author = authorDuty(project, object)
  const markings = readSecurity(project).markings.filter(marking => marking.namespace === source)
  const markingOf = (field: string) => markings.find(marking => marking.spec.fields.some(item => item.object === "Record" && item.field === field))
  const program = modelProgram(project.objects.filter(item => item.kind === "records"), securityLowering(project))
  const type = source + ".Record"
  const reader = { userId: "studio-preview-reader", roles: [role] }
  const steps: unknown[] = [{
    op: "action", actionId: source + ".create", idempotencyKey: "studio-step-1",
    actor: { userId: "studio-preview-author", roles: [author] },
    input: { ids: object.history ? { record: reference, event: reference + "-1" } : { record: reference }, input: { reference, ...input } },
    expect: { ok: true },
  }]
  const plan = object.model.fields.map(field => {
    const read = steps.push({ op: "get_object", type, id: reference, actor: reader, expect: { ok: true, fields: { [field.key]: input[field.key] } } }) - 1
    const marking = markingOf(field.key)
    const reveal = marking ? steps.push({
      op: "reveal", type, id: reference, property: field.key, purpose, idempotencyKey: `studio-reveal-${read}`,
      actor: reader, expectValue: input[field.key], expect: { ok: true },
    }) - 1 : -1
    return { field, marking, read, reveal }
  })
  const reported = runScenario(program, steps)
  const created = reported[0]!
  if (!created.passed) fail(`The sample ${object.name} record could not be created: ${(created.error ?? "no reason given").slice(0, 400)}`)
  const masks = new Map<string, string>()
  const fields = plan.map(({ field, marking, read, reveal }): DisclosureField => {
    const plain = String(input[field.key])
    const base = { field: field.key, label: field.label, marking: marking?.spec.label ?? "" }
    const got = reported[read]!
    if (got.passed) return { ...base, result: "visible", shown: plain }
    const error = got.error ?? ""
    if (refusal.test(error)) return { ...base, result: "refused", shown: "" }
    const masked = maskedValue(error, field.key)
    if (masked === null) fail(`The engine returned an unexpected result for ${field.label}: ${error.slice(0, 400)}`)
    masks.set(field.key, masked)
    if (reveal >= 0 && reported[reveal]!.passed) return { ...base, result: "revealed", shown: plain }
    return { ...base, result: "masked", shown: masked }
  })
  const readable = fields.some(field => field.result !== "refused")
  const lines = [
    ...(readable ? [] : [dutyName(project, duty.id) + " cannot read " + object.name + " records."]),
    ...fields.map(field => {
      if (field.result === "visible") return field.label + " · visible"
      if (field.result === "refused") return field.label + " · refused"
      const masked = field.label + " · masked (" + masks.get(field.field) + ")"
      if (field.result === "revealed") return masked + " · " + dutyName(project, duty.id) + " can reveal it on request"
      return masked + (field.marking ? " · " + dutyName(project, duty.id) + " cannot reveal it" : "")
    }),
  ]
  return { readable, fields, lines }
}
