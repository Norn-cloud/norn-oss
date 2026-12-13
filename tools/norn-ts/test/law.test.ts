import { describe, expect, test } from "bun:test"
import { readFileSync, mkdtempSync, writeFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { pathToFileURL } from "node:url"
import { L } from "../src/builder/index.ts"
import { canonicalJson, toJson } from "../src/canonical.ts"
import { compileDefinitionFiles, compileDefinitions } from "../src/native-compiler.ts"
import { fromStatement, toStatement, parseSentence, renderSentence, serializeStatement, parseStatement, renderCounterexample } from "../src/law-statement.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { renderDeontic } from "../src/builder/deontic.ts"
import type { CoreBlock, CoreLet, CoreOp, CoreProgram } from "../src/v2/core-wire.ts"
import { checker, CHECKER_PKG_ENV } from "./checker.ts"
if (!checker && process.env.CI) throw new Error(`${CHECKER_PKG_ENV} is required in CI`)
const ROOT = join(TOOL_ROOT, "..", "..", "fixtures/law-ir")
const goldens = JSON.parse(readFileSync(join(ROOT, "laws.json"), "utf8")) as Array<{ artifactId: string; name: string; version: string; payload: L.LawIR; dependencies: L.LawDef["dependencies"] }>
const statements = JSON.parse(readFileSync(join(ROOT, "statements.json"), "utf8")) as unknown[]
const options = { scope: { orgId: "org_demo", environmentId: "dev" }, sourcePath: "fixtures/law-ir/laws.source.ts" }
const compileAt = (path: string, sourcePath: string) => compileDefinitions(path, { scope: options.scope, sourcePath })
const ok = <R extends { readonly ok: boolean }>(result: R): Extract<R, { ok: true }> => { if (!result.ok) throw new Error(JSON.stringify((result as { diagnostics?: unknown }).diagnostics)); return result as Extract<R, { ok: true }> }
const inTmp = <T>(prefix: string, use: (dir: string) => T, base = tmpdir()): T => { const dir = mkdtempSync(join(base, prefix)); try { return use(dir) } finally { rmSync(dir, { recursive: true, force: true }) } }
const badLaw = (law: L.LawIR) => L.law({ id: "erpnext.bad.law", title: "Bad", version: "0.1.0", law, dependencies: [] })
const boolConst = (value: boolean): CoreProgram => ({ params: [], body: { lets: [{ id: 0, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value } } }], result: 0 } }), boolRead = (property: string, alias = "self"): CoreProgram => ({ params: [], body: { lets: [{ id: 0, ty: { kind: "bool" }, op: { kind: "read", path: { alias: alias as "self", property } } }], result: 0 } }), q = (v: unknown) => JSON.stringify(toJson(v))
const intRange = { kind: "int" as const, lo: "-9223372036854775808" as const, hi: "9223372036854775807" as const }
const intZero = { kind: "int" as const, lo: 0, hi: 0 }
const amountRec = { kind: "record" as const, members: { amount: intRange } }
const intCmp = (property: string, fun: "eq" | "ne" | "lt" | "le" | "gt" | "ge", value: number | `${bigint}`): CoreProgram => ({ params: [], body: { lets: [{ id: 0, ty: intRange, op: { kind: "read", path: { alias: "self", property } } }, { id: 1, ty: { kind: "int", lo: value, hi: value }, op: { kind: "const", value: { kind: "int", value } } }, { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun, lhs: 0, rhs: 1 } }], result: 2 } })
const textEq = (property: string, value: string): CoreProgram => ({ params: [], body: { lets: [{ id: 0, ty: { kind: "text", maxBytes: 65536 }, op: { kind: "read", path: { alias: "self", property } } }, { id: 1, ty: { kind: "text", maxBytes: Buffer.byteLength(value, "utf8") }, op: { kind: "const", value: { kind: "text", value } } }, { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun: "eq", lhs: 0, rhs: 1 } }], result: 2 } })
const enumCmp = (property: string, values: string[], fun: "eq" | "ne", lit: string): CoreProgram => ({ params: [], body: { lets: [{ id: 0, ty: { kind: "enum", values }, op: { kind: "read", path: { alias: "self", property } } }, { id: 1, ty: { kind: "enum", values: [lit] }, op: { kind: "const", value: { kind: "enum", value: lit } } }, { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun, lhs: 0, rhs: 1 } }], result: 2 } })
const amountListLets = (base: number, a: string, b: string): CoreLet[] => [{ id: base, ty: intRange, op: { kind: "read", path: { alias: "self", property: a } } }, { id: base + 1, ty: amountRec, op: { kind: "record", fields: { amount: base } } }, { id: base + 2, ty: intRange, op: { kind: "read", path: { alias: "self", property: b } } }, { id: base + 3, ty: amountRec, op: { kind: "record", fields: { amount: base + 2 } } }, { id: base + 4, ty: { kind: "list", elem: amountRec, maxLen: 2 }, op: { kind: "list", items: [base + 1, base + 3] } }]
const sumAmountEq = (a: string, b: string, rhs: Omit<CoreLet, "id">): CoreLet[] => [...amountListLets(0, a, b), { id: 5, ...rhs }, { id: 6, ty: { kind: "bool" }, op: { kind: "tally", list: 4, measure: { kind: "sum-compare", field: "amount", cmp: "equal", rhs: 5 } } }]
const sampleLaw = (overrides: Partial<L.LawIR> = {}): L.LawIR => ({ lawVersion: "0.1", id: "erpnext.no_unpaid_ship", owner: "erpnext.controls", severity: "error", rationale: "No order ships unpaid.", provenance: { source: "authoring_sdk", sourcePath: "fixtures/law-ir/laws.source.ts" }, scope: { root: { kind: "app", id: "erpnext" }, objectTypes: ["erpnext.SalesOrder"] }, subject: "erpnext.SalesOrder", modality: { kind: "never" }, response: { kind: "predicate", expression: boolConst(false) }, ...overrides })
type LetMap = ReadonlyMap<number, CoreLet>
type ScopedLet = { readonly m: LetMap; readonly id: number }
const letMap = (block: CoreBlock, outer?: LetMap): LetMap => { const m = new Map(outer); for (const l of block.lets) m.set(l.id, l); return m }
const expectOp = <K extends CoreOp["kind"]>(l: CoreLet | undefined, kind: K): Extract<CoreOp, { kind: K }> => { expect(l?.op.kind).toBe(kind); return l!.op as Extract<CoreOp, { kind: K }> }
const opDeps = (op: CoreOp): number[] => Object.entries(op).flatMap(([k, v]) => k === "acc" || k === "elem" || k === "scale" || k === "count" ? [] : typeof v === "number" ? [v] : Array.isArray(v) ? v.filter((x): x is number => typeof x === "number") : (k === "fields" || k === "filter" || k === "measure") && v && typeof v === "object" ? Object.values(v).filter((x): x is number => typeof x === "number") : [])
const reachable = (m: LetMap, root: number, seen = new Set<number>()): CoreLet[] => {
  if (seen.has(root)) return []; seen.add(root); const l = m.get(root); if (!l) return []
  const nested: ScopedLet[] = l.op.kind === "if" ? [{ m: letMap(l.op.then, m), id: l.op.then.result }, { m: letMap(l.op.otherwise, m), id: l.op.otherwise.result }] : l.op.kind === "fold" ? [{ m: letMap(l.op.step, m), id: l.op.step.result }] : []
  return [l, ...opDeps(l.op).flatMap((id) => reachable(m, id, seen)), ...nested.flatMap((r) => reachable(r.m, r.id, seen))]
}
const isConstBool = (b: CoreBlock, outer: LetMap, value: boolean): boolean => {
  const r = letMap(b, outer).get(b.result)
  return b.lets.every((l) => l.id === b.result) && r?.op.kind === "const" && r.op.value.kind === "bool" && r.op.value.value === value
}
const logicalParts = (m: LetMap, id: number, mode: "and" | "or"): ScopedLet[] => {
  const l = m.get(id)
  if (l?.ty.kind === "bool" && l.op.kind === "if" && mode === "and" && isConstBool(l.op.otherwise, m, false)) return [...logicalParts(m, l.op.cond, "and"), ...logicalParts(letMap(l.op.then, m), l.op.then.result, "and")]
  if (l?.ty.kind === "bool" && l.op.kind === "if" && mode === "or" && isConstBool(l.op.then, m, true)) return [...logicalParts(m, l.op.cond, "or"), ...logicalParts(letMap(l.op.otherwise, m), l.op.otherwise.result, "or")]
  return [{ m, id }]
}
const assertDaysBetweenLe = ({ m, id }: ScopedLet, startProp: string, endProp: string, maxDays: number) => {
  const cmp = m.get(id)!, bin = expectOp(cmp, "bin"), days = m.get(bin.lhs)!, db = expectOp(days, "days-between"), from = m.get(db.from)!, to = m.get(db.to)!
  expect([cmp.ty, bin.fun, m.get(bin.rhs)?.op, days.ty, from.ty, from.op, to.ty, to.op]).toEqual([{ kind: "bool" }, "le", { kind: "const", value: { kind: "int", value: maxDays } }, { kind: "int", lo: -3652058, hi: 3652058 }, { kind: "date" }, { kind: "read", path: { alias: "self", property: startProp } }, { kind: "date" }, { kind: "read", path: { alias: "self", property: endProp } }])
}

test("TS, builder, LawIR and structured statement goldens are byte identical", () => {
  const compiled = ok(compileDefinitions(join(ROOT, "laws.source.ts"), options))
  expect(canonicalJson(compiled.artifacts)).toBe(canonicalJson(goldens))
  for (const [index, golden] of goldens.entries()) {
    const meta = { id: golden.artifactId, title: golden.name, version: golden.version, law: golden.payload, dependencies: golden.dependencies }
    expect(canonicalJson(L.lowerLaw(L.law(meta), options).artifact)).toBe(canonicalJson(golden))
    const statement = toStatement(golden.payload)
    expect(canonicalJson(JSON.parse(serializeStatement(statement)))).toBe(canonicalJson(statements[index]))
    expect(canonicalJson(fromStatement(parseStatement(serializeStatement(statement))))).toBe(canonicalJson(golden.payload))
    expect(fromStatement(parseSentence(renderSentence(statement), statement.metadata))).toEqual(golden.payload)
  }
  inTmp("printed-", (dir) => {
    const paths = goldens.map((golden, index) => { const source = join(dir, `law-${index}.ts`); writeFileSync(source, L.printLaw({ id: golden.artifactId, title: golden.name, version: golden.version, law: golden.payload, dependencies: golden.dependencies })); return source })
    for (const [index, result] of compileDefinitionFiles(paths, options).map(ok).entries()) expect(canonicalJson(result.artifacts[0])).toBe(canonicalJson(goldens[index]))
  }, ROOT)
  if (checker) {
    const entities = JSON.parse(readFileSync(join(ROOT, "entities.json"), "utf8")) as unknown[]
    const checked = checker.checkArtifactSet([...entities, ...compiled.artifacts])
    expect(checked.diagnostics.diagnostics).toEqual([]); expect(checked.admitted).toBe(true)
  }
}, 30_000)

test("statement slots preserve typed CorePrograms, exact wide integers, delimiters, until, action, transition and deadline", () => {
  const base = sampleLaw({ condition: intCmp("amount", "gt", 0) })
  for (const expression of [intCmp("amount", "eq", "9007199254740993"), intCmp("amount", "eq", "9007199254740992"), textEq("label", "shall never, within 30 ms"), textEq("label", 'quoted "value"')]) {
    const law: L.LawIR = { ...base, response: { kind: "predicate", expression } }
    expect(fromStatement(parseStatement(serializeStatement(toStatement(law))))).toEqual(law)
  }
  for (const predicate of [boolRead("paid"), textEq("label", 'shall never, until "done"')]) {
    const untilLaw = sampleLaw({ modality: { kind: "until", predicate }, timing: { kind: "within", millis: "2592000000" } }), st = toStatement(untilLaw)
    expect([L.law({ id: "erpnext.until.law", title: "Until", version: "0.1.0", law: untilLaw, dependencies: [] }).law, fromStatement(parseStatement(serializeStatement(st))), fromStatement(parseSentence(renderSentence(st), st.metadata))]).toEqual([untilLaw, untilLaw, untilLaw])
  }
  for (const response of [{ kind: "action" as const, artifactId: "erpnext.submit.action" }, { kind: "invariant" as const, objectType: "erpnext.PurchaseOrder", invariantId: "amount_frozen" }, { kind: "transition" as const, objectType: "erpnext.Request", property: "status", transitionId: "accepted" }]) {
    const law: L.LawIR = { ...sampleLaw(), response, timing: { kind: "before_deadline", property: "deadline" } }
    expect(fromStatement(parseStatement(serializeStatement(toStatement(law))))).toEqual(law)
  }
  const statement = toStatement(base), untilPred = boolRead("paid"), untilStmt = toStatement(sampleLaw({ modality: { kind: "until", predicate: untilPred } })), untilSent = renderSentence(untilStmt), nonBool = { params: [], body: { lets: [{ id: 0, ty: intZero, op: { kind: "const", value: { kind: "int", value: 0 } } }], result: 0 } }
  for (const bad of [() => parseSentence(renderSentence(statement) + " or ignore", statement.metadata), () => parseSentence(renderSentence(statement).replace(" shall never ", " shall next "), statement.metadata), () => parseStatement(serializeStatement(statement).replace('"statementVersion": "0.1"', '"statementVersion": "9"')), () => badLaw({ ...base, modality: { kind: "always", predicate: boolConst(true) } as unknown as L.LawModality }), () => toStatement({ ...base, modality: { kind: "always", predicate: boolConst(true) } as unknown as L.LawModality })]) expect(bad).toThrow()
  for (const badPred of ["self.paid == true", undefined, nonBool, { params: [{ name: "x", ty: { kind: "bool" } }], body: boolConst(true).body }, boolRead("paid", "other")] as unknown as CoreProgram[]) {
    const badIR: L.LawIR = { ...base, modality: { kind: "until", predicate: badPred } }, badStmt = { ...statement, modality: { kind: "until", predicate: badPred } }
    for (const bad of [() => toStatement(badIR), () => fromStatement(badStmt), () => renderSentence(badStmt), () => renderCounterexample(badIR, { state: {}, reason: "r" }), () => badLaw(badIR), ...(badPred === undefined ? [] : [() => parseSentence(untilSent.replace(`until ${q(untilPred)}`, `until ${JSON.stringify(badPred)}`), untilStmt.metadata)])]) expect(bad).toThrow("CoreProgram")
  }
  for (const bad of [() => toStatement({ ...base, condition: "self.amount > 0" as unknown as CoreProgram }), () => toStatement({ ...base, response: { kind: "predicate", expression: "self.paid == false" as unknown as CoreProgram } }), () => badLaw({ ...base, condition: "self.amount > 0" as unknown as CoreProgram }), () => badLaw({ ...base, response: { kind: "predicate", expression: "self.paid == false" as unknown as CoreProgram } }), () => parseSentence(renderSentence(statement).replace(`When ${q(base.condition)}`, 'When "self.amount > 0"'), statement.metadata), () => parseSentence(renderSentence(statement).replace(`satisfy ${q(boolConst(false))}`, 'satisfy "self.paid == false"'), statement.metadata)]) expect(bad).toThrow("CoreProgram")
})

test("counterexamples quote the precise witness without proof claims", () => {
  for (const [law, expected] of [[sampleLaw(), [q(boolConst(false))]], [sampleLaw({ condition: intCmp("amount", "gt", 0), response: { kind: "predicate", expression: textEq("status", "shipped") } }), [q(intCmp("amount", "gt", 0)), q(textEq("status", "shipped"))]], [sampleLaw({ modality: { kind: "until", predicate: boolRead("paid") } }), [`until ${q(boolRead("paid"))}`]]] as const) {
    const rendered = renderCounterexample(law, { state: { status: "shipped", paid: false }, trace: ["submit", "ship"], reason: "An unpaid order reached shipped" })
    expect(rendered).toContain("An unpaid order reached shipped"); expect(rendered).toContain("submit → ship"); expect(rendered).toContain("erpnext.no_unpaid_ship")
    for (const token of expected) expect(rendered).toContain(token)
  }
})

test.skipIf(!process.env[CHECKER_PKG_ENV])("explain_uncovered_writer", async () => {
  const pkg = process.env[CHECKER_PKG_ENV]; if (!pkg) throw new Error(`${CHECKER_PKG_ENV} is required for explanation qualification`)
  const abi: unknown = await import(pathToFileURL(join(pkg, "norn_checker_wasm.js")).href)
  if (typeof abi !== "object" || abi === null || !("explainArtifactSet" in abi) || typeof abi.explainArtifactSet !== "function") throw new Error("The checker package must export explainArtifactSet")
  const entities: unknown = JSON.parse(readFileSync(join(ROOT, "entities.json"), "utf8")); if (!Array.isArray(entities)) throw new Error("Expected the law fixture's entity array")
  const response: unknown = JSON.parse(abi.explainArtifactSet(JSON.stringify([...entities, ...goldens]), "{}", "law", "erpnext.no_unpaid_ship", "{}"))
  expect(response).toMatchObject({ format: "norn/explain@2", admitted: true, diagnostics: [], report: { laws: [expect.objectContaining({ proof: "unknown", sourcePath: "fixtures/law-ir/laws.source.ts", whyUnknown: expect.arrayContaining([expect.objectContaining({ writer: expect.objectContaining({ kind: "transition", objectType: "erpnext.SalesOrder" }), footprint: expect.any(String), fix: expect.any(String) }), expect.objectContaining({ footprint: "migration", fix: expect.any(String) })]) })] } })
})

test("law exceptions never pass through a statement or render from two homes", () => {
  const law = sampleLaw()
  for (const condition of [boolConst(true), intCmp("total", "gt", 0)]) {
    const exception: L.LawException = { id: "exempt", overrides: law.id, condition, rationale: "exempt", source: { artifactId: "a", pointer: "" } }
    const excepted: L.LawIR = { ...law, exceptions: [exception] }, rule = { modality: "obligation", law: excepted, authorityId: "a", authorityVersion: "1", source: exception.source } as const
    expect(() => toStatement(excepted)).toThrow("cannot carry exceptions")
    expect(renderDeontic({ ...rule })).toContain(`EXCEPT "exempt" WHEN ${JSON.stringify(condition)}`)
    expect(() => renderDeontic({ ...rule, exceptions: [exception] })).toThrow("law.exception.two_homes")
    expect(() => L.law({ id: "erpnext.bad_ex.law", title: "Bad ex", version: "0.1.0", law: { ...law, exceptions: [{ ...exception, condition: "true" as unknown as CoreProgram }] }, dependencies: [] })).toThrow("CoreProgram")
  }
})

test("v1 Norn.law lowers typed CorePrograms and refuses legacy ZEN strings", () => inTmp("norn-law-v1-", (dir) => {
  const valid = join(dir, "valid.ts"), okResp = `response: { kind: "predicate", expression: ${JSON.stringify(boolConst(true))} }`
  writeFileSync(valid, `import { Schema } from "effect"\nimport { Norn } from "@norn/authoring"\nconst Entry = Schema.Struct({ status: Schema.Literals(["draft", "posted"]), debit: Schema.Int, credit: Schema.Int })\nconst TrueProgram: Norn.CoreProgram = { params: [], body: { lets: [{ id: 0, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value: true } } }], result: 0 } }\nexport const balanced = Norn.law({ id: "books.JournalEntry.balanced.law", title: "Balanced", version: "0.1.0", law: { id: "books.JournalEntry.balanced", lawVersion: "0.1", owner: "books", severity: "error", rationale: "A posted entry nets to zero.", provenance: { source: "authoring_sdk" }, scope: { root: { kind: "app", id: "books" }, objectTypes: ["books.JournalEntry"] }, subject: "books.JournalEntry", condition: Norn.expression(Entry, (self) => self.status === "posted"), modality: { kind: "always" }, response: { kind: "predicate", expression: Norn.expression(Entry, (self) => Norn.sum([{ amount: self.debit }, { amount: self.credit }].map((l) => l.amount)) === 0) }, exceptions: [{ id: "override", overrides: "books.JournalEntry.balanced", condition: TrueProgram, rationale: "override", source: { artifactId: "books.JournalEntry.balanced.law", pointer: "/payload/exceptions/0" } }] }, dependencies: [{ artifactId: "books.JournalEntry.entity", kind: "entity", version: "0.1.0", required: true }] })\nexport const held = Norn.law({ id: "books.JournalEntry.held.law", title: "Held", version: "0.1.0", law: { id: "books.JournalEntry.held", lawVersion: "0.1", owner: "books", severity: "error", rationale: "Hold until posted.", provenance: { source: "authoring_sdk" }, scope: { root: { kind: "app", id: "books" }, objectTypes: ["books.JournalEntry"] }, subject: "books.JournalEntry", modality: { kind: "until", predicate: TrueProgram }, response: { kind: "predicate", expression: TrueProgram } }, dependencies: [{ artifactId: "books.JournalEntry.entity", kind: "entity", version: "0.1.0", required: true }] })\n`)
  const compiled = ok(compileAt(valid, "valid.ts"))
  const law = (compiled.artifacts[0] as unknown as { payload: L.LawIR }).payload, held = (compiled.artifacts[1] as unknown as { payload: L.LawIR }).payload
  expect([law.condition, law.exceptions?.[0]?.condition, held.modality]).toEqual([enumCmp("status", ["draft", "posted"], "eq", "posted"), boolConst(true), { kind: "until", predicate: boolConst(true) }])
  expect(law.response).toEqual({ kind: "predicate", expression: { params: [], body: { lets: sumAmountEq("debit", "credit", { ty: intZero, op: { kind: "const", value: { kind: "int", value: 0 } } }), result: 6 } } })
  expect([compiled.sourceMap.find((s) => s.artifactId === "books.JournalEntry.balanced.law" && s.pointer === "/payload/response/expression")?.at.line, compiled.sourceMap.find((s) => s.artifactId === "books.JournalEntry.held.law" && s.pointer === "/payload/modality/predicate")?.at.line]).toEqual([5, 6])
  const printed = join(dir, "held-printed.ts"); writeFileSync(printed, L.printLaw({ id: "books.JournalEntry.held.law", title: "Held", version: "0.1.0", law: held, dependencies: [{ artifactId: "books.JournalEntry.entity", kind: "entity", version: "0.1.0", required: true }] }))
  const reprinted = compileAt(printed, "valid.ts"); expect(reprinted.ok && canonicalJson(reprinted.artifacts[0])).toBe(canonicalJson(compiled.artifacts[1]))
  const badCases = [
    ["raw-text", `condition: "self.status == 'posted'" as never, response: { kind: "predicate", expression: "self.debit == 0" as never }`], ["unsafe-zen", `condition: Norn.unsafeZen("self.status == 'posted'") as never, response: { kind: "predicate", expression: Norn.unsafeZen("self.debit == 0") as never }`],
    ["raw-exception", `${okResp}, exceptions: [{ id: "override", overrides: "books.bad", condition: "true" as never, rationale: "bad", source: { artifactId: "books.bad.law", pointer: "/payload/exceptions/0" } }]`], ["raw-until", `modality: { kind: "until", predicate: "self.status == 'posted'" as never }, ${okResp}`],
    ["unsafe-zen-until", `modality: { kind: "until", predicate: Norn.unsafeZen("self.status == 'posted'") as never }, ${okResp}`], ["missing-until-pred", `modality: { kind: "until" } as never, ${okResp}`],
    ["non-bool-until", `modality: { kind: "until", predicate: { params: [], body: { lets: [{ id: 0, ty: { kind: "int", lo: 0, hi: 0 }, op: { kind: "const", value: { kind: "int", value: 0 } } }], result: 0 } } as never }, ${okResp}`], ["non-self-until", `modality: { kind: "until", predicate: ${JSON.stringify(boolRead("paid", "other"))} as never }, ${okResp}`], ["always-with-pred", `modality: { kind: "always", predicate: ${JSON.stringify(boolConst(true))} } as never, ${okResp}`],
  ] as const
  for (const [name, fields] of badCases) {
    const legacy = join(dir, `${name}.ts`), mod = fields.includes("modality:") ? "" : 'modality: { kind: "always" }, '
    writeFileSync(legacy, `import { Norn } from "@norn/authoring"\nexport const bad = Norn.law({ id: "books.bad.law", title: "Bad", version: "0.1.0", law: { id: "books.bad", lawVersion: "0.1", owner: "books", severity: "error", rationale: "bad", provenance: { source: "authoring_sdk" }, scope: { root: { kind: "app", id: "books" }, objectTypes: ["books.JournalEntry"] }, subject: "books.JournalEntry", ${mod}${fields} }, dependencies: [] })\n`)
    const refused = compileAt(legacy, `${name}.ts`)
    expect([refused.ok, refused.ok ? [] : refused.diagnostics.map((d) => d.code)]).toEqual([false, expect.arrayContaining(["NORN-FLOW-LITERAL"])])
  }
}))

test("typed law lambdas compile to typed CorePrograms and lifecycle guards remain typed Core", () => {
  const compiled = ok(compileAt(join(TOOL_ROOT, "corpus/accept/law-closures.ts"), "corpus/accept/law-closures.ts"))
  const byId = new Map(compiled.artifacts.map((a) => [(a as { artifactId: string }).artifactId, a as { payload: Record<string, any> }]))
  const assertTwoRecordList = (m: LetMap, listId: number, reads: string[]) => {
    const list = m.get(listId)!, lo = expectOp(list, "list")
    expect([list.ty.kind, lo.items.length, [...new Set(reachable(m, listId).flatMap((l) => l.op.kind === "read" && l.op.path.alias === "self" ? [l.op.path.property] : []))].sort()]).toEqual(["list", 2, reads])
  }
  for (const [artifactId, line, check] of [
    ["books.JournalEntry.balanced.law", 59, (expr: CoreProgram) => {
      const parts = logicalParts(letMap(expr.body), expr.body.result, "and"); expect(parts).toHaveLength(5)
      const [cSum, cEvery, cNotSome, cDateGuard, cAddDays] = parts as [ScopedLet, ScopedLet, ScopedLet, ScopedLet, ScopedLet]
      const st = cSum.m.get(cSum.id)!, sto = expectOp(st, "tally"), sMeasure = sto.measure.kind === "sum-compare" ? sto.measure : null
      assertTwoRecordList(cSum.m, sto.list, ["credit", "debit"])
      expect([st.ty, sto.filter, sMeasure && { ...sMeasure, rhs: cSum.m.get(sMeasure.rhs)?.op }]).toEqual([{ kind: "bool" }, undefined, { kind: "sum-compare", field: "amount", cmp: "equal", rhs: { kind: "const", value: { kind: "int", value: 0 } } }])
      const ev = cEvery.m.get(cEvery.id)!, evo = expectOp(ev, "fold"), em = letMap(evo.step, cEvery.m), eand = expectOp(em.get(evo.step.result), "bin"), ene = expectOp(em.get(eand.rhs), "bin")
      assertTwoRecordList(cEvery.m, evo.list, ["credit", "debit"])
      expect([ev.ty, cEvery.m.get(evo.init)?.op, eand.fun, eand.lhs, ene.fun, em.get(ene.lhs)?.op, em.get(ene.rhs)?.op]).toEqual([{ kind: "bool" }, { kind: "const", value: { kind: "bool", value: true } }, "and", evo.acc, "ne", { kind: "field", record: evo.elem, field: "amount" }, { kind: "const", value: { kind: "int", value: 0 } }])
      const notOp = expectOp(cNotSome.m.get(cNotSome.id), "un"), some = cNotSome.m.get(notOp.arg)!, so = expectOp(some, "fold"), som = letMap(so.step, cNotSome.m), sor = expectOp(som.get(so.step.result), "bin")
      assertTwoRecordList(cNotSome.m, so.list, ["credit", "credit_sku", "debit", "debit_sku"])
      const voided = expectOp(cNotSome.m.get(so.list), "list").items.map((item) => { const rec = expectOp(cNotSome.m.get(item), "record"), sw = expectOp(cNotSome.m.get(rec.fields.voided!), "starts-with"); return [Object.keys(rec.fields).sort(), cNotSome.m.get(rec.fields.amount!)?.op, cNotSome.m.get(sw.text)?.op, cNotSome.m.get(sw.prefix)?.op] })
      expect(voided).toEqual([["debit", "debit_sku"], ["credit", "credit_sku"]].map(([amount, sku]) => [["amount", "voided"], { kind: "read", path: { alias: "self", property: amount } }, { kind: "read", path: { alias: "self", property: sku } }, { kind: "const", value: { kind: "text", value: "VOID-" } }]))
      const spredParts = logicalParts(som, sor.rhs, "and"); expect(spredParts).toHaveLength(2)
      const [voidRef, innerRef] = spredParts as [ScopedLet, ScopedLet]
      const voidField = voidRef.m.get(voidRef.id)!, inner = innerRef.m.get(innerRef.id)!, io = expectOp(inner, "fold"), ilist = expectOp(innerRef.m.get(io.list), "list"), im = letMap(io.step, innerRef.m), ior = expectOp(im.get(io.step.result), "bin"), ieq = expectOp(im.get(ior.rhs), "bin")
      expect([notOp.fun, some.ty, cNotSome.m.get(so.init)?.op, sor.fun, sor.lhs, voidField.ty, voidField.op]).toEqual(["not", { kind: "bool" }, { kind: "const", value: { kind: "bool", value: false } }, "or", so.acc, { kind: "bool" }, { kind: "field", record: so.elem, field: "voided" }])
      expect([inner.ty, io.elem !== so.elem, innerRef.m.get(io.init)?.op, ilist.items.map((i) => innerRef.m.get(i)?.op), ior.fun, ior.lhs, ieq.fun, im.get(ieq.lhs)?.op, ieq.rhs]).toEqual([{ kind: "bool" }, true, { kind: "const", value: { kind: "bool", value: false } }, [{ kind: "const", value: { kind: "int", value: 1 } }, { kind: "const", value: { kind: "int", value: 2 } }], "or", io.acc, "eq", { kind: "field", record: so.elem, field: "amount" }, io.elem])
      const guard = expectOp(cDateGuard.m.get(cDateGuard.id), "bin"), guardIssue = cDateGuard.m.get(guard.lhs)!, guardCap = cDateGuard.m.get(guard.rhs)!
      expect([guard.fun, guardIssue.ty, guardIssue.op, guardCap.ty, guardCap.op]).toEqual(["le", { kind: "date" }, { kind: "read", path: { alias: "self", property: "issue_date" } }, { kind: "date" }, { kind: "const", value: { kind: "date", value: "9999-12-01" } }])
      const ge = expectOp(cAddDays.m.get(cAddDays.id), "bin"), added = cAddDays.m.get(ge.lhs)!, addOp = expectOp(added, "add-days"), issue = cAddDays.m.get(addOp.date)!, due = cAddDays.m.get(ge.rhs)!
      expect([ge.fun, added.ty, issue.ty, issue.op, cAddDays.m.get(addOp.days)?.op, due.ty, due.op]).toEqual(["ge", { kind: "date" }, { kind: "date" }, { kind: "read", path: { alias: "self", property: "issue_date" } }, { kind: "const", value: { kind: "int", value: 30 } }, { kind: "date" }, { kind: "read", path: { alias: "self", property: "due_date" } }])
    }],
    ["books.JournalEntry.posting_window.law", 89, (expr: CoreProgram) => {
      const parts = logicalParts(letMap(expr.body), expr.body.result, "and"); expect(parts).toHaveLength(2)
      const [cCount, cDays] = parts as [ScopedLet, ScopedLet]
      const ge = expectOp(cCount.m.get(cCount.id), "bin"), ct = cCount.m.get(ge.lhs)!, cto = expectOp(ct, "tally"), lines = cCount.m.get(cto.list)!
      expect([ge.fun, cCount.m.get(ge.rhs)?.op, ct.ty, lines.ty.kind, lines.op, cto.measure, cto.filter && { ...cto.filter, rhs: cCount.m.get(cto.filter.rhs)?.op }]).toEqual(["ge", { kind: "const", value: { kind: "int", value: 2 } }, { kind: "int", lo: 0, hi: lines.ty.kind === "list" ? lines.ty.maxLen : -1 }, "list", { kind: "read", path: { alias: "self", property: "lines" } }, { kind: "count" }, { field: "amount", cmp: "not-equal", rhs: { kind: "const", value: { kind: "int", value: 0 } } }])
      assertDaysBetweenLe(cDays, "issue_date", "due_date", 90)
    }],
  ] as const) {
    const law = byId.get(artifactId)!.payload as L.LawIR
    expect([law.condition, law.response.kind]).toEqual([enumCmp("status", ["draft", "posted"], "eq", "posted"), "predicate"])
    check(L.assertLawCoreProgram(law.response.kind === "predicate" ? law.response.expression : null, artifactId))
    expect(compiled.sourceMap.some((s) => s.artifactId === artifactId && s.pointer === "/payload/response/expression" && s.at.line === line)).toBe(true)
  }
  expect(byId.get("books.JournalEntry.entity")!.payload.objectType.lifecycles[0].transitions[0].guards[0]).toEqual({ params: [], body: { lets: [{ id: 0, ty: intRange, op: { kind: "read", path: { alias: "self", property: "debit" } } }, { id: 1, ty: intZero, op: { kind: "const", value: { kind: "int", value: 0 } } }, { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun: "ne", lhs: 0, rhs: 1 } }], result: 2 } })
  if (checker) { const checked = checker.checkArtifactSet(compiled.artifacts); expect([checked.diagnostics.diagnostics, checked.admitted]).toEqual([[], true]) }
}, 30_000)

describe("law v2", () => {
  const source = "corpus/accept/law-v2.ts"
  const compiled = compileAt(join(TOOL_ROOT, source), source)
  const laws = () => { if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics)); return new Map(compiled.artifacts.filter((a) => (a as { kind: string }).kind === "law").map((a) => [(a as { artifactId: string }).artifactId, a as unknown as { payload: L.LawIR; dependencies: unknown; name: string; version: string }])) }

  test("ids, scope, owner, provenance, version and dependency are inferred", () => {
    const all = laws(), dep = [{ artifactId: "books.Invoice.entity", kind: "entity", version: "0.1.0", required: true }]
    const invMeta = { lawVersion: "0.1", owner: "books", provenance: { source: "authoring_sdk", sourcePath: source }, scope: { root: { kind: "entity", id: "books.Invoice" }, objectTypes: ["books.Invoice"] }, subject: "books.Invoice" } as const
    for (const [id, name, payload] of [
      ["books.Invoice.lines_add_up.law", "An issued invoice totals its net and tax.", {
        ...invMeta, id: "books.Invoice.lines_add_up", severity: "error", rationale: "An issued invoice totals its net and tax.",
        condition: enumCmp("status", ["draft", "issued", "paid"], "ne", "draft"), modality: { kind: "always" },
        response: { kind: "predicate", expression: { params: [], body: { lets: [...sumAmountEq("net", "tax", { ty: intRange, op: { kind: "read", path: { alias: "self", property: "total" } } }), { id: 21, ty: { kind: "bool" }, op: { kind: "if", cond: 6, then: { lets: [...amountListLets(7, "net", "tax"), { id: 12, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value: true } } }, { id: 19, ty: { kind: "bool" }, op: { kind: "fold", list: 11, init: 12, acc: 13, elem: 14, step: { lets: [{ id: 15, ty: intRange, op: { kind: "field", record: 14, field: "amount" } }, { id: 16, ty: intZero, op: { kind: "const", value: { kind: "int", value: 0 } } }, { id: 17, ty: { kind: "bool" }, op: { kind: "bin", fun: "gt", lhs: 15, rhs: 16 } }, { id: 18, ty: { kind: "bool" }, op: { kind: "bin", fun: "and", lhs: 13, rhs: 17 } }], result: 18 } } }], result: 19 }, otherwise: { lets: [{ id: 20, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value: false } } }], result: 20 } } }], result: 21 } } },
      }],
      ["books.Invoice.due_after_issue.law", "An invoice is never due before it is issued.", {
        ...invMeta, id: "books.Invoice.due_after_issue", severity: "warning", rationale: "An invoice is never due before it is issued.", modality: { kind: "never" },
        response: { kind: "predicate", expression: { params: [], body: { lets: [{ id: 0, ty: { kind: "date" }, op: { kind: "read", path: { alias: "self", property: "due_date" } } }, { id: 1, ty: { kind: "date" }, op: { kind: "read", path: { alias: "self", property: "issue_date" } } }, { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun: "lt", lhs: 0, rhs: 1 } }], result: 2 } } },
      }],
    ] as const) {
      const law = all.get(id)!; expect([law.payload, law.dependencies, law.name, law.version]).toEqual([payload, dep, name, "0.1.0"])
    }
  })

  test("interface laws, raw temporal ordering, timing, severity and a kept id", () => {
    const all = laws()
    expect([...all.keys()].sort()).toEqual(["books.Invoice.due_after_issue.law", "books.Invoice.issued_promptly.law", "books.Invoice.lines_add_up.law", "books.Invoice.paid_in_time.law", "books.Payable.not_overpaid.law", "books.payment_terms.law"])
    const payable = all.get("books.Payable.not_overpaid.law")!.payload, due = all.get("books.Invoice.due_after_issue.law")!.payload, paid = all.get("books.Invoice.paid_in_time.law")!.payload, terms = all.get("books.payment_terms.law")!.payload, issued = all.get("books.Invoice.issued_promptly.law")!.payload
    expect([payable.subject, payable.scope, payable.response]).toEqual(["books.Payable", { root: { kind: "entity", id: "books.Payable" }, objectTypes: ["books.Payable"] }, { kind: "predicate", expression: { params: [], body: { lets: [{ id: 0, ty: intRange, op: { kind: "read", path: { alias: "self", property: "paid" } } }, { id: 1, ty: intRange, op: { kind: "read", path: { alias: "self", property: "total" } } }, { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun: "le", lhs: 0, rhs: 1 } }], result: 2 } } }])
    expect([due.modality, due.severity, due.response]).toEqual([{ kind: "never" }, "warning", { kind: "predicate", expression: { params: [], body: { lets: [{ id: 0, ty: { kind: "date" }, op: { kind: "read", path: { alias: "self", property: "due_date" } } }, { id: 1, ty: { kind: "date" }, op: { kind: "read", path: { alias: "self", property: "issue_date" } } }, { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun: "lt", lhs: 0, rhs: 1 } }], result: 2 } } }])
    expect([paid.modality, paid.timing, paid.condition, paid.response]).toEqual([{ kind: "eventually" }, { kind: "before_deadline", property: "pay_by" }, enumCmp("status", ["draft", "issued", "paid"], "eq", "issued"), { kind: "predicate", expression: enumCmp("status", ["draft", "issued", "paid"], "eq", "paid") }])
    expect([terms.id, terms.timing, terms.modality]).toEqual(["books.payment_terms", undefined, { kind: "always" }])
    const termsExpr = L.assertLawCoreProgram(terms.response.kind === "predicate" ? terms.response.expression : null, "books.payment_terms")
    assertDaysBetweenLe({ m: letMap(termsExpr.body), id: termsExpr.body.result }, "issue_date", "due_date", 90)
    expect([issued.timing, issued.condition, issued.response]).toEqual([{ kind: "within", millis: "259200000" }, enumCmp("status", ["draft", "issued", "paid"], "eq", "draft"), { kind: "predicate", expression: enumCmp("status", ["draft", "issued", "paid"], "ne", "draft") }])
    expect(all.get("books.Payable.not_overpaid.law")!.dependencies).toEqual([{ artifactId: "books.Payable.interface", kind: "entity", version: "0.1.0", required: true }])
    if (!compiled.ok) return
    expect(compiled.sourceMap.find((s) => s.artifactId === "books.Invoice.lines_add_up.law" && s.pointer === "/payload/response/expression")?.at.line).toBe(50)
  })

  test("the Rust checker admits the v2 laws with their subjects", () => {
    if (!checker) return; if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics))
    const checked = checker.checkArtifactSet(compiled.artifacts); expect([checked.diagnostics.diagnostics, checked.admitted]).toEqual([[], true])
  }, 30_000)

  const compileLaw = (spec: string, typeName = "books.Account") => inTmp("norn-law-v2-", (dir) => {
    const file = join(dir, "law.ts")
    writeFileSync(file, `import { Schema } from "effect"\nimport { Norn } from "@norn/authoring"\nexport const Account = Norn.type({ name: "${typeName}", title: "Account", version: "0.1.0", properties: Schema.Struct({ account_id: Schema.String, balance: Schema.Int, opened: Norn.date(), closes_at: Norn.timestamp("utc") }), identity: [{ name: "primary", properties: ["account_id"] }] })\nexport const law = Norn.law("solvent", { on: Account, ${spec}, because: "x" })\n`)
    return compileAt(file, "law.ts")
  })

  test.each([
    ["must: (self) => self.balance >= 0, never: (self) => self.balance < 0", "NORN-FLOW-TYPE"],
    ["must: (self) => self.missing >= 0", "NORN-FLOW-TYPE"],
    ["must: (self) => self.balance >= 0, within: { before: (self) => self.opened }", "NORN-FLOW-SLICE"],
    ["must: (self) => self.balance >= 0, within: { before: (self) => Norn.addDays(self.opened, 3) }", "NORN-FLOW-EXPRESSION"],
    ["must: (self) => self.balance >= 0, within: { days: 0 }", "NORN-FLOW-LITERAL"],
    ["must: (self) => self.account_id > \"a\"", "NORN-FLOW-EXPRESSION"],
    ["must: (self) => self.opened < self.closes_at", "NORN-FLOW-TYPE"],
    // A Number round trip would round this beyond-u64 duration down.
    ["must: (self) => self.balance >= 0, within: { days: 9007199254740993 }", "NORN-FLOW-LITERAL"],
  ])("refusal names %s (%s)", (spec, code) => {
    const result = compileLaw(spec); if (result.ok) throw new Error(`accepted: ${spec}`)
    expect({ codes: result.diagnostics.map(d => d.code), line: result.diagnostics[0]!.start.line }).toMatchObject({ codes: expect.arrayContaining([code]), line: 4 })
  })

  test.each(["Account", "books.Account"])("law ownership follows subject qualification for %s", name => {
    const result = compileLaw("must: (self) => self.balance >= 0", name)
    expect(result.ok).toBe(name === "books.Account")
    if (!result.ok) expect(result.diagnostics.map(d => d.message)).toEqual(expect.arrayContaining([expect.stringContaining('law subject "Account" is not a qualified type name')]))
  })

  const lawOf = (artifacts: ReadonlyArray<unknown>) => (artifacts.find((a) => (a as { kind: string }).kind === "law") as unknown as { payload: L.LawIR }).payload
  test("within keeps u64 milliseconds and short-circuit || lowers lazily via If", () => {
    const result = ok(compileLaw("must: (self) => self.balance > 0 || self.balance === 0, within: { days: 213503982334 }"))
    const law = lawOf(result.artifacts), expr = L.assertLawCoreProgram(law.response.kind === "predicate" ? law.response.expression : null, "solvent")
    const parts = logicalParts(letMap(expr.body), expr.body.result, "or"); expect([law.timing, parts.length]).toEqual([{ kind: "within", millis: "18446744073657600000" }, 2])
    const [lhs, rhs] = parts as [ScopedLet, ScopedLet], gt = expectOp(lhs.m.get(lhs.id), "bin"), eq = expectOp(rhs.m.get(rhs.id), "bin")
    expect([gt.fun, lhs.m.get(gt.lhs)?.op, lhs.m.get(gt.rhs)?.op, eq.fun, rhs.m.get(eq.lhs)?.op, rhs.m.get(eq.rhs)?.op]).toEqual(["gt", { kind: "read", path: { alias: "self", property: "balance" } }, { kind: "const", value: { kind: "int", value: 0 } }, "eq", { kind: "read", path: { alias: "self", property: "balance" } }, { kind: "const", value: { kind: "int", value: 0 } }])
  })

  test("Norn.intervalsOverlap lowers four Instant operands in order to intervals-overlap and rejects wrong types", () => inTmp("norn-law-interval-", (dir) => {
    for (const [name, args, accepted] of [["iv", "self.a_start, self.a_end, self.b_start, self.b_end", true], ["bad", "self.a_start, self.a_end, self.b_start, self.day", false]] as const) {
      const file = join(dir, `${name}.ts`)
      writeFileSync(file, `import { Schema } from "effect"\nimport { Norn } from "@norn/authoring"\nexport const Slot = Norn.type({ name: "ops.Slot", title: "Slot", version: "0.1.0", properties: Schema.Struct({ id: Schema.String, a_start: Norn.timestamp("utc"), a_end: Norn.timestamp("utc"), b_start: Norn.timestamp("utc"), b_end: Norn.timestamp("utc"), day: Norn.date() }), identity: [{ name: "primary", properties: ["id"] }] })\nexport const rule = Norn.law("no_overlap", { on: Slot, never: (self) => Norn.intervalsOverlap(${args}), because: "disjoint" })\n`)
      const res = compileAt(file, `${name}.ts`)
      expect(res.ok).toBe(accepted)
      if (accepted && res.ok) expect(lawOf(res.artifacts).response).toEqual({ kind: "predicate", expression: { params: [], body: { lets: [{ id: 0, ty: { kind: "instant" }, op: { kind: "read", path: { alias: "self", property: "a_start" } } }, { id: 1, ty: { kind: "instant" }, op: { kind: "read", path: { alias: "self", property: "a_end" } } }, { id: 2, ty: { kind: "instant" }, op: { kind: "read", path: { alias: "self", property: "b_start" } } }, { id: 3, ty: { kind: "instant" }, op: { kind: "read", path: { alias: "self", property: "b_end" } } }, { id: 4, ty: { kind: "bool" }, op: { kind: "intervals-overlap", aStart: 0, aEnd: 1, bStart: 2, bEnd: 3 } }], result: 4 } } })
    }
  }))
})
