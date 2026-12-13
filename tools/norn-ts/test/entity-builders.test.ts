import { describe, expect, test } from "bun:test"
import { readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { A, CPWire, E, M, P, S, X } from "../src/builder/index.ts"
import { type Json, canonicalJson } from "../src/canonical.ts"
import { compileDefinitions } from "../src/native-compiler.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { CHECKER_PKG_ENV, checker } from "./checker.ts"

if (!checker && process.env.CI) throw new Error(`${CHECKER_PKG_ENV} is required in CI`)
const UPDATE = process.env.UPDATE_GOLDENS === "1"
const scope = { orgId: "org_demo", environmentId: "dev" }

test("action slices and ordered derivations survive syntax compilation and canonical lowering", () => {
  const file = join(TOOL_ROOT, "fixtures/definitions/action-preconditions.source.ts")
  const options = { scope, sourcePath: "tools/norn-ts/fixtures/definitions/action-preconditions.source.ts" }
  const compiled = compileDefinitions(file, options)
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics))
  const action = compiled.artifacts.find((artifact) => (artifact as { kind: string }).kind === "action")
  expect(action).toMatchObject({
    payload: {
      derive: [
        { field: "code", expression: expect.objectContaining({ params: [], body: expect.objectContaining({ lets: expect.arrayContaining([expect.objectContaining({ op: { kind: "un", fun: "trim", arg: 0 } })]) }) }) },
        { field: "code", expression: expect.objectContaining({ params: [], body: expect.objectContaining({ lets: expect.arrayContaining([expect.objectContaining({ op: { kind: "take", text: 0, count: 16 } })]) }) }) },
        { field: "brand", expression: expect.objectContaining({ params: [], body: expect.objectContaining({ lets: expect.arrayContaining([expect.objectContaining({ op: { kind: "un", fun: "is-some", arg: 0 } })]) }) }), inputRequired: false },
      ],
      slice: [{ name: "existing", objectType: "fashion.Season", key: { property: { from: "input", property: "code" } } }],
      preconditions: [expect.objectContaining({ params: [], body: expect.objectContaining({ lets: expect.arrayContaining([expect.objectContaining({ op: { kind: "bin", fun: "eq", lhs: 0, rhs: 1 } })]) }) })],
    },
  })
  const again = compileDefinitions(file, options)
  if (!again.ok) throw new Error(JSON.stringify(again.diagnostics))
  expect(canonicalJson(again.artifacts)).toBe(canonicalJson(compiled.artifacts))
  if (checker) {
    const admitted = checker.checkArtifactSet(compiled.artifacts)
    expect(admitted.diagnostics.diagnostics).toEqual([])
    expect(admitted.admitted).toBe(true)
  }
}, 30_000)

describe("Norn.type / action / access goldens", () => {
  const dir = join(TOOL_ROOT, "fixtures/definitions")
  const options = { scope, sourcePath: "tools/norn-ts/fixtures/definitions/crm.source.ts" }
  const compile = () => {
    const result = compileDefinitions(join(dir, "crm.source.ts"), options)
    if (!result.ok) throw new Error(JSON.stringify(result.diagnostics, null, 2))
    return result
  }

  test("crm: golden IR (types with links, actions, access), byte-stable, admitted by the Rust checker", () => {
    const result = compile()
    const json = canonicalJson(result.artifacts)
    const golden = join(dir, "crm.ir.json")
    if (UPDATE) writeFileSync(golden, json)
    expect(json).toBe(readFileSync(golden, "utf8"))
    expect(canonicalJson(compile().artifacts)).toBe(json)
    if (checker) {
      const admitted = checker.checkArtifactSet(result.artifacts)
      expect(admitted.diagnostics.diagnostics).toEqual([])
      expect(admitted.admitted).toBe(true)
    }
  }, 30_000)

  test("the data builder writes the same artifacts by hand", () => {
    const account = E.objectType({
      name: "crm.Account",
      title: "Account",
      version: "0.1.0",
      properties: [E.property("account_id", E.text())],
      identity: [{ name: "primary", properties: ["account_id"] }],
    })
    const contact = E.objectType({
      name: "crm.Contact",
      title: "Contact",
      version: "0.1.0", description: "A person at an account.",
      properties: [
        E.property("contact_id", E.text()),
        E.property("email", E.text(), { nullable: true }),
        E.property("status", E.enumeration("active", "archived"), { default: "active" }),
      ],
      links: [{ id: "account", description: "The account the contact works for.", target: account.name, cardinality: { to: "one", from: "many" }, inverse: "contacts" }],
      identity: [{ name: "primary", properties: ["contact_id"] }],
      lifecycles: [{ property: "status", initial: ["active"], transitions: [{ id: "archive", from: ["active"], to: "archived" }, { id: "restore", from: ["archived"], to: "active" }] }],
    })
    const ref = S.record({ contact_id: S.text() })
    const common = { version: "0.1.0", scopeRequired: ["orgId", "environmentId"], ledgered: true, input: ref, output: ref }
    const contactDep = { artifactId: "crm.Contact.entity", version: "0.1.0", kind: "entity" as const }
    const upsert = A.action({ ...common, id: "crm.contact.upsert", title: "Upsert contact", idempotent: true, dependencies: [contactDep], input: S.record({ contact_id: S.text(), email: S.text() }, ["email"]), writes: [{ entityKind: contact.name, change: "created" }, { entityKind: contact.name, change: "modified" }], effect: A.upsertInputObject(contact, "contact_id") })
    const restore = A.action({ ...common, id: "crm.contact.restore", title: "Restore contact", idempotent: false, dependencies: [contactDep], writes: [{ entityKind: contact.name, change: "modified" }], effect: A.fireTransition(contact, "contact_id", "status", "restore") })
    const archivePre = X.lowerCore(X.gt(X.len(X.input("input", "contact_id")), X.lit(0)), X.scope({ input: ref }))
    const archive = A.action({ ...common, id: "crm.contact.archive", title: "Archive contact", description: "Archive a contact; restoring it compensates.", idempotent: false, dependencies: [contactDep, { artifactId: "crm.contact.restore.action", version: "0.1.0", kind: "action" }], ledgerCategory: "crm.contact", preconditions: [archivePre], writes: [{ entityKind: contact.name, change: "modified" }], effect: A.fireTransition(contact, "contact_id", "status", "archive"), compensation: restore.id })
    const tenant = { dimensions: ["org", "environment"] } as const
    const policy = P.access({
      id: "crm.contact.access", title: "Contact access", version: "0.1.0",
      dependencies: [contactDep],
      rules: [
        { ruleId: "staff_manage_contacts", actions: [upsert.id, archive.id, restore.id], resourceType: contact.name, scope: tenant, allOf: [{ role: { anyOf: ["Staff"] } }] },
        { ruleId: "owners_read_contacts", actions: ["norn.read"], resourceType: contact.name, scope: tenant, allOf: [{ role: { anyOf: ["Staff"] } }, { rel: { from: "resource", role: "account" } }] },
      ],
    })
    const artifacts: Json[] = []
    for (const built of [E.lowerEntity(account, options), E.lowerEntity(contact, options), A.lowerAction(upsert, options), A.lowerAction(restore, options), A.lowerAction(archive, options), P.lowerAccess(policy, options)]) {
      if (!built.ok) throw new Error(JSON.stringify(built.diagnostics))
      artifacts.push(built.artifact)
    }
    expect(canonicalJson(artifacts)).toBe(canonicalJson(compile().artifacts))
  })

  test("the syntax compiler preserves principal attribute resource operands", () => {
    const result = compileDefinitions(join(dir, "access-principal-attribute.source.ts"), options)
    if (!result.ok) throw new Error(JSON.stringify(result.diagnostics, null, 2))
    const isJsonObject = (v: Json | undefined): v is { readonly [key: string]: Json } =>
      v !== undefined && v !== null && typeof v === "object" && !Array.isArray(v)
    const policy = result.artifacts.find((artifact) => isJsonObject(artifact) && artifact.kind === "policy")
    if (!isJsonObject(policy) || !isJsonObject(policy.payload)) throw new Error("access policy artifact is missing or malformed")
    const rules = policy.payload.rules
    if (!Array.isArray(rules) || !isJsonObject(rules[0])) throw new Error("access policy rules are missing or malformed")
    expect(rules[0].allOf).toEqual([{ resource: { name: "business_unit", op: "in", value: { principalAttribute: "business_units" } } }])
  })
})

test.each([
  { index: 0, expected: [["non_negative_total", "quality"]] },
  { index: 1, expected: [["name_present_default_integrity", "integrity"], ["name_present_explicit_integrity", "integrity"]] },
  { index: 2, expected: undefined },
])("interface invariants preserve typed rules and omitted empty lists %j", ({ index, expected }) => {
  const file = join(TOOL_ROOT, "fixtures/definitions/interface-invariant.source.ts")
  const result = compileDefinitions(file, { scope, sourcePath: "tools/norn-ts/fixtures/definitions/interface-invariant.source.ts" })
  if (!result.ok) throw new Error(JSON.stringify(result.diagnostics, null, 2))
  const iface = (artifact: Json) => (artifact as unknown as { payload: { interface: { invariants?: ReadonlyArray<{ id: string; classification: string; rule: { ruleId: string; program: { body: unknown } } }> } } }).payload.interface
  const actual = iface(result.artifacts[index]!)
  if (!expected) expect(actual).not.toHaveProperty("invariants")
  else expect(actual.invariants?.map(({ id, classification, rule }) => [id, classification, rule.ruleId, typeof rule.program.body]))
    .toEqual(expected.map(([id, classification]) => [id, classification, id, "object"]))
  if (checker && index === 0) expect(checker.checkArtifactSet(result.artifacts).admitted).toBe(true)
})

test.each([true, false])("direct entity builder preserves both classifications with reversed order %s", reverse => {
  const rule = {
    ruleId: "quality", ruleVersion: "3", params: {}, output: { kind: "bool" },
    slice: [{ name: "self", objectType: "commerce.ConstraintBearing", key: "triggerObject" }],
    program: { params: [], body: { lets: [{ id: 0, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value: true } } }], result: 0 } },
  } as const satisfies E.InvariantDecl["rule"]
  const invariants = (["quality", "integrity"] as const).map((classification) => ({
    id: classification, classification, rule: { ...rule, ruleId: classification }, message: "valid",
  }))
  if (reverse) invariants.reverse()
  const built = E.lowerEntity(E.interfaceType({
    name: "commerce.ConstraintBearing", title: "Constraint bearing", version: "0.1.0",
    properties: [E.property("name", E.text())], invariants,
  }), { scope, sourcePath: "tools/norn-ts/test/entity-builders.test.ts" })
  if (!built.ok) throw new Error(JSON.stringify(built.diagnostics))
  const payload = built.artifact as unknown as { payload: { interface: { invariants: ReadonlyArray<E.InvariantDecl> } } }
  const expected = reverse ? ["integrity", "quality"] : ["quality", "integrity"]
  expect(payload.payload.interface.invariants.map(({ id, classification, rule: r }) => [id, classification, r.ruleId]))
    .toEqual(expected.map(id => [id, id, id]))
})

test("ActionIR upsert write modes lower to canonical mode declarations", () => {
  const type = { name: "crm.Contact", version: "0.1.0" }
  const input = S.record({ contact_id: S.text() })
  const action = A.action({
    id: "crm.contact.create",
    title: "Create contact",
    version: "0.1.0",
    scopeRequired: ["orgId"],
    idempotent: true,
    ledgered: true,
    input,
    output: input,
    writes: [{ entityKind: type.name, change: "created" }],
    effect: A.upsertInputObject(type, "contact_id", { kind: "create_only" }),
  })
  const lowered = A.lowerAction(action, { scope, sourcePath: "test/action.ts" })
  expect(lowered.ok).toBe(true)
  if (lowered.ok) {
    expect(lowered.artifact).toMatchObject({
      payload: {
        effectProgram: {
          kind: "upsert_input_object",
          writeMode: { kind: "create_only" },
        },
      },
    })
  }
})

describe("definition reference errors", () => {
  test("a mapping pinning one artifact at two versions is refused, not deduplicated", () => {
    const pin = (version: string) => ({ artifactId: "commerce.Order.interface", version })
    const def = M.mapping({
      id: "erpnext.sales_order",
      title: "sales_order",
      version: "0.1.0",
      source: { schemaId: "erpnext.source_schema", version: "0.1.0", sha256: "0".repeat(64) },
      interfaces: [pin("0.1.0")],
      maps: [
        {
          id: "sales_order",
          source: { dataset: "Sales Order" },
          target: { entity: { artifactId: "commerce.SalesOrder.entity", version: "0.1.0" }, interface: pin("0.2.0") },
          subject: CPWire.coreRead("input", "name"),
          sourceRecord: CPWire.coreRead("input", "name"),
        },
      ],
    })
    const built = M.lowerMapping(def, { scope, sourcePath: "x" })
    expect(built.ok).toBe(false)
    if (!built.ok) expect(built.diagnostics.map((d) => d.code)).toEqual(["NORN-FLOW-LITERAL"])
  })

  test("a literal __proto__ member is refused, not silently dropped (NORN-FLOW-LITERAL)", () => {
    const result = compileDefinitions(join(TOOL_ROOT, "fixtures/definitions/invalid/proto-condition.ts"), { scope, sourcePath: "x" })
    expect(result.ok).toBe(false)
    if (!result.ok) expect(result.diagnostics.map((d) => d.code)).toContain("NORN-FLOW-LITERAL")
  })

  test("a non-interface in implements is NORN-FLOW-VALUE", () => {
    const result = compileDefinitions(join(TOOL_ROOT, "fixtures/definitions/invalid/implements-type.ts"), { scope, sourcePath: "x" })
    expect(result.ok).toBe(false)
    if (!result.ok) expect(result.diagnostics.map((d) => d.code)).toContain("NORN-FLOW-VALUE")
  })
})

test("an explicit empty constraint classification is refused", () => {
  const result = compileDefinitions(join(TOOL_ROOT, "fixtures/definitions/invalid/invariant-classification.ts"), {
    scope, sourcePath: "invalid/invariant-classification.ts",
  })
  expect(result.ok).toBe(false)
  if (!result.ok) expect(result.diagnostics.map((d) => d.code)).toContain("NORN-FLOW-TYPE")
})

test("acyclic authoring compiles and extracts canonical IR with false omitted", () => {
  const options = { scope, sourcePath: "tools/norn-ts/fixtures/definitions/acyclic.source.ts" }
  const compiled = compileDefinitions(join(TOOL_ROOT, "fixtures/definitions/acyclic.source.ts"), options)
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics))
  const ir = JSON.parse(canonicalJson(compiled.artifacts))
  expect(ir[0].payload.objectType.links[0].acyclic).toBe(true)
  expect(ir[0].payload.objectType.links[1]).not.toHaveProperty("acyclic")
  const built = E.lowerEntity(E.objectType({
    name: "tree.Node", title: "Node", version: "0.1.0",
    pathEquations: [{ id: "same_parent", left: ["parent"], right: ["parent"] }],
    properties: [E.property("name", E.text())],
    links: [
      { id: "parent", target: "tree.Node", cardinality: { to: "one", from: "many" }, acyclic: true },
      { id: "related", target: "tree.Node", cardinality: { to: "many", from: "many" }, acyclic: false },
    ],
  }), options)
  if (!built.ok) throw new Error(JSON.stringify(built.diagnostics))
  expect(canonicalJson(compiled.artifacts)).toBe(canonicalJson([built.artifact]))
  if (checker) expect(checker.checkArtifactSet(compiled.artifacts).admitted).toBe(true)
})

test("GRAPH-ROLE-1 preserves declared roles and omission in canonical entities", () => {
  for (const role of [undefined, "thing", "happening"] satisfies ReadonlyArray<"thing" | "happening" | undefined>) {
    const definition = E.interfaceType({ name: "test.Role", title: "Role", version: "1.0.0", properties: [], ...(role === undefined ? {} : { role }) })
    const built = E.lowerEntity(definition, { scope, sourcePath: "roles.ts" })
    if (!built.ok) throw new Error(JSON.stringify(built.diagnostics))
    if (role === undefined) expect(built.artifact).not.toHaveProperty("payload.interface.role")
    else expect(built.artifact).toMatchObject({ payload: { interface: { role } } })
  }
})

test("FA-IMM-1 preserves immutable: true and omits false/undefined in canonical entities", () => {
  for (const immutable of [undefined, false, true] as const) {
    const built = E.lowerEntity(E.objectType({ name: "billing.LedgerEntry", title: "Ledger entry", version: "0.1.0", properties: [E.property("id", E.text())], identity: [{ name: "primary", properties: ["id"] }], ...(immutable === undefined ? {} : { immutable }) }), { scope, sourcePath: "ledger.ts" })
    if (!built.ok) throw new Error(JSON.stringify(built.diagnostics))
    const parsed = JSON.parse(canonicalJson(built.artifact)) as { payload: { objectType: Record<string, unknown> } }
    if (immutable === true) expect(parsed.payload.objectType.immutable).toBe(true)
    else expect(parsed.payload.objectType).not.toHaveProperty("immutable")
  }
})

test("acceptReceipt syntax lowers reference and result bindings", () => {
  const result = compileDefinitions(join(TOOL_ROOT, "fixtures/definitions/accept-receipt.source.ts"), { scope, sourcePath: "tools/norn-ts/fixtures/definitions/accept-receipt.source.ts" })
  if (!result.ok) throw new Error(JSON.stringify(result.diagnostics))
  expect(result.artifacts[1]).toMatchObject({ payload: { effectProgram: { acceptReceipt: { referenceField: "receipt", digestProperty: "digest", resultBindings: { score: "score" } } } } })
})


test("path equations compile from concept declarations to typed EntityIR extension data", () => {
  const file = join(TOOL_ROOT, "fixtures/definitions/acyclic.source.ts")
  const compiled = compileDefinitions(file, { scope, sourcePath: file })
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics))
  expect(compiled.artifacts[0]).toMatchObject({ payload: { extensions: {
    "norn.path-equations/1.0.0": [{ id: "same_parent", left: ["parent"], right: ["parent"] }],
  } } })
}, 30_000)

test("parameter slices and typed context expressions retain their shared contract", () => {
  const compiled = compileDefinitions(join(TOOL_ROOT, "fixtures/parameters/binding.source.ts"), { scope, sourcePath: "tools/norn-ts/fixtures/parameters/binding.source.ts" })
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics))
  expect(compiled.artifacts).toContainEqual(expect.objectContaining({ payload: expect.objectContaining({ preconditions: [expect.objectContaining({ params: [], body: expect.objectContaining({ lets: expect.arrayContaining([expect.objectContaining({ op: { kind: "bin", fun: "eq", lhs: 0, rhs: 1 } })]) }) })], slice: expect.arrayContaining([expect.objectContaining({ key: { parameter: { from: "settings", settingKey: "example.rate", effectiveAt: "effective_at", precedence: [{ orgId: "org_demo", environmentId: "dev" }, { orgId: "org_demo" }, {}] } } })]) }) }))
  if (checker) expect(checker.checkArtifactSet(compiled.artifacts).admitted).toBe(false)
}, 30_000)
