import { describe, expect, test } from "bun:test"
import { Schema } from "effect"
import type { Norn } from "@norn/authoring"
import { parseAuthoring } from "../src/authoring-parser.ts"
import { A, CPWire, E, S } from "../src/builder/index.ts"

const scope = { orgId: "org_demo", environmentId: "dev" }

describe("RC1-2D DX papercuts", () => {
  test("E.extendType normalizes member prefixes and lowers to EntityIR v2 objectTypeExtension", () => {
    const ext = E.extendType("stock.Event", {
      namespace: "warehouse", title: "Warehouse aisle", version: "1.0.0", targetVersion: "0.2.0",
      properties: [E.property("aisle", E.text(), { nullable: true }), E.property("warehouse__bin", E.text())],
      links: [{ id: "zone", target: "warehouse.Zone", cardinality: { to: "one", from: "many" }, inverse: "events" }],
    })
    expect(ext.id).toBe("warehouse.stock.Event.extension")
    expect(ext.targetVersion).toBe("0.2.0")
    const lowered = E.lowerExtension(ext, { scope, sourcePath: "warehouse.ts" })
    expect(lowered.ok).toBe(true)
    if (!lowered.ok) return
    expect(lowered.artifact).toMatchObject({
      artifactId: "warehouse.stock.Event.extension", kind: "entity", namespace: "warehouse",
      payload: { entityVersion: "2.0", objectTypeExtension: {
        namespace: "warehouse", target: "stock.Event",
        properties: [{ id: "warehouse__aisle", type: { kind: "text" }, constraints: { nullable: true } }, { id: "warehouse__bin", type: { kind: "text" } }],
        links: [{ id: "warehouse__zone", target: "warehouse.Zone", inverse: "warehouse__events" }],
      } },
    })
  })

  test("A.action supports ExtensionDef targets, setFields, derive, and distinctFrom waivers", () => {
    const ext = E.extendType("stock.Event", { namespace: "warehouse", title: "Warehouse aisle", version: "1.0.0", targetVersion: "0.2.0" })
    const trimAisle: CPWire.CoreWireProgram = { params: [], body: { lets: [{ id: 0, ty: { kind: "text", maxBytes: CPWire.DEFAULT_TEXT_MAX_BYTES }, op: { kind: "read", path: { alias: "input", property: "warehouse__aisle" } } }, { id: 1, ty: { kind: "text", maxBytes: CPWire.DEFAULT_TEXT_MAX_BYTES }, op: { kind: "un", fun: "trim", arg: 0 } }], result: 1 } }
    const act = A.action({
      id: "warehouse.event.record", title: "Record event", version: "1.0.0",
      scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
      input: S.record({ event_id: S.text(), warehouse__aisle: S.text() }), output: S.record({ event_id: S.text() }),
      derive: [{ field: "warehouse__aisle", expression: trimAisle }],
      writes: [{ entityKind: "stock.Event", change: "modified" }],
      effect: A.fireTransition(ext, "event_id", "status", "confirm", undefined, { warehouse__aisle: "warehouse__aisle" }),
      distinctFrom: [{ target: "warehouse.event.backfill", reason: "Interactive scan differs from backfill." }],
    })
    const lowered = A.lowerAction(act, { scope, sourcePath: "warehouse.ts" })
    expect(lowered.ok).toBe(true)
    if (!lowered.ok) return
    expect(lowered.artifact).toMatchObject({
      payload: {
        effectProgram: { kind: "fire_transition", objectKind: "stock.Event", entityArtifactId: "stock.Event.entity", entityArtifactVersion: "0.2.0", setFields: { warehouse__aisle: "warehouse__aisle" } },
        derive: [{ field: "warehouse__aisle", expression: trimAisle }],
        extensions: { "norn.structural/1": { distinctFrom: [{ target: "warehouse.event.backfill", reason: "Interactive scan differs from backfill." }] } },
      },
    })
  })

  test("parseAuthoring expands domain.extendType defaults and link shorthand", () => {
    const src = `import { Norn } from "@norn/authoring"\nimport { Schema } from "effect"\nconst d = Norn.domain({ version: "1.0.0" })\nexport const Ext = d.extendType("stock.Event", { namespace: "warehouse", title: "Aisle", properties: Schema.Struct({ aisle: Schema.NullOr(Schema.String) }), links: [Norn.belongsTo("warehouse.Zone", { id: "zone" })] })\n`
    const parsed = parseAuthoring("ext.ts", src)
    if ("diagnostic" in parsed) throw new Error(parsed.diagnostic.message)
    for (const token of ['Norn.extendType("stock.Event",', '"version": "1.0.0"', '"id": "zone"']) expect(parsed.lowered?.text).toContain(token)
    for (const method of ["accessRule", String.raw`acc\u0065ssRule`]) {
      const rule = `import { Norn } from "@norn/authoring"; const r = Norn.${method}("Order", {})`
      const result = parseAuthoring("ext.ts", rule)
      if (!("lowered" in result) || !result.lowered?.text.includes('"resourceType": "Order"')) throw new Error(method)
    }
    const imports = parseAuthoring("ext.ts", 'type T = import("./t").T; export * from "../x"; import("./d"); // import "./ignored"')
    expect(imports).toEqual({ imports: ["./t", "../x", "./d"], lowered: undefined })
  })

  test("ambient authoring types accept extendType, literals().default(), and ObjectAction distinctFrom", () => {
    const check = (norn: typeof Norn) => {
      const ext = norn.extendType("stock.Event", { namespace: "warehouse", title: "Aisle", version: "1.0.0", targetVersion: "0.2.0", fields: { aisle: norn.string().optional(), tier: norn.literals(["cold", "ambient"]).default("ambient") } })
      const act = norn.action({
        id: "warehouse.event.assign", title: "Assign", version: "1.0.0",
        input: Schema.Struct({ id: Schema.String, warehouse__aisle: Schema.String }), output: Schema.Struct({ id: Schema.String }),
        slice: [{ name: "ev", type: ext, key: { input: "id" } }],
        derive: [{ field: "warehouse__aisle", expression: (ctx) => ctx.slice.ev.warehouse__aisle ?? ctx.input.warehouse__aisle }],
        effect: { kind: "fire_transition", type: ext, objectIdField: "id", lifecycle: "status", transition: "confirm", setFields: { warehouse__aisle: "warehouse__aisle" } },
        distinctFrom: [{ target: "warehouse.event.other", reason: "Separate workflow." }],
      })
      const obj = norn.object("demo.Parcel", {
        title: "Parcel", fields: { id: norn.string(), status: norn.literals(["draft", "shipped"]).default("draft") },
        actions: {
          create: norn.create({ distinctFrom: [{ target: "demo.parcel.import", reason: "Manual vs bulk." }] }),
          ship: norn.transition({ lifecycle: "status", transition: "ship", setFields: { warehouse__aisle: "aisle" }, distinctFrom: [{ target: "demo.parcel.expedite", reason: "Standard vs express." }] }),
        },
      })
      return { ext, act, obj }
    }
    expect(typeof check).toBe("function")
  })
})
