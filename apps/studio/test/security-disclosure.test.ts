import { expect, test } from "bun:test"
import { existsSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { securityDomain } from "../exact/security-model.ts"
import { disclosurePreview } from "../scripts/security-disclosure.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"

const pinned = join(homedir(), ".cache/norn-tools/cli-b60067dbcc")
if (existsSync(join(pinned, "norn")) || !Bun.which("norn", { PATH: process.env.PATH ?? "" }))
  process.env.PATH = pinned + ":" + (process.env.PATH ?? "")

function project() {
  const result = projectOf([makeDesign("records", "Requests", "Operations", "requests")])
  const object = result.objects[0]!
  object.model.fields.push({ key: "account", label: "Account", kind: "text", required: false })
  result.duties.push({ id: "duty_auditor", label: "Auditor" }, { id: "duty_nobody", label: "Nobody" })
  const declarations: DraftDeclaration[] = [
    { kind: "marking", id: "account_number", spec: { label: "Account number", severity: "high", mask: { kind: "redacted" },
      fields: [{ object: "Record", field: "account" }], confidentialOutcomes: [] } },
    { kind: "policy", id: "auditors", spec: { label: "Auditors", readers: ["duty_auditor"], grants: [],
      reveal: [{ role: "duty_auditor", marking: "account_number" }], declassify: [] } },
  ]
  securityDomain(result, object.source).declarations.push(...declarations)
  return { project: result, source: object.source }
}

const values = { name: "Alpha supplies", account: "GB29NWBK60161331926819" }
const byField = (preview: Awaited<ReturnType<typeof disclosurePreview>>) => new Map(preview.fields.map(field => [field.field, field]))

test("reviewer sees the name but only the engine mask for a marked account", () => {
  const { project: draft, source } = project()
  const preview = disclosurePreview(draft, source, "company_requests_reviewer", values)
  const fields = byField(preview)
  expect(preview.readable).toBe(true)
  expect(fields.get("name")).toMatchObject({ result: "visible", shown: "Alpha supplies", marking: "" })
  expect(fields.get("account")).toMatchObject({ result: "masked", marking: "Account number" })
  expect(fields.get("account")!.shown).not.toBe(values.account)
  expect(fields.get("account")!.shown.length).toBeGreaterThan(0)
  expect(preview.lines).toContain("Account · masked (" + fields.get("account")!.shown + ") · Reviewer cannot reveal it")
}, 60_000)

test("auditor reads the mask and reveals the account on explicit request", () => {
  const { project: draft, source } = project()
  const preview = disclosurePreview(draft, source, "duty_auditor", values)
  const account = byField(preview).get("account")!
  expect(preview.readable).toBe(true)
  expect(account).toMatchObject({ result: "revealed", shown: values.account })
  expect(preview.lines.find(line => line.startsWith("Account · masked ("))).toEndWith(" · Auditor can reveal it on request")
}, 60_000)

test("a duty without access is refused every field", () => {
  const { project: draft, source } = project()
  const preview = disclosurePreview(draft, source, "duty_nobody", values)
  expect(preview.readable).toBe(false)
  expect(preview.fields.every(field => field.result === "refused" && field.shown === "")).toBe(true)
  expect(preview.lines[0]).toBe("Nobody cannot read Requests records.")
}, 60_000)

test("sample values are validated before the engine runs", () => {
  const { project: draft, source } = project()
  expect(() => disclosurePreview(draft, source, "duty_auditor", { name: "Alpha", account: "x".repeat(121) })).toThrow("Enter a valid value for Account.")
  expect(() => disclosurePreview(draft, source, "duty_auditor", { name: "Alpha\u0007", account: "" })).toThrow("Enter a valid value for Name.")
  expect(() => disclosurePreview(draft, source, "duty_auditor", { name: "Alpha" })).toThrow("missing account")
  expect(() => disclosurePreview(draft, source, "duty_unknown", values)).toThrow("Choose a company duty to preview.")
})
