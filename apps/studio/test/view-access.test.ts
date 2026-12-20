import { beforeAll, describe, expect, test } from "bun:test"
import { resolve } from "node:path"
import type { WorkPage } from "../exact/work-pages.ts"
import { nativeCli } from "../scripts/native-cli.ts"
import type { load } from "../scripts/screen-admission.ts"
import { installedView, projectWidgets } from "../scripts/view-access.ts"

type Artifacts = ReturnType<typeof load>["artifacts"]
type Mutable = Record<string, unknown>

const studioDir = resolve(import.meta.dir, "..")
const purchasingFile = resolve(studioDir, "exact/purchasing.norn.ts")
const reconciliationFile = resolve(studioDir, "packs/report-reconciliation/src/reconciliation.norn.ts")
const orderType = "purchasing.Order"
const balancesView = "purchasing.balances"
const outstandingView = "purchasing.outstanding"
const reviewPolicy = "purchasing.review.policy"
const caseType = "report_reconciliation.ReconciliationCase"
const caseView = "report_reconciliation.case_status"
const casePolicy = "report_reconciliation.access.policy"

function compileNative(file: string): Artifacts {
  const result = Bun.spawnSync([nativeCli(), "compile", "--no-cache", file, "--org", "local", "--env", "dev"], {
    cwd: studioDir,
    timeout: 20_000,
  })
  if (result.exitCode !== 0) throw Error(result.stderr.toString() || result.stdout.toString())
  return JSON.parse(result.stdout.toString()) as Artifacts
}

function asRecord(value: unknown): Mutable {
  if (!value || typeof value !== "object") throw Error("Expected object")
  return value as Mutable
}

function asArray(value: unknown): unknown[] {
  if (!Array.isArray(value)) throw Error("Expected array")
  return value
}

function cloneArtifacts(base: Artifacts, mutate?: (items: Mutable[]) => void): Artifacts {
  const copy = structuredClone(base) as unknown as Mutable[]
  mutate?.(copy)
  return copy as unknown as Artifacts
}

function artifactById(items: Mutable[], id: string): Mutable {
  const found = items.find(item => item["artifactId"] === id)
  if (!found) throw Error("Missing artifact " + id)
  return found
}

function v2Ext(artifact: Mutable): Mutable {
  return asRecord(asRecord(asRecord(artifact["payload"])["extensions"])["norn.v2/1.0.0"])
}

function markProperty(items: Mutable[], entityId: string, property: string, markings: readonly string[]) {
  const entity = artifactById(items, entityId)
  const object = asRecord(v2Ext(entity)["object"])
  const prop = asRecord(asRecord(object["properties"])[property])
  prop["markings"] = [...markings]
  const objectType = asRecord(asRecord(entity["payload"])["objectType"])
  for (const entry of asArray(objectType["properties"])) {
    const record = asRecord(entry)
    if (record["id"] === property) record["markings"] = [...markings]
  }
}

function setReadRoles(items: Mutable[], policyId: string, resourceType: string, roles: readonly string[]) {
  const policy = artifactById(items, policyId)
  const rules = asArray(asRecord(policy["payload"])["rules"])
  const readRule = rules.find(rule => {
    const r = asRecord(rule)
    const actions = asArray(r["actions"])
    return actions.length === 1 && actions[0] === "norn.read" && r["resourceType"] === resourceType
  })
  if (!readRule) throw Error("Missing read rule")
  asRecord(readRule)["allOf"] = [{ role: { anyOf: [...roles] } }]
}

function addRevealRule(items: Mutable[], policyId: string, role: string, markings: readonly string[]) {
  const policy = artifactById(items, policyId)
  const rules = asArray(asRecord(policy["payload"])["rules"])
  rules.push({
    ruleId: "reveal_" + role,
    actions: ["norn.reveal"],
    resourceType: "norn.Marking",
    scope: { dimensions: ["org", "environment"] },
    allOf: [{ role: { anyOf: [role] } }, { marking: { anyOf: [...markings] } }],
  })
}

function existsRule(ruleId: string, property: string, hops?: readonly string[]) {
  return {
    ruleId,
    ruleVersion: "3",
    params: {},
    output: { kind: "bool" },
    slice: [{ key: "triggerObject", name: "order", objectType: orderType }],
    program: {
      params: [],
      body: {
        lets: [
          {
            id: 0,
            op: {
              kind: "exists",
              path: {
                alias: "order",
                ...(hops ? { hops: [...hops] } : {}),
                property,
              },
            },
            ty: { kind: "bool" },
          },
        ],
        result: 0,
      },
    },
  }
}

function deniesAccess(
  artifacts: Artifacts,
  source: string,
  viewId: string,
  assigned: readonly string[],
  roles?: readonly string[],
) {
  try {
    return !installedView(artifacts, source, viewId, roles).permits(assigned)
  } catch {
    return true
  }
}

describe("installedView access and marking checks", () => {
  let purchasing: Artifacts
  let reconciliation: Artifacts

  beforeAll(() => {
    purchasing = compileNative(purchasingFile)
    reconciliation = compileNative(reconciliationFile)
  }, 30_000)

  test("permits valid readers, enforces optional audiences, and preserves role reassignment", () => {
    const unrestricted = installedView(purchasing, orderType, balancesView)
    expect(unrestricted.columns).toEqual(new Map([["total", "int"], ["received", "int"], ["orders", "int"]]))
    expect(unrestricted.permits(["buyer"])).toBe(true)
    expect(unrestricted.permits(["auditor"])).toBe(false)
    expect(unrestricted.permits([])).toBe(false)

    const exact = installedView(purchasing, orderType, balancesView, ["buyer"])
    expect(exact.permits(["buyer"])).toBe(true)
    const superset = installedView(purchasing, orderType, balancesView, ["buyer", "reviewer"])
    expect(superset.permits(["buyer"])).toBe(true)
    expect(superset.permits(["reviewer"])).toBe(false)
    expect(() => installedView(purchasing, orderType, balancesView, ["reviewer"])).toThrow()
    expect(() => installedView(purchasing, orderType, balancesView, [])).toThrow()

    expect(exact.permits(["buyer"])).toBe(true)
    expect(exact.permits(["reviewer"])).toBe(false)

    const rebound = cloneArtifacts(purchasing, items => {
      const policy = artifactById(items, reviewPolicy)
      asRecord(v2Ext(policy)["access"])["roles"] = ["approver"]
      setReadRoles(items, reviewPolicy, orderType, ["approver"])
    })
    expect(() => installedView(rebound, orderType, balancesView, ["buyer"])).toThrow()
    const reassigned = installedView(rebound, orderType, balancesView, ["approver"])
    expect(reassigned.permits(["approver"])).toBe(true)
    expect(reassigned.permits(["buyer"])).toBe(false)
  })

  test("supports grant-only read policies and refuses action grants without norn.read", () => {
    const policy = artifactById(structuredClone(reconciliation) as unknown as Mutable[], casePolicy)
    const accessExt = asRecord(v2Ext(policy)["access"])
    expect(accessExt["roles"]).toBeUndefined()
    expect(accessExt["grants"]).toBeDefined()

    const expectedRoles = ["report_reconciliation_opener", "report_reconciliation_reviewer"] as const
    const withAudience = installedView(reconciliation, caseType, caseView, expectedRoles)
    expect(withAudience.permits(["report_reconciliation_opener"])).toBe(true)
    expect(withAudience.permits(["report_reconciliation_reviewer"])).toBe(true)
    expect(withAudience.permits(["outsider"])).toBe(false)

    const withoutAudience = installedView(reconciliation, caseType, caseView)
    expect(withoutAudience.permits(["report_reconciliation_opener"])).toBe(true)
    expect(() => installedView(reconciliation, caseType, caseView, ["report_reconciliation_opener"])).toThrow()

    const noReadRule = cloneArtifacts(reconciliation, items => {
      const p = artifactById(items, casePolicy)
      const rules = asArray(asRecord(p["payload"])["rules"])
      asRecord(p["payload"])["rules"] = rules.filter(rule => asArray(asRecord(rule)["actions"])[0] !== "norn.read")
    })
    expect(() => installedView(noReadRule, caseType, caseView, expectedRoles)).toThrow()

    const wrongResourceRead = cloneArtifacts(reconciliation, items => {
      const p = artifactById(items, casePolicy)
      const rules = asArray(asRecord(p["payload"])["rules"])
      asRecord(p["payload"])["rules"] = rules.filter(
        rule => !(asArray(asRecord(rule)["actions"])[0] === "norn.read" && asRecord(rule)["resourceType"] === caseType),
      )
    })
    expect(() => installedView(wrongResourceRead, caseType, caseView, expectedRoles)).toThrow()
  })

  test("rejects typed scope mismatches between foreign and local artifacts and unsupported dimensions", () => {
    const foreignPolicyOrg = cloneArtifacts(purchasing, items => {
      artifactById(items, reviewPolicy)["scope"] = { orgId: "foreign", environmentId: "dev" }
    })
    const foreignPolicyEnv = cloneArtifacts(purchasing, items => {
      artifactById(items, reviewPolicy)["scope"] = { orgId: "local", environmentId: "prod" }
    })
    const foreignEntity = cloneArtifacts(purchasing, items => {
      artifactById(items, orderType + ".entity")["scope"] = { orgId: "foreign", environmentId: "dev" }
    })
    const duplicateForeignEntity = cloneArtifacts(purchasing, items => {
      const copy = structuredClone(artifactById(items, orderType + ".entity"))
      copy["scope"] = { orgId: "foreign", environmentId: "dev" }
      items.push(copy)
    })
    const duplicateForeignPolicy = cloneArtifacts(purchasing, items => {
      const copy = structuredClone(artifactById(items, reviewPolicy))
      copy["scope"] = { orgId: "foreign", environmentId: "dev" }
      items.push(copy)
    })
    for (const bad of [foreignPolicyOrg, foreignPolicyEnv, foreignEntity, duplicateForeignEntity, duplicateForeignPolicy]) {
      expect(() => installedView(bad, orderType, balancesView, ["buyer"])).toThrow()
    }

    for (const extra of [
      { orgId: "local", environmentId: "dev", tenantId: "t1" },
      { orgId: "local", environmentId: "dev", workspaceId: "w1" },
      { orgId: "local", environmentId: "dev", businessUnitId: "bu1" },
      { orgId: 123, environmentId: "dev" },
      { orgId: "", environmentId: "dev" },
    ]) {
      const badScope = cloneArtifacts(purchasing, items => {
        artifactById(items, orderType + ".entity")["scope"] = structuredClone(extra)
        artifactById(items, reviewPolicy)["scope"] = structuredClone(extra)
      })
      expect(() => installedView(badScope, orderType, balancesView, ["buyer"])).toThrow()
    }

    for (const dims of [["org"], ["org", "environment", "workspace"], ["org", "tenant"]]) {
      const badObjectScope = cloneArtifacts(purchasing, items => {
        asRecord(v2Ext(artifactById(items, orderType + ".entity"))["object"])["scope"] = [...dims]
      })
      expect(() => installedView(badObjectScope, orderType, balancesView, ["buyer"])).toThrow()

      const badRuleScope = cloneArtifacts(purchasing, items => {
        const rules = asArray(asRecord(artifactById(items, reviewPolicy)["payload"])["rules"])
        for (const rule of rules) {
          if (asArray(asRecord(rule)["actions"])[0] === "norn.read") {
            asRecord(rule)["scope"] = { dimensions: [...dims] }
          }
        }
      })
      expect(() => installedView(badRuleScope, orderType, balancesView, ["buyer"])).toThrow()
    }
  })

  test("fails closed on empty, malformed, and supplemented norn.read conjunctions", () => {
    const badReadConjunctions: readonly (unknown[] | undefined)[] = [
      [],
      undefined,
      [{}],
      [{ role: { anyOf: [] } }],
      [{ unknown: true }],
      [{ role: { anyOf: ["buyer"] }, marking: { anyOf: ["purchasing.restricted"] } }],
      [{ role: { anyOf: ["buyer"] }, resource: { name: "customer", op: "eq", value: { principalAttribute: "subject_id" } } }],
      [{ role: { anyOf: ["buyer"] }, context: { name: "approved", op: "eq", value: true } }],
      [{ role: { anyOf: ["buyer"] } }, { resource: { name: "customer", op: "eq", value: { principalAttribute: "subject_id" } } }],
      [{ role: { anyOf: ["buyer"] } }, { context: { name: "approved", op: "eq", value: true } }],
    ]
    for (const allOf of badReadConjunctions) {
      const mutated = cloneArtifacts(purchasing, items => {
        const rules = asArray(asRecord(artifactById(items, reviewPolicy)["payload"])["rules"])
        const readRule = rules.find(rule => asArray(asRecord(rule)["actions"])[0] === "norn.read")
        if (!readRule) throw Error("Missing read rule")
        const record = asRecord(readRule)
        if (allOf === undefined) delete record["allOf"]
        else record["allOf"] = structuredClone(allOf)
      })
      expect(() => installedView(mutated, orderType, balancesView, ["buyer"])).toThrow()
    }
  })

  test("fails closed on empty, malformed, and supplemented norn.reveal conjunctions", () => {
    const markedBase = cloneArtifacts(purchasing, items => {
      markProperty(items, orderType + ".entity", "amount", ["purchasing.restricted"])
      setReadRoles(items, reviewPolicy, orderType, ["buyer", "auditor"])
      addRevealRule(items, reviewPolicy, "auditor", ["purchasing.restricted"])
    })
    expect(installedView(markedBase, orderType, balancesView, ["buyer", "auditor"]).permits(["auditor"])).toBe(true)

    const badRevealConjunctions: readonly (unknown[] | undefined)[] = [
      [],
      undefined,
      [{ role: { anyOf: ["auditor"] } }, {}],
      [{ role: { anyOf: ["auditor"] } }, { marking: { anyOf: [] } }],
      [{ role: { anyOf: ["auditor"] }, marking: { anyOf: ["purchasing.other"] } }, { marking: { anyOf: ["purchasing.restricted"] } }],
      [{ role: { anyOf: ["auditor"] } }, { marking: { anyOf: ["purchasing.restricted"] }, role: { anyOf: ["other"] } }],
      [{ role: { anyOf: ["auditor"] }, context: { name: "approved", op: "eq", value: true } }, { marking: { anyOf: ["purchasing.restricted"] } }],
      [{ role: { anyOf: ["auditor"] } }, { marking: { anyOf: ["purchasing.restricted"] }, resource: { name: "customer", op: "eq", value: { principalAttribute: "subject_id" } } }],
      [{ role: { anyOf: ["auditor"] } }, { marking: { anyOf: ["purchasing.restricted"] } }, { context: { name: "approved", op: "eq", value: true } }],
    ]
    for (const allOf of badRevealConjunctions) {
      const mutated = cloneArtifacts(markedBase, items => {
        const rules = asArray(asRecord(artifactById(items, reviewPolicy)["payload"])["rules"])
        const revealRule = rules.find(rule => asArray(asRecord(rule)["actions"])[0] === "norn.reveal")
        if (!revealRule) throw Error("Missing reveal rule")
        const record = asRecord(revealRule)
        if (allOf === undefined) delete record["allOf"]
        else record["allOf"] = structuredClone(allOf)
      })
      expect(deniesAccess(mutated, orderType, balancesView, ["auditor"], ["buyer", "auditor"])).toBe(true)
    }
  })

  test("enforces markings and valid paths on Op::Exists in a view filter", () => {
    const existsInFilter = cloneArtifacts(purchasing, items => {
      markProperty(items, orderType + ".entity", "reference", ["purchasing.restricted"])
      setReadRoles(items, reviewPolicy, orderType, ["buyer", "auditor"])
      addRevealRule(items, reviewPolicy, "auditor", ["purchasing.restricted"])
      const views = asArray(v2Ext(artifactById(items, orderType + ".entity"))["views"])
      const target = views.find(v => asRecord(v)["viewId"] === outstandingView)
      if (!target) throw Error("Missing view")
      asRecord(target)["filter"] = existsRule("purchasing.outstanding.where", "reference")
    })
    const filterView = installedView(existsInFilter, orderType, outstandingView, ["buyer", "auditor"])
    expect(filterView.permits(["buyer"])).toBe(false)
    expect(filterView.permits(["auditor"])).toBe(true)

    for (const badPath of [
      existsRule("purchasing.outstanding.where", "missing_field"),
      existsRule("purchasing.outstanding.where", "reference", ["parent"]),
    ]) {
      const badExists = cloneArtifacts(purchasing, items => {
        const views = asArray(v2Ext(artifactById(items, orderType + ".entity"))["views"])
        const target = views.find(v => asRecord(v)["viewId"] === outstandingView)
        if (!target) throw Error("Missing view")
        asRecord(target)["filter"] = badPath
      })
      expect(() => installedView(badExists, orderType, outstandingView, ["buyer"])).toThrow()
    }
  })

  test("enforces markings on Op::Exists in a computed column", () => {
    const existsInComputed = cloneArtifacts(purchasing, items => {
      markProperty(items, orderType + ".entity", "reference", ["purchasing.restricted"])
      setReadRoles(items, reviewPolicy, orderType, ["buyer", "auditor"])
      addRevealRule(items, reviewPolicy, "auditor", ["purchasing.restricted"])
      const views = asArray(v2Ext(artifactById(items, orderType + ".entity"))["views"])
      const target = views.find(v => asRecord(v)["viewId"] === balancesView)
      if (!target) throw Error("Missing view")
      asArray(asRecord(target)["select"]).push({
        name: "has_reference",
        ty: { kind: "bool" },
        value: {
          kind: "computed",
          rule: existsRule("purchasing.balances.select.has_reference", "reference"),
        },
      })
    })
    const computedView = installedView(existsInComputed, orderType, balancesView, ["buyer", "auditor"])
    expect(computedView.columns.get("has_reference")).toBe("bool")
    expect(computedView.permits(["buyer"])).toBe(false)
    expect(computedView.permits(["auditor"])).toBe(true)
  })

  test("requires reveal clearance for identity marks on unique properties", () => {
    const entity = artifactById(structuredClone(purchasing) as unknown as Mutable[], orderType + ".entity")
    expect(asRecord(v2Ext(entity)["object"])["unique"]).toEqual([["id"]])
    expect(asRecord(asRecord(entity["payload"])["objectType"])["identity"]).toEqual([
      { name: "unique_0", properties: ["id"] },
    ])

    const markedPrimaryKey = cloneArtifacts(purchasing, items => {
      markProperty(items, orderType + ".entity", "id", ["purchasing.identity_mark"])
      setReadRoles(items, reviewPolicy, orderType, ["buyer", "auditor"])
      addRevealRule(items, reviewPolicy, "auditor", ["purchasing.identity_mark"])
    })
    const primaryView = installedView(markedPrimaryKey, orderType, balancesView, ["buyer", "auditor"])
    expect(primaryView.permits(["buyer"])).toBe(false)
    expect(primaryView.permits(["auditor"])).toBe(true)

    const markedCompositeKey = cloneArtifacts(markedPrimaryKey, items => {
      const ent = artifactById(items, orderType + ".entity")
      asRecord(v2Ext(ent)["object"])["unique"] = [["id"], ["customer", "reference"]]
      asRecord(asRecord(ent["payload"])["objectType"])["identity"] = [
        { name: "unique_0", properties: ["id"] },
        { name: "unique_1", properties: ["customer", "reference"] },
      ]
      markProperty(items, orderType + ".entity", "reference", ["purchasing.secondary_key_mark"])
    })
    const compositeView = installedView(markedCompositeKey, orderType, balancesView, ["buyer", "auditor"])
    expect(compositeView.permits(["auditor"])).toBe(false)

    const fullClearance = cloneArtifacts(markedCompositeKey, items => {
      addRevealRule(items, reviewPolicy, "auditor", ["purchasing.secondary_key_mark"])
    })
    expect(installedView(fullClearance, orderType, balancesView, ["buyer", "auditor"]).permits(["auditor"])).toBe(true)
  })

  test("treats the selected view policy as a ceiling and ignores reveals from other policies", () => {
    const withSecondPolicy = cloneArtifacts(purchasing, items => {
      markProperty(items, orderType + ".entity", "amount", ["purchasing.restricted"])
      setReadRoles(items, reviewPolicy, orderType, ["buyer", "auditor"])
      addRevealRule(items, reviewPolicy, "auditor", ["purchasing.restricted"])
      const other = structuredClone(artifactById(items, reviewPolicy))
      other["artifactId"] = "purchasing.elevated.policy"
      other["name"] = "elevated"
      const payload = asRecord(other["payload"])
      payload["policyId"] = "purchasing.elevated"
      asRecord(v2Ext(other)["access"])["policyId"] = "purchasing.elevated"
      payload["rules"] = [
        {
          ruleId: "read_Order",
          actions: ["norn.read"],
          resourceType: orderType,
          scope: { dimensions: ["org", "environment"] },
          allOf: [{ role: { anyOf: ["buyer"] } }],
        },
        {
          ruleId: "reveal_buyer",
          actions: ["norn.reveal"],
          resourceType: "norn.Marking",
          scope: { dimensions: ["org", "environment"] },
          allOf: [{ role: { anyOf: ["buyer"] } }, { marking: { anyOf: ["purchasing.restricted"] } }],
        },
      ]
      items.push(other)
    })

    const checked = installedView(withSecondPolicy, orderType, balancesView, ["buyer", "auditor"])
    expect(checked.permits(["buyer"])).toBe(false)
    expect(checked.permits(["auditor"])).toBe(true)
  })

  test("hides widgets for a role-only reader lacking a required mark while showing permitted widgets", () => {
    const artifacts = cloneArtifacts(purchasing, items => {
      markProperty(items, orderType + ".entity", "customer", ["purchasing.restricted"])
      setReadRoles(items, reviewPolicy, orderType, ["buyer", "auditor"])
      addRevealRule(items, reviewPolicy, "auditor", ["purchasing.restricted"])
      asArray(v2Ext(artifactById(items, orderType + ".entity"))["views"]).push({
        viewId: "purchasing.customers",
        from: orderType,
        access: "purchasing.review",
        defaultLimit: 10,
        maxLimit: 50,
        select: [
          { name: "customer", ty: { kind: "text", maxBytes: 120 }, value: { kind: "field", path: { property: "customer" } } },
          { name: "amount", ty: { kind: "int", lo: 1, hi: 100000000 }, value: { kind: "field", path: { property: "amount" } } },
        ],
      })
    })

    const page: WorkPage = {
      id: "orders",
      title: "Orders",
      source: orderType,
      definition: "a".repeat(64),
      size: 10,
      accent: "indigo",
      bindings: [],
      widgets: [
        { kind: "metrics", view: "purchasing.customers", columns: ["amount"] },
        { kind: "metrics", view: balancesView, columns: ["total"] },
      ],
    }
    const markedOnly: WorkPage = {
      ...page,
      widgets: [{ kind: "metrics", view: "purchasing.customers", columns: ["amount"] }],
    }

    const allow = (assigned: readonly string[]) => (view: string) =>
      installedView(artifacts, orderType, view, ["buyer", "auditor"]).permits(assigned)

    expect(projectWidgets(page, allow(["buyer"])).widgets).toEqual([
      { kind: "metrics", view: balancesView, columns: ["total"] },
    ])
    expect(projectWidgets(markedOnly, allow(["buyer"])).widgets).toBeUndefined()
    expect(projectWidgets(page, allow(["auditor"])).widgets).toHaveLength(2)
    expect(projectWidgets(page, allow(["outsider"])).widgets).toBeUndefined()
  })
})
