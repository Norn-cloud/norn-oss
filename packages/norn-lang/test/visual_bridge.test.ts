import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { Effect, checkContract, checkOracle, checkProperty } from "../../../tools/norn-ts/test/property.ts"
import { formatNorn } from "../src/fmt.ts"
import { CONSTRUCT_INVENTORY, exportInventoryManifest, missingInventoryIds } from "../src/inventory.ts"
import { parseNorn } from "../src/parser.ts"
import { VisualBuilderSession, type VisualObjectDecl } from "../src/visual_bridge.ts"
import {
  FULL_COVERAGE_NORN,
  IFC_LEAK_VISUAL_NORN,
  LIVE_WORKFLOW_NORN,
  LIVE_WORKFLOW_SCENARIO,
} from "./visual_conformance_fixtures.ts"

const ROOT = resolve(import.meta.dir, "../../..")

describe("norn-lang visual builder bridge, opaque nodeIds, commands, inventory coverage, and diagnostics", () => {
  test("machine-readable construct inventory has 100% coverage in FULL_COVERAGE_NORN and formats idempotently", () =>
    Effect.runPromise(
      checkContract(
        "every construct, field, and nested variant in CONSTRUCT_INVENTORY is exercised by FULL_COVERAGE_NORN",
        [{ file: "full_coverage.norn", source: FULL_COVERAGE_NORN }],
        (c) => Effect.sync(() => ({ ast: parseNorn(c.source, c.file), formatted: formatNorn(c.source, c.file) })),
        (c, { ast, formatted }) =>
          Effect.sync(() => {
            const manifest = exportInventoryManifest()
            expect(manifest.total).toBe(CONSTRUCT_INVENTORY.length)
            expect(manifest.total).toBeGreaterThanOrEqual(110)
            expect(missingInventoryIds([ast])).toEqual([])
            expect(formatNorn(formatted, c.file)).toBe(formatted)

            const session = VisualBuilderSession.fromNorn(formatted, { file: c.file })
            const snap = session.getSnapshot()
            expect(snap.diagnostics).toEqual([])
            expect(snap.draftSource.norn).not.toBeNull()
            expect(snap.draftSource.ts).not.toBeNull()
            const ids = snap.selectionMap.map((a) => a.nodeId)
            expect(new Set(ids).size).toBe(ids.length)
          }),
      ),
    ))

  test("commands preserve opaque nodeIds across renames/inserts/moves, reject stale revisions, and replay idempotently", () =>
    Effect.runPromise(
      checkProperty(
        "typed visual commands enforce expectedRevision, commandId idempotency, sibling insert/move, and stable opaque nodeIds",
        ["session_lifecycle"] as const,
        () =>
          Effect.tryPromise(async () => {
            const session = VisualBuilderSession.empty(
              { file: "shop.norn", namespace: "shop", scope: ["org", "environment"], access: "shop.desk" },
              { foundation: true },
            )
            const initial = session.getSnapshot()
            expect(initial.revision).toBe(1)

            const stale = await session.applyCommand({
              expectedRevision: 99,
              commandId: "cmd-stale",
              op: { kind: "updateDomain", patch: { version: "2.0.0" } },
            })
            expect(stale.ok).toBe(false)
            if (!stale.ok) {
              expect(stale.code).toBe("NORN-BRIDGE-STALE-REVISION")
              expect(stale.currentRevision).toBe(1)
            }
            expect(session.getSnapshot().revision).toBe(1)

            const addObj = await session.applyCommand({
              expectedRevision: 1,
              commandId: "cmd-add-obj",
              op: {
                kind: "insertNode",
                parentNodeId: initial.draft.rootNodeId,
                collection: "declarations",
                beforeNodeId: initial.draft.declarations[0]!.nodeId,
                node: {
                  kind: "object",
                  name: "Item",
                  implements: ["core.Process"],
                  consumption: "unrestricted",
                  markings: [],
                  properties: [
                    { name: "sku", ty: { kind: "text", maxBytes: 32 }, markings: [] },
                    { name: "qty", ty: { kind: "int", lo: "0", hi: "1000" }, markings: [] },
                  ],
                  links: [],
                  ownedRows: [],
                  unique: [],
                  ledgers: [],
                  noOverlaps: [],
                  laws: [],
                },
              },
            })
            expect(addObj.ok).toBe(true)
            if (!addObj.ok) throw new Error(addObj.message)
            expect(addObj.revision).toBe(2)
            expect(addObj.idempotentReplay).toBe(false)
            const objNodeId = addObj.insertedNodeId!
            const objDecl = addObj.draft.declarations[0] as VisualObjectDecl
            expect(objDecl.nodeId).toBe(objNodeId)
            const skuId = objDecl.properties[0]!.nodeId
            const qtyId = objDecl.properties[1]!.nodeId

            const replay = await session.applyCommand({
              expectedRevision: 1,
              commandId: "cmd-add-obj",
              op: {
                kind: "insertNode",
                parentNodeId: initial.draft.rootNodeId,
                collection: "declarations",
                node: { kind: "refusals", entries: [] },
              },
            })
            expect(replay.ok).toBe(true)
            if (replay.ok) {
              expect(replay.idempotentReplay).toBe(true)
              expect(replay.revision).toBe(2)
              expect(replay.insertedNodeId).toBe(objNodeId)
            }

            const insertMid = await session.applyCommand({
              expectedRevision: 2,
              commandId: "cmd-insert-mid",
              op: {
                kind: "insertNode",
                parentNodeId: objNodeId,
                collection: "properties",
                afterNodeId: skuId,
                node: { name: "price", ty: { kind: "decimal", scale: 2, lo: "0.00", hi: "10000.00" }, markings: [] },
              },
            })
            expect(insertMid.ok).toBe(true)
            if (!insertMid.ok) throw new Error(insertMid.message)
            const priceId = insertMid.insertedNodeId!
            const afterInsertProps = (insertMid.draft.declarations[0] as VisualObjectDecl).properties
            expect(afterInsertProps.map((p) => p.nodeId)).toEqual([skuId, priceId, qtyId])

            const moved = await session.applyCommand({
              expectedRevision: 3,
              commandId: "cmd-move-qty-first",
              op: { kind: "moveNode", nodeId: qtyId, beforeNodeId: skuId },
            })
            expect(moved.ok).toBe(true)
            if (!moved.ok) throw new Error(moved.message)
            const afterMoveProps = (moved.draft.declarations[0] as VisualObjectDecl).properties
            expect(afterMoveProps.map((p) => p.nodeId)).toEqual([qtyId, skuId, priceId])

            const renamed = await session.applyCommand({
              expectedRevision: 4,
              commandId: "cmd-rename-prop",
              op: { kind: "updateNodeField", nodeId: qtyId, fieldPath: "name", value: "stock_qty" },
            })
            expect(renamed.ok).toBe(true)
            if (!renamed.ok) throw new Error(renamed.message)
            const renamedProp = (renamed.draft.declarations[0] as VisualObjectDecl).properties[0]!
            expect(renamedProp.nodeId).toBe(qtyId)
            expect(renamedProp.name).toBe("stock_qty")

            const anchor = session.getSelectionAnchor(qtyId)
            expect(anchor).not.toBeNull()
            expect(anchor!.nornSpan).not.toBeNull()
            expect(session.resolveNodeAtNornLine(anchor!.nornSpan!.line)).toBe(qtyId)
          }),
      ),
    ))

  test("invalid drafts stay strictly separated from admittedSnapshot while diagnostics pin exact nodeId and fieldPath", () =>
    Effect.runPromise(
      checkContract(
        "admittedSnapshot stays untouched when a later draft fails syntax or IFC verification, and IFC errors map to exact nodeId",
        [{ file: "leave_visual.norn", source: LIVE_WORKFLOW_NORN }],
        (item) =>
          Effect.tryPromise(async () => {
            const session = VisualBuilderSession.fromNorn(item.source, { file: item.file, foundation: true })
            const admittedRes = await session.verify()
            const snap1 = admittedRes.admittedSnapshot

            const invalidSyntax = await session.applyCommand({
              expectedRevision: session.getSnapshot().revision,
              commandId: "cmd-break-syntax",
              op: { kind: "replaceFromSource", dsl: "norn", source: "domain broken version 1.0\n  access broken.desk\n" },
            })

            const afterInvalid = session.getSnapshot()

            const leakSession = VisualBuilderSession.fromNorn(IFC_LEAK_VISUAL_NORN, {
              file: "leak_vis.norn",
              foundation: true,
            })
            const leakVerify = await leakSession.verify()
            const leakAction = leakSession.getSnapshot().draft.declarations.find((d) => d.kind === "action")
            const writeNodeId = leakAction?.kind === "action" ? leakAction.sets[0]?.nodeId ?? null : null

            return { admittedRes, snap1, invalidSyntax, afterInvalid, leakVerify, writeNodeId }
          }),
        (_item, out) =>
          Effect.sync(() => {
            expect(out.admittedRes.admitted).toBe(true)
            expect(out.snap1).not.toBeNull()
            expect(out.snap1!.semanticHash).toMatch(/^sha256:/)

            expect(out.invalidSyntax.ok).toBe(true)
            expect(out.afterInvalid.revision).toBe(out.snap1!.revision + 1)
            expect(out.afterInvalid.draftSource.norn).toBeNull()
            expect(out.afterInvalid.diagnostics.length).toBeGreaterThan(0)
            expect(out.afterInvalid.admittedSnapshot).not.toBeNull()
            expect(out.afterInvalid.admittedSnapshot!.semanticHash).toBe(out.snap1!.semanticHash)
            expect(out.afterInvalid.admittedSnapshot!.revision).toBe(out.snap1!.revision)

            expect(out.leakVerify.admitted).toBe(false)
            expect(out.leakVerify.admittedSnapshot).toBeNull()
            const ifc = out.leakVerify.diagnostics.find((d) => d.code === "v2.ifc.flow")
            expect(ifc).toBeDefined()
            expect(ifc!.severity).toBe("error")
            expect(ifc!.nodeId).toBe(out.writeNodeId)
            expect(ifc!.artifactId).toBe("leak_vis.leak_it.action")
            expect(ifc!.span?.file).toBe("leak_vis.norn")
          }),
      ),
    ))

  test("reverse edit from TypeScript and live actor refusals execute end-to-end through the visual bridge", () =>
    Effect.runPromise(
      checkOracle(
        "reverse editing from TS produces the same semantic hash as Visual/Norn and live actor refusals match the scenario",
        [{ tsPath: resolve(ROOT, "crates/norn-cli/tests/fixtures/v2/vault.ts") }],
        {
          oracle: () => Effect.sync(() => ({ reverseOk: true, actorOk: true, actorFailed: 0 })),
          subject: ({ tsPath }) =>
            Effect.tryPromise(async () => {
              const tsSource = readFileSync(tsPath, "utf8")
              const session = VisualBuilderSession.empty({ file: "vault.norn", namespace: "vault" })
              const reversed = await session.applyCommand({
                expectedRevision: 1,
                commandId: "cmd-reverse-ts",
                op: { kind: "replaceFromSource", dsl: "ts", source: tsSource },
              })
              expect(reversed.ok).toBe(true)
              if (reversed.ok) {
                expect(reversed.diagnostics).toEqual([])
                expect(reversed.draft.domain.namespace).toBe("vault")
                expect(reversed.draft.declarations.some((d) => d.kind === "object" && d.name === "Crate")).toBe(true)
              }

              const liveSession = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
                foundation: true,
              })
              const verified = await liveSession.verify()
              expect(verified.admitted).toBe(true)
              const run = await liveSession.runScenario(LIVE_WORKFLOW_SCENARIO, { target: "admitted" })
              return { reverseOk: reversed.ok, actorOk: run.ok, actorFailed: run.failed }
            }),
        },
      ),
    ))
})
