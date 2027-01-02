import { describe, expect, test } from "bun:test"
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { Effect, checkContract, checkOracle, checkProperty } from "../../../tools/norn-ts/test/property.ts"
import { formatNorn } from "../src/fmt.ts"
import {
  collectInventoryCoverage,
  CONSTRUCT_INVENTORY,
  exportInventoryManifest,
  INVENTORY_VERSION,
  missingInventoryIds,
} from "../src/inventory.ts"
import { parseNorn } from "../src/parser.ts"
import { compileNorn, runBoundedProcess } from "../src/runner.ts"
import { NornLangError } from "../src/span.ts"
import { createStudioBuilderHandler, type BuilderGrant, type StudioSessionGrant } from "../src/studio_rpc.ts"
import { VisualBuilderSession, type VisualActionDecl, type VisualGoalDecl, type VisualLabelsDecl, type VisualObjectDecl, type VisualPermissionsDecl, type VisualViewDecl } from "../src/visual_bridge.ts"
import {
  FULL_COVERAGE_NORN,
  IFC_LEAK_VISUAL_NORN,
  LIVE_WORKFLOW_NORN,
  LIVE_WORKFLOW_SCENARIO,
} from "./visual_conformance_fixtures.ts"

const ROOT = resolve(import.meta.dir, "../../..")

describe("norn-lang visual builder bridge, concurrency, studio RPC, inventory coverage, and diagnostics", () => {
  test("machine-readable construct inventory has 100% coverage in FULL_COVERAGE_NORN and derives counts from ids", () =>
    Effect.runPromise(
      checkContract(
        "every construct, field, and nested variant in CONSTRUCT_INVENTORY is exercised by FULL_COVERAGE_NORN",
        [{ file: "full_coverage.norn", source: FULL_COVERAGE_NORN }],
        (c) => Effect.sync(() => ({ ast: parseNorn(c.source, c.file), formatted: formatNorn(c.source, c.file) })),
        (c, { ast, formatted }) =>
          Effect.sync(() => {
            const manifest = exportInventoryManifest()
            expect(manifest.version).toBe(INVENTORY_VERSION)
            expect(manifest.ids.length).toBe(CONSTRUCT_INVENTORY.length)
            expect(manifest.items.length).toBe(manifest.ids.length)
            expect(new Set(manifest.ids).size).toBe(manifest.ids.length)
            expect(missingInventoryIds([ast])).toEqual([])
            const covered = collectInventoryCoverage(ast)
            const manifestSet = new Set(manifest.ids)
            expect([...covered].filter((id) => !manifestSet.has(id))).toEqual([])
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

            const addObjOp = {
              kind: "insertNode" as const,
              parentNodeId: initial.draft.rootNodeId,
              collection: "declarations" as const,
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
            }
            const addObj = await session.applyCommand({
              expectedRevision: 1,
              commandId: "cmd-add-obj",
              op: addObjOp,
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
              op: addObjOp,
            })
            expect(replay.ok).toBe(true)
            if (replay.ok) {
              expect(replay.idempotentReplay).toBe(true)
              expect(replay.revision).toBe(2)
              expect(replay.insertedNodeId).toBe(objNodeId)
            }

            const mismatchedReuse = await session.applyCommand({
              expectedRevision: 1,
              commandId: "cmd-add-obj",
              op: {
                kind: "insertNode",
                parentNodeId: initial.draft.rootNodeId,
                collection: "declarations",
                node: { kind: "refusals", entries: [] },
              },
            })
            expect(mismatchedReuse.ok).toBe(false)
            if (!mismatchedReuse.ok) {
              expect(mismatchedReuse.code).toBe("NORN-BRIDGE-COMMAND-ID-REUSED")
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

  test("concurrent commands, concurrent replaceFromSource, concurrent replays, and verify-vs-edit races stay linearizable", () =>
    Effect.runPromise(
      checkProperty(
        "serialized session commands reject concurrent stale writers, replay duplicates once, and discard stale verify results",
        ["update_race", "source_race", "replay_race", "verify_race"] as const,
        (mode) =>
          Effect.tryPromise(async () => {
            if (mode === "update_race") {
              const session = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
                foundation: true,
              })
              const [resA, resB] = await Promise.all([
                session.applyCommand({
                  expectedRevision: 1,
                  commandId: "a",
                  op: { kind: "updateDomain", patch: { timezone: "UTC" } },
                }),
                session.applyCommand({
                  expectedRevision: 1,
                  commandId: "b",
                  op: { kind: "updateDomain", patch: { timezone: "Europe/Paris" } },
                }),
              ])
              expect(resA.ok).toBe(true)
              expect(resB.ok).toBe(false)
              if (!resB.ok) {
                expect(resB.code).toBe("NORN-BRIDGE-STALE-REVISION")
                expect(resB.currentRevision).toBe(2)
              }
              const snap = session.getSnapshot()
              expect(snap.revision).toBe(2)
              expect(snap.draft.domain.timezone).toBe("UTC")
              return
            }

            if (mode === "source_race") {
              const session = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
                foundation: true,
              })
              const srcUtc = LIVE_WORKFLOW_NORN.replace("access leave_visual.reader", 'access leave_visual.reader\n  timezone "UTC"')
              const srcCairo = LIVE_WORKFLOW_NORN.replace("access leave_visual.reader", 'access leave_visual.reader\n  timezone "Africa/Cairo"')
              const [resA, resB] = await Promise.all([
                session.applyCommand({
                  expectedRevision: 1,
                  commandId: "src-a",
                  op: { kind: "replaceFromSource", dsl: "norn", source: srcUtc },
                }),
                session.applyCommand({
                  expectedRevision: 1,
                  commandId: "src-b",
                  op: { kind: "replaceFromSource", dsl: "norn", source: srcCairo },
                }),
              ])
              expect(resA.ok).toBe(true)
              expect(resB.ok).toBe(false)
              if (!resB.ok) {
                expect(resB.code).toBe("NORN-BRIDGE-STALE-REVISION")
              }
              expect(session.getSnapshot().revision).toBe(2)
              expect(session.getSnapshot().draft.domain.timezone).toBe("UTC")
              return
            }

            if (mode === "replay_race") {
              const session = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
                foundation: true,
              })
              const [r1, r2, r3] = await Promise.all([
                session.applyCommand({
                  expectedRevision: 1,
                  commandId: "dup-cmd",
                  op: { kind: "updateDomain", patch: { timezone: "UTC" } },
                }),
                session.applyCommand({
                  expectedRevision: 1,
                  commandId: "dup-cmd",
                  op: { kind: "updateDomain", patch: { timezone: "UTC" } },
                }),
                session.applyCommand({
                  expectedRevision: 1,
                  commandId: "dup-cmd",
                  op: { kind: "updateDomain", patch: { timezone: "Europe/Paris" } },
                }),
              ])
              expect(r1.ok).toBe(true)
              expect(r2.ok).toBe(true)
              expect(r3.ok).toBe(false)
              if (r1.ok && r2.ok) {
                expect(r1.revision).toBe(2)
                expect(r2.revision).toBe(2)
                expect(r1.idempotentReplay).toBe(false)
                expect(r2.idempotentReplay).toBe(true)
              }
              if (!r3.ok) {
                expect(r3.code).toBe("NORN-BRIDGE-COMMAND-ID-REUSED")
              }
              expect(session.getSnapshot().revision).toBe(2)
              expect(session.getSnapshot().draft.domain.timezone).toBe("UTC")
              return
            }

            const session = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
              file: "leave_visual.norn",
              foundation: true,
            })
            const verifyPromise = session.verify()
            const editRes = await session.applyCommand({
              expectedRevision: 1,
              commandId: "race-edit",
              op: { kind: "replaceFromSource", dsl: "norn", source: "domain bad version 1.0\n  access bad.desk\n" },
            })
            const verifyRes = await verifyPromise
            expect(editRes.ok).toBe(true)
            expect(verifyRes.stale).toBe(true)
            expect(verifyRes.admitted).toBe(false)
            expect(verifyRes.verifiedRevision).toBe(1)
            expect(verifyRes.revision).toBe(2)
            expect(verifyRes.admittedSnapshot).toBeNull()
            expect(session.getSnapshot().admittedSnapshot).toBeNull()
            expect(session.getSnapshot().diagnostics.length).toBeGreaterThan(0)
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
            expect(out.admittedRes.stale).toBe(false)
            expect(out.admittedRes.verifiedRevision).toBe(1)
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
            expect(out.leakVerify.stale).toBe(false)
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
          oracle: () => Effect.sync(() => ({ reverseOk: true, actorOk: true, actorFailed: 0, scenarioRevision: 1 })),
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
              return { reverseOk: reversed.ok, actorOk: run.ok, actorFailed: run.failed, scenarioRevision: run.revision }
            }),
        },
      ),
    ))

  test("authenticated Studio builder RPC enforces session grants, scope isolation, revision binding, and full E2E endpoints", () =>
    Effect.runPromise(
      checkContract(
        "Studio builder RPC enforces 401/403/404/409 boundaries and serves revision-bound snapshot, command, verify, scenario, and inventory",
        ["studio_rpc_e2e"] as const,
        () =>
          Effect.tryPromise(async () => {
            const sessions = new Map<string, VisualBuilderSession>()
            sessions.set(
              "org_demo/dev/leave-1",
              VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, { file: "leave_visual.norn", foundation: true }),
            )

            const tokens = new Map<string, StudioSessionGrant>([
              ["reader", { actorId: "u-read", orgId: "org_demo", envId: "dev", grants: ["builder.read"] as readonly BuilderGrant[] }],
              [
                "editor",
                {
                  actorId: "u-edit",
                  orgId: "org_demo",
                  envId: "dev",
                  grants: ["builder.read", "builder.write", "builder.verify", "builder.scenario"] as readonly BuilderGrant[],
                },
              ],
              [
                "other-org",
                {
                  actorId: "u-other",
                  orgId: "org_other",
                  envId: "dev",
                  grants: ["builder.read", "builder.write", "builder.verify", "builder.scenario"] as readonly BuilderGrant[],
                },
              ],
            ])

            const handler = createStudioBuilderHandler({
              authenticate: async (req) => {
                const token = req.headers.get("x-session-token")
                return token !== null ? tokens.get(token) ?? null : null
              },
              resolveSession: async (grant, sessionId) =>
                sessions.get(`${grant.orgId}/${grant.envId}/${sessionId}`) ?? null,
            })

            const call = (path: string, init?: RequestInit) => handler(new Request(`http://studio.local${path}`, init))

            const unauth = await call("/api/studio/builder/inventory")
            const invRes = await call("/api/studio/builder/inventory", { headers: { "x-session-token": "reader" } })
            const invJson = (await invRes.json()) as { readonly inventory: { readonly version: string; readonly ids: readonly string[] } }

            const crossOrg = await call("/api/studio/builder/sessions/leave-1/snapshot", {
              headers: { "x-session-token": "other-org" },
            })
            const forbiddenWrite = await call("/api/studio/builder/sessions/leave-1/command", {
              method: "POST",
              headers: { "x-session-token": "reader", "content-type": "application/json" },
              body: JSON.stringify({
                expectedRevision: 1,
                commandId: "no-write",
                op: { kind: "updateDomain", patch: { timezone: "UTC" } },
              }),
            })

            const [cmd1Res, cmd2Res] = await Promise.all([
              call("/api/studio/builder/sessions/leave-1/command", {
                method: "POST",
                headers: { "x-session-token": "editor", "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 1,
                  commandId: "http-a",
                  op: { kind: "updateDomain", patch: { timezone: "UTC" } },
                }),
              }),
              call("/api/studio/builder/sessions/leave-1/command", {
                method: "POST",
                headers: { "x-session-token": "editor", "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 1,
                  commandId: "http-b",
                  op: { kind: "updateDomain", patch: { timezone: "Europe/Paris" } },
                }),
              }),
            ])

            const staleVerify = await call("/api/studio/builder/sessions/leave-1/verify", {
              method: "POST",
              headers: { "x-session-token": "editor", "content-type": "application/json" },
              body: JSON.stringify({ expectedRevision: 1 }),
            })
            const okVerify = await call("/api/studio/builder/sessions/leave-1/verify", {
              method: "POST",
              headers: { "x-session-token": "editor", "content-type": "application/json" },
              body: JSON.stringify({ expectedRevision: 2 }),
            })
            const verifyJson = (await okVerify.json()) as {
              readonly admitted: boolean
              readonly stale: boolean
              readonly verifiedRevision: number
              readonly revision: number
            }

            const okScenario = await call("/api/studio/builder/sessions/leave-1/scenario", {
              method: "POST",
              headers: { "x-session-token": "editor", "content-type": "application/json" },
              body: JSON.stringify({ expectedRevision: 2, target: "admitted", scenario: LIVE_WORKFLOW_SCENARIO }),
            })
            const scenarioJson = (await okScenario.json()) as {
              readonly ok: boolean
              readonly failed: number
              readonly revision: number
            }

            return {
              unauthStatus: unauth.status,
              invStatus: invRes.status,
              invVersion: invJson.inventory.version,
              invCount: invJson.inventory.ids.length,
              crossOrgStatus: crossOrg.status,
              forbiddenWriteStatus: forbiddenWrite.status,
              cmd1Status: cmd1Res.status,
              cmd2Status: cmd2Res.status,
              staleVerifyStatus: staleVerify.status,
              okVerifyStatus: okVerify.status,
              verifyJson,
              okScenarioStatus: okScenario.status,
              scenarioJson,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.unauthStatus).toBe(401)
            expect(out.invStatus).toBe(200)
            expect(out.invVersion).toBe(INVENTORY_VERSION)
            expect(out.invCount).toBe(CONSTRUCT_INVENTORY.length)
            expect(out.crossOrgStatus).toBe(404)
            expect(out.forbiddenWriteStatus).toBe(403)
            expect([out.cmd1Status, out.cmd2Status].sort()).toEqual([200, 409])
            expect(out.staleVerifyStatus).toBe(409)
            expect(out.okVerifyStatus).toBe(200)
            expect(out.verifyJson.admitted).toBe(true)
            expect(out.verifyJson.stale).toBe(false)
            expect(out.verifyJson.verifiedRevision).toBe(2)
            expect(out.verifyJson.revision).toBe(2)
            expect(out.okScenarioStatus).toBe(200)
            expect(out.scenarioJson.ok).toBe(true)
            expect(out.scenarioJson.failed).toBe(0)
            expect(out.scenarioJson.revision).toBe(2)
          }),
      ),
    ))

  test("security and soundness guards block AST injection, prototype fields, snapshot aliasing, invalid-source overwrites, and RPC boundary bypasses", () =>
    Effect.runPromise(
      checkContract(
        "bridge and Studio RPC enforce AST round-trip parity, field allowlists, deep isolation, invalid-source locks, scope matching, and streaming body limits",
        ["hardening_regressions"] as const,
        () =>
          Effect.tryPromise(async () => {
            const session = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
              file: "leave_visual.norn",
              foundation: true,
            })

            const verified = await session.verify()
            expect(verified.admitted).toBe(true)
            expect(verified.admittedSnapshot).not.toBeNull()

            const snapCopy = session.getSnapshot()
            ;(snapCopy.draft.domain as { version: string }).version = "9.9.9"
            ;(snapCopy.draft.declarations as unknown[]).length = 0
            expect(session.getSnapshot().draft.domain.version).toBe("1.0.0")
            expect(session.getSnapshot().draft.declarations.length).toBeGreaterThan(0)

            let admittedMutationBlocked = false
            try {
              ;(verified.admittedSnapshot!.document.domain as { version: string }).version = "9.9.9"
            } catch {
              admittedMutationBlocked = true
            }
            expect(admittedMutationBlocked).toBe(true)
            expect(session.getSnapshot().admittedSnapshot!.document.domain.version).toBe("1.0.0")

            const protoAttempt = await session.applyCommand({
              expectedRevision: 1,
              commandId: "proto-attempt",
              op: {
                kind: "updateNodeField",
                nodeId: session.getSnapshot().draft.declarations[0]!.nodeId,
                fieldPath: "__proto__",
                value: { access: "leave_visual.reader" },
              },
            })
            expect(protoAttempt.ok).toBe(false)
            if (!protoAttempt.ok) {
              expect(protoAttempt.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
            }

            const objNode = session.getSnapshot().draft.declarations.find((d) => d.kind === "object")
            const colAttempt = await session.applyCommand({
              expectedRevision: 1,
              commandId: "col-attempt",
              op: {
                kind: "updateNodeField",
                nodeId: objNode!.nodeId,
                fieldPath: "properties",
                value: [],
              },
            })
            expect(colAttempt.ok).toBe(false)
            if (!colAttempt.ok) {
              expect(colAttempt.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
            }

            const actNode = session.getSnapshot().draft.declarations.find((d) => d.kind === "action")
            const writeNodeId = actNode?.kind === "action" ? actNode.sets[0]!.nodeId : ""
            const snippetInject = await session.applyCommand({
              expectedRevision: 1,
              commandId: "snippet-inject",
              op: {
                kind: "updateNodeField",
                nodeId: writeNodeId,
                fieldPath: "value",
                value: "true\n\npermissions backdoor\n  role intruder\n    | can run all",
              },
            })
            expect(snippetInject.ok).toBe(false)
            if (!snippetInject.ok) {
              expect(snippetInject.code).toBe("NORN-BRIDGE-FIELD-VALUE")
            }

            const newlineInject = await session.applyCommand({
              expectedRevision: 1,
              commandId: "newline-inject",
              op: {
                kind: "updateDomain",
                patch: { access: "leave_visual.reader\n\npermissions backdoor\n  role intruder\n    | can run all" },
              },
            })
            expect(newlineInject.ok).toBe(true)
            if (newlineInject.ok) {
              expect(newlineInject.draftSource.norn).toBeNull()
              expect(newlineInject.draftSource.ts).toBeNull()
              expect(newlineInject.diagnostics.some((d) => d.code === "NORN-BRIDGE-AST-DRIFT")).toBe(true)
            }
            const verifyInjected = await session.verify()
            expect(verifyInjected.admitted).toBe(false)
            expect(verifyInjected.diagnostics.some((d) => d.code === "NORN-BRIDGE-AST-DRIFT")).toBe(true)

            const restoreDomain = await session.applyCommand({
              expectedRevision: 2,
              commandId: "restore-domain",
              op: { kind: "updateDomain", patch: { access: "leave_visual.reader" } },
            })
            expect(restoreDomain.ok).toBe(true)
            expect(restoreDomain.diagnostics).toEqual([])

            const brokenSrc = await session.applyCommand({
              expectedRevision: 3,
              commandId: "broken-raw-src",
              op: { kind: "replaceFromSource", dsl: "norn", source: "domain leave_visual version 1.0\n  access leave_visual.reader\n" },
            })
            expect(brokenSrc.ok).toBe(true)
            if (brokenSrc.ok) {
              expect(brokenSrc.draftSource.rawInvalidSource).not.toBeNull()
              expect(brokenSrc.diagnostics.length).toBeGreaterThan(0)
              expect(brokenSrc.diagnostics.every((d) => d.nodeId === null)).toBe(true)
            }

            const blockedEdit = await session.applyCommand({
              expectedRevision: 4,
              commandId: "blocked-visual-edit",
              op: { kind: "updateDomain", patch: { timezone: "UTC" } },
            })
            expect(blockedEdit.ok).toBe(false)
            if (!blockedEdit.ok) {
              expect(blockedEdit.code).toBe("NORN-BRIDGE-INVALID-RAW-SOURCE")
            }

            const discarded = await session.applyCommand({
              expectedRevision: 4,
              commandId: "discard-raw",
              op: { kind: "discardInvalidSource" },
            })
            expect(discarded.ok).toBe(true)
            if (discarded.ok) {
              expect(discarded.draftSource.rawInvalidSource).toBeNull()
              expect(discarded.draftSource.norn).not.toBeNull()
            }

            const longId = await session.applyCommand({
              expectedRevision: 5,
              commandId: "x".repeat(129),
              op: { kind: "updateDomain", patch: { timezone: "UTC" } },
            })
            expect(longId.ok).toBe(false)
            if (!longId.ok) {
              expect(longId.code).toBe("NORN-BRIDGE-COMMAND-ID")
            }

            const badInsert = await session.applyCommand({
              expectedRevision: 5,
              commandId: "bad-nested-insert",
              op: {
                kind: "insertNode",
                parentNodeId: session.getSnapshot().draft.rootNodeId,
                collection: "declarations",
                node: {
                  kind: "object",
                  name: "BadObj",
                  implements: [],
                  consumption: "unrestricted",
                  markings: [],
                  properties: [null],
                  links: [],
                  ownedRows: [],
                  unique: [],
                  ledgers: [],
                  noOverlaps: [],
                  laws: [],
                },
              },
            })
            expect(badInsert.ok).toBe(false)
            if (!badInsert.ok) {
              expect(badInsert.code).toBe("NORN-BRIDGE-INSERT-INVALID")
            }

            const sessions = new Map<string, VisualBuilderSession>([["org_demo/dev/s1", session]])
            const handler = createStudioBuilderHandler({
              maxBodyBytes: 4096,
              authenticate: async () => ({
                actorId: "u-edit",
                orgId: "org_demo",
                envId: "dev",
                grants: ["builder.read", "builder.write", "builder.verify", "builder.scenario"] as readonly BuilderGrant[],
              }),
              resolveSession: async (grant, sessionId) => sessions.get(`${grant.orgId}/${grant.envId}/${sessionId}`) ?? null,
            })

            const prefixBypass = await handler(new Request("http://studio.local/api/studio/builder-evil/inventory"))
            const badPercent = await handler(new Request("http://studio.local/api/studio/builder/sessions/%zz/snapshot"))

            let pulledChunks = 0
            const bigStream = new ReadableStream<Uint8Array>({
              pull(controller) {
                pulledChunks += 1
                if (pulledChunks > 100) {
                  controller.close()
                  return
                }
                controller.enqueue(new Uint8Array(1024).fill(97))
              },
            })
            const oversizedRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: bigStream,
              }),
            )

            const unknownOpRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({ expectedRevision: 5, commandId: "unk-op", op: { kind: "dropTable" } }),
              }),
            )
            const missingPatchRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({ expectedRevision: 5, commandId: "no-patch", op: { kind: "updateDomain" } }),
              }),
            )
            const nullNodeRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 5,
                  commandId: "null-node",
                  op: {
                    kind: "insertNode",
                    parentNodeId: session.getSnapshot().draft.rootNodeId,
                    collection: "declarations",
                    node: null,
                  },
                }),
              }),
            )

            const scopeMismatchRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/scenario", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 5,
                  target: "admitted",
                  scenario: { ...LIVE_WORKFLOW_SCENARIO, org: "org_other" },
                }),
              }),
            )

            const badNameEdit = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 5,
                  commandId: "bad-obj-name",
                  op: { kind: "updateNodeField", nodeId: objNode!.nodeId, fieldPath: "name", value: "1 bad" },
                }),
              }),
            )
            const verifyInvalidRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/verify", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({ expectedRevision: 6 }),
              }),
            )
            const verifyInvalidJson = (await verifyInvalidRes.json()) as {
              readonly admitted: boolean
              readonly diagnostics: readonly { readonly code: string }[]
            }

            return {
              prefixBypassStatus: prefixBypass.status,
              badPercentStatus: badPercent.status,
              oversizedStatus: oversizedRes.status,
              pulledChunks,
              unknownOpStatus: unknownOpRes.status,
              missingPatchStatus: missingPatchRes.status,
              nullNodeStatus: nullNodeRes.status,
              scopeMismatchStatus: scopeMismatchRes.status,
              badNameEditStatus: badNameEdit.status,
              verifyInvalidStatus: verifyInvalidRes.status,
              verifyInvalidAdmitted: verifyInvalidJson.admitted,
              verifyInvalidDiagCount: verifyInvalidJson.diagnostics.length,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.prefixBypassStatus).toBe(404)
            expect(out.badPercentStatus).toBe(400)
            expect(out.oversizedStatus).toBe(413)
            expect(out.pulledChunks).toBeLessThan(15)
            expect(out.unknownOpStatus).toBe(400)
            expect(out.missingPatchStatus).toBe(400)
            expect(out.nullNodeStatus).toBe(400)
            expect(out.scopeMismatchStatus).toBe(403)
            expect(out.badNameEditStatus).toBe(200)
            expect(out.verifyInvalidStatus).toBe(200)
            expect(out.verifyInvalidAdmitted).toBe(false)
            expect(out.verifyInvalidDiagCount).toBeGreaterThan(0)
          }),
      ),
    ))

  test("round-2 regressions lock scenario file-path isolation, type-snippet modifiers, receipt/lifecycle validation, canonical state order, and comment preservation", () =>
    Effect.runPromise(
      checkContract(
        "bridge and Studio RPC reject host-path scenario fields, property modifiers in type snippets, bad field types, deep nesting, and silent comment stripping while keeping lifecycle edits drift-free",
        ["r2_regressions"] as const,
        () =>
          Effect.tryPromise(async () => {
            const standaloneFirstNorn = `domain lc_demo version 1.0.0
  scoped_by org, environment
  access lc_demo.desk

object Ticket [core.Process]
  status as open | parked | settled | confirmed
  states starts at open
    | parked
    | open -> settled by settle
    | settled -> confirmed by confirm

action settle
  pins t as Ticket
  set
    | t.status = settled

action confirm
  pins t as Ticket
  set
    | t.status = confirmed

action skip
  pins t as Ticket
  set
    | t.status = confirmed

permissions desk
  role clerk
`
            const lcSession = VisualBuilderSession.fromNorn(standaloneFirstNorn, {
              file: "lc_demo.norn",
              foundation: true,
            })
            const lcSnap0 = lcSession.getSnapshot()
            expect(lcSnap0.diagnostics).toEqual([])
            expect(lcSnap0.draftSource.norn).not.toBeNull()

            const ticketObj = lcSnap0.draft.declarations.find((d) => d.kind === "object") as VisualObjectDecl
            const lcNode = ticketObj.lifecycle!
            const firstTrId = lcNode.transitions[0]!.nodeId
            const secondTrId = lcNode.transitions[1]!.nodeId

            const insertBefore = await lcSession.applyCommand({
              expectedRevision: 1,
              commandId: "tr-insert-before",
              op: {
                kind: "insertNode",
                parentNodeId: lcNode.nodeId,
                collection: "transitions",
                beforeNodeId: firstTrId,
                node: { from: "open", to: "confirmed", by: "skip" },
              },
            })
            expect(insertBefore.ok).toBe(true)
            if (insertBefore.ok) {
              expect(insertBefore.diagnostics).toEqual([])
              expect(insertBefore.draftSource.norn).not.toBeNull()
            }

            const moveBefore = await lcSession.applyCommand({
              expectedRevision: 2,
              commandId: "tr-move-before",
              op: {
                kind: "moveNode",
                nodeId: secondTrId,
                beforeNodeId: firstTrId,
              },
            })
            expect(moveBefore.ok).toBe(true)
            if (moveBefore.ok) {
              expect(moveBefore.diagnostics).toEqual([])
              expect(moveBefore.draftSource.norn).not.toBeNull()
            }

            const reTarget = await lcSession.applyCommand({
              expectedRevision: 3,
              commandId: "tr-retarget",
              op: {
                kind: "updateNodeField",
                nodeId: secondTrId,
                fieldPath: "to",
                value: "archived",
              },
            })
            expect(reTarget.ok).toBe(true)
            if (reTarget.ok) {
              expect(reTarget.diagnostics.some((d) => d.code === "NORN-BRIDGE-AST-DRIFT")).toBe(false)
              expect(reTarget.diagnostics.some((d) => d.code === "NORN-LANG-LIFECYCLE-MISMATCH")).toBe(true)
            }

            const restoreTr = await lcSession.applyCommand({
              expectedRevision: 4,
              commandId: "tr-restore",
              op: {
                kind: "updateNodeField",
                nodeId: secondTrId,
                fieldPath: "to",
                value: "confirmed",
              },
            })
            expect(restoreTr.ok).toBe(true)
            if (restoreTr.ok) {
              expect(restoreTr.diagnostics).toEqual([])
              expect(restoreTr.draftSource.norn).not.toBeNull()
            }

            const insertLcNoEndings = await lcSession.applyCommand({
              expectedRevision: 5,
              commandId: "obj-lc-no-endings",
              op: {
                kind: "insertNode",
                parentNodeId: lcSnap0.draft.rootNodeId,
                collection: "declarations",
                node: {
                  kind: "object",
                  name: "Task",
                  implements: ["core.Process"],
                  consumption: "unrestricted",
                  markings: [],
                  properties: [{ name: "status", ty: { kind: "enum", values: ["open", "done"] }, markings: [] }],
                  links: [],
                  ownedRows: [],
                  unique: [],
                  lifecycle: {
                    initial: "open",
                    states: ["open", "done"],
                    transitions: [],
                  },
                  ledgers: [],
                  noOverlaps: [],
                  laws: [],
                },
              },
            })
            expect(insertLcNoEndings.ok).toBe(true)
            if (insertLcNoEndings.ok) {
              expect(insertLcNoEndings.diagnostics).toEqual([])
              expect(insertLcNoEndings.draftSource.norn).not.toBeNull()
            }

            const insertBadEndings = await lcSession.applyCommand({
              expectedRevision: 6,
              commandId: "obj-lc-bad-endings",
              op: {
                kind: "insertNode",
                parentNodeId: lcSnap0.draft.rootNodeId,
                collection: "declarations",
                node: {
                  kind: "object",
                  name: "BadTask",
                  implements: [],
                  consumption: "unrestricted",
                  markings: [],
                  properties: [],
                  links: [],
                  ownedRows: [],
                  unique: [],
                  lifecycle: {
                    initial: "open",
                    states: ["open"],
                    transitions: [],
                    endings: "bad",
                  },
                  ledgers: [],
                  noOverlaps: [],
                  laws: [],
                },
              },
            })
            expect(insertBadEndings.ok).toBe(false)
            if (!insertBadEndings.ok) {
              expect(insertBadEndings.code).toBe("NORN-BRIDGE-INSERT-INVALID")
            }

            const insertValidReceipt = await lcSession.applyCommand({
              expectedRevision: 6,
              commandId: "act-valid-receipt",
              op: {
                kind: "insertNode",
                parentNodeId: lcSnap0.draft.rootNodeId,
                collection: "declarations",
                node: {
                  kind: "action",
                  name: "verify_receipt",
                  confidentialOutcome: [],
                  bindings: [{ mode: "pins", name: "t", objectType: "Ticket" }],
                  ownedRows: [],
                  inputs: [],
                  requires: [],
                  sets: [],
                  transfers: [],
                  timers: [],
                  commands: [],
                  acceptReceipt: {
                    referenceField: "receipt_id",
                    manifestDigest: "sha256:abc",
                    digestProperty: "status",
                    resultBindings: [{ key: "status", value: "out_status" }],
                  },
                },
              },
            })
            expect(insertValidReceipt.ok).toBe(true)
            if (insertValidReceipt.ok) {
              expect(insertValidReceipt.diagnostics).toEqual([])
              expect(insertValidReceipt.draftSource.norn).not.toBeNull()
            }

            const insertBadReceipt = await lcSession.applyCommand({
              expectedRevision: 7,
              commandId: "act-bad-receipt",
              op: {
                kind: "insertNode",
                parentNodeId: lcSnap0.draft.rootNodeId,
                collection: "declarations",
                node: {
                  kind: "action",
                  name: "bad_receipt",
                  confidentialOutcome: [],
                  bindings: [],
                  ownedRows: [],
                  inputs: [],
                  requires: [],
                  sets: [],
                  transfers: [],
                  timers: [],
                  commands: [],
                  acceptReceipt: { key: "k", issuer: "i", maxAge: "1m" },
                },
              },
            })
            expect(insertBadReceipt.ok).toBe(false)
            if (!insertBadReceipt.ok) {
              expect(insertBadReceipt.code).toBe("NORN-BRIDGE-INSERT-INVALID")
            }

            const fullSession = VisualBuilderSession.fromNorn(FULL_COVERAGE_NORN, { file: "full_coverage.norn" })
            const fullSnap = fullSession.getSnapshot()
            const fullObj = fullSnap.draft.declarations.find((d) => d.kind === "object" && d.unique.length > 0) as VisualObjectDecl
            const propId = fullObj.properties[0]!.nodeId
            const uniqId = fullObj.unique[0]!.nodeId

            const restrictedSnippet = await fullSession.applyCommand({
              expectedRevision: 1,
              commandId: "snippet-restricted",
              op: {
                kind: "updateNodeField",
                nodeId: propId,
                fieldPath: "ty",
                value: "1 to 365, restricted to full_cov.secret",
              },
            })
            expect(restrictedSnippet.ok).toBe(false)
            if (!restrictedSnippet.ok) {
              expect(restrictedSnippet.code).toBe("NORN-BRIDGE-FIELD-VALUE")
            }

            const protectedSnippet = await fullSession.applyCommand({
              expectedRevision: 1,
              commandId: "snippet-protected",
              op: {
                kind: "updateNodeField",
                nodeId: propId,
                fieldPath: "ty",
                value: "1 to 365, protected by q",
              },
            })
            expect(protectedSnippet.ok).toBe(false)
            if (!protectedSnippet.ok) {
              expect(protectedSnippet.code).toBe("NORN-BRIDGE-FIELD-VALUE")
            }

            const badUniqueFields = await fullSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-unique-fields",
              op: {
                kind: "updateNodeField",
                nodeId: uniqId,
                fieldPath: "fields",
                value: null,
              },
            })
            expect(badUniqueFields.ok).toBe(false)
            if (!badUniqueFields.ok) {
              expect(badUniqueFields.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
            }

            const badDomainAccessType = await fullSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-domain-access-num",
              op: {
                kind: "updateNodeField",
                nodeId: fullSnap.draft.domain.nodeId,
                fieldPath: "access",
                value: 5,
              },
            })
            expect(badDomainAccessType.ok).toBe(false)
            if (!badDomainAccessType.ok) {
              expect(badDomainAccessType.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
            }

            let deepObj: Record<string, unknown> = { __proto__: { evil: true } }
            for (let i = 0; i < 40; i++) {
              deepObj = { nested: deepObj }
            }
            const deepProtoAttempt = await fullSession.applyCommand({
              expectedRevision: 1,
              commandId: "deep-proto",
              op: {
                kind: "updateNodeField",
                nodeId: propId,
                fieldPath: "ty",
                value: deepObj,
              },
            })
            expect(deepProtoAttempt.ok).toBe(false)

            const commentReplace = await fullSession.applyCommand({
              expectedRevision: 1,
              commandId: "comment-src",
              op: {
                kind: "replaceFromSource",
                dsl: "norn",
                source: `# keep me\n${LIVE_WORKFLOW_NORN}`,
              },
            })
            expect(commentReplace.ok).toBe(true)
            if (commentReplace.ok) {
              expect(commentReplace.draftSource.norn).toBeNull()
              expect(commentReplace.diagnostics.some((d) => d.code === "NORN-LANG-FMT-COMMENTS")).toBe(true)
            }

            let fromNornCommentBlocked = false
            try {
              VisualBuilderSession.fromNorn(`# keep me\n${LIVE_WORKFLOW_NORN}`, { file: "comment.norn" })
            } catch (err) {
              fromNornCommentBlocked = err instanceof Error && err.message.includes("NORN-LANG-FMT-COMMENTS")
            }
            expect(fromNornCommentBlocked).toBe(true)

            const freshSession = VisualBuilderSession.fromNorn(FULL_COVERAGE_NORN, { file: "full_coverage.norn" })
            const freshSnap = freshSession.getSnapshot()
            const freshObj = freshSnap.draft.declarations.find((d) => d.kind === "object") as VisualObjectDecl
            const freshView = freshSnap.draft.declarations.find((d) => d.kind === "view")!
            const freshSelectId = freshView.kind === "view" ? freshView.show[0]!.nodeId : ""

            const badEnumUpdate = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-enum-ty",
              op: {
                kind: "updateNodeField",
                nodeId: freshObj.properties[0]!.nodeId,
                fieldPath: "ty",
                value: { kind: "enum", values: 5 },
              },
            })
            expect(badEnumUpdate.ok).toBe(false)
            if (!badEnumUpdate.ok) expect(badEnumUpdate.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

            const badBinaryOnly = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-binary-only",
              op: {
                kind: "updateNodeField",
                nodeId: freshView.nodeId,
                fieldPath: "only",
                value: { kind: "binary" },
              },
            })
            expect(badBinaryOnly.ok).toBe(false)
            if (!badBinaryOnly.ok) expect(badBinaryOnly.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

            const badSelectField = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-select-field",
              op: {
                kind: "updateNodeField",
                nodeId: freshSelectId,
                fieldPath: "expr",
                value: { kind: "field" },
              },
            })
            expect(badSelectField.ok).toBe(false)
            if (!badSelectField.ok) expect(badSelectField.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

            const badPropInsert = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-prop-insert-ty",
              op: {
                kind: "insertNode",
                parentNodeId: freshObj.nodeId,
                collection: "properties",
                node: { name: "bad_p", ty: { kind: "enum", values: 5 }, markings: [] },
              },
            })
            expect(badPropInsert.ok).toBe(false)
            if (!badPropInsert.ok) expect(badPropInsert.code).toBe("NORN-BRIDGE-INSERT-INVALID")

            const unknownKeyDecl = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "unknown-key-decl",
              op: {
                kind: "insertNode",
                parentNodeId: freshSnap.draft.rootNodeId,
                collection: "declarations",
                node: {
                  kind: "action",
                  name: "typo_act",
                  acess: "full_coverage.desk",
                  confidentialOutcome: [],
                  bindings: [],
                  ownedRows: [],
                  inputs: [],
                  requires: [],
                  sets: [],
                  transfers: [],
                  timers: [],
                  commands: [],
                },
              },
            })
            expect(unknownKeyDecl.ok).toBe(false)
            if (!unknownKeyDecl.ok) expect(unknownKeyDecl.code).toBe("NORN-BRIDGE-INSERT-INVALID")

            const badCountField = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-count-field",
              op: {
                kind: "updateNodeField",
                nodeId: freshSelectId,
                fieldPath: "expr",
                value: { kind: "agg", fn: "count", field: "price" },
              },
            })
            expect(badCountField.ok).toBe(false)
            if (!badCountField.ok) expect(badCountField.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

            const freshAction = freshSnap.draft.declarations.find((d) => d.kind === "action")!
            const badCmdFieldTypo = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "bad-cmd-field-typo",
              op: {
                kind: "insertNode",
                parentNodeId: freshAction.nodeId,
                collection: "commands",
                node: {
                  connector: "erp",
                  operation: "create",
                  doctype: "Payment",
                  fields: [{ key: "order", value: "ids.order", typo: true }],
                },
              },
            })
            expect(badCmdFieldTypo.ok).toBe(false)
            if (!badCmdFieldTypo.ok) expect(badCmdFieldTypo.code).toBe("NORN-BRIDGE-INSERT-INVALID")

            const commentSnippet = await freshSession.applyCommand({
              expectedRevision: 1,
              commandId: "comment-snippet",
              op: {
                kind: "updateNodeField",
                nodeId: freshObj.properties[0]!.nodeId,
                fieldPath: "ty",
                value: "Bool # , restricted to x.y",
              },
            })
            expect(commentSnippet.ok).toBe(false)
            if (!commentSnippet.ok) expect(commentSnippet.code).toBe("NORN-BRIDGE-FIELD-VALUE")
            expect(freshSession.getSnapshot().revision).toBe(1)

            const liveSession = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
              file: "leave_visual.norn",
              foundation: true,
            })
            await liveSession.verify()
            const sessions = new Map<string, VisualBuilderSession>([["org_demo/dev/s1", liveSession]])
            const handler = createStudioBuilderHandler({
              authenticate: async () => ({
                actorId: "u-edit",
                orgId: "org_demo",
                envId: "dev",
                grants: ["builder.read", "builder.write", "builder.verify", "builder.scenario"] as readonly BuilderGrant[],
              }),
              resolveSession: async (grant, sessionId) => sessions.get(`${grant.orgId}/${grant.envId}/${sessionId}`) ?? null,
            })

            const basePacksRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/scenario", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 1,
                  target: "admitted",
                  scenario: { ...LIVE_WORKFLOW_SCENARIO, basePacks: ["/etc/shadow"] },
                }),
              }),
            )
            const packFieldRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/scenario", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 1,
                  target: "admitted",
                  scenario: { ...LIVE_WORKFLOW_SCENARIO, pack: { source: "/etc/passwd" } },
                }),
              }),
            )
            const applyStepRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/scenario", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 1,
                  target: "admitted",
                  scenario: {
                    name: "probe",
                    org: "org_demo",
                    env: "dev",
                    steps: [{ op: "apply", source: "/etc/passwd" }],
                  },
                }),
              }),
            )
            const forkPlanStepRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/scenario", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 1,
                  target: "admitted",
                  scenario: {
                    name: "fork_probe",
                    org: "org_demo",
                    env: "dev",
                    steps: [{ op: "fork", world: "w1", steps: [{ op: "plan", artifacts: "/etc/shadow" }] }],
                  },
                }),
              }),
            )
            const okScenarioRes = await handler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/scenario", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 1,
                  target: "admitted",
                  scenario: LIVE_WORKFLOW_SCENARIO,
                }),
              }),
            )
            const okScenarioText = await okScenarioRes.text()

            return {
              basePacksStatus: basePacksRes.status,
              packFieldStatus: packFieldRes.status,
              applyStepStatus: applyStepRes.status,
              forkPlanStepStatus: forkPlanStepRes.status,
              okScenarioStatus: okScenarioRes.status,
              leaksTempDir: okScenarioText.includes("norn-lang-test-"),
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.basePacksStatus).toBe(400)
            expect(out.packFieldStatus).toBe(400)
            expect(out.applyStepStatus).toBe(400)
            expect(out.forkPlanStepStatus).toBe(400)
            expect(out.okScenarioStatus).toBe(200)
            expect(out.leaksTempDir).toBe(false)
          }),
      ),
    ))

  test("TS reverse-import confinement, async timed subprocesses, sanitized scenario errors, and Origin/Content-Type enforcement", () =>
    Effect.runPromise(
      checkContract(
        "confined TS import rejects all non-@norn/authoring/v2 imports without touching disk, runner uses bounded async subprocesses, and RPC enforces Origin/Content-Type and sanitized errors",
        ["confinement_and_rpc_hardening"] as const,
        () =>
          Effect.tryPromise(async () => {
            const runnerSrc = readFileSync(resolve(import.meta.dir, "../src/runner.ts"), "utf8")
            expect(runnerSrc.includes("spawnSync")).toBe(false)

            const disallowedTsInputs = [
              `import x from "../secret"\nexport const a = x`,
              `import type { A } from "../secret"\nexport const a = 1`,
              `export * from "../secret"`,
              `export type { X } from "../secret"`,
              `import x from "\\u002e\\u002e/secret"\nexport const a = x`,
              `import "../secret"`,
              `const x = import("../secret")`,
              `type T = typeof import("../secret")`,
              `const x = require("../secret")`,
              `import x = require("../secret")`,
              `import x fr\\u006fm "../secret"`,
              `/// <reference path="../secret" />\nexport const a = 1`,
              `import fs from "node:fs"\nexport const a = fs`,
              `import { x } from "./sibling"\nexport const a = x`,
              `//\rimport type { X } from "../secret"\nexport const a = 1`,
              `//\u2028import type { X } from "../secret"\nexport const a = 1`,
              `//\u2029export type { X } from "../secret"\nexport const a = 1`,
              `const r = /[/*]/;\nimport type { X } from "../secret"\n/* */\nexport const a = 1`,
              `import type { A } from\u00A0"../secret"\nexport const a = 1`,
              `export type * from\u3000"../secret"`,
              `import\uFEFF"../secret"`,
              `import { Norn } from "@norn/authoring/v2"\nexport const a = 1\u0007`,
              `import { Norn } from "@norn/authoring/v2"\nexport\u000Bconst a = 1`,
              `import { Norn } from "@norn/authoring/v2"\nexport\u000Cconst a = 1`,
            ]

            const vaultWithBlockDoc = `/* doc note: /// <reference path="example" /> — café */\n${readFileSync(
              resolve(ROOT, "crates/norn-cli/tests/fixtures/v2/vault.ts"),
              "utf8",
            )}`
            const docSession = VisualBuilderSession.empty({ file: "vault.norn", namespace: "vault" })
            const docImport = await docSession.applyCommand({
              expectedRevision: 1,
              commandId: "doc-comment-vault",
              op: { kind: "replaceFromSource", dsl: "ts", source: vaultWithBlockDoc },
            })
            expect(docImport.ok).toBe(true)
            if (docImport.ok) {
              expect(docImport.diagnostics).toEqual([])
              expect(docImport.draftSource.norn).not.toBeNull()
            }

            let streamKilled = false
            let stderrCancelled = false
            let streamFailed = false
            let resolveExited!: (code: number) => void
            const mockExited = new Promise<number>((res) => {
              resolveExited = res
            })
            const failingStdout = new ReadableStream<Uint8Array>({
              pull() {
                throw new Error("boom stream")
              },
            })
            const hangingStderr = new ReadableStream<Uint8Array>({
              cancel() {
                stderrCancelled = true
              },
            })
            try {
              await runBoundedProcess({
                stdout: failingStdout,
                stderr: hangingStderr,
                exited: mockExited,
                kill() {
                  streamKilled = true
                  resolveExited(137)
                },
              })
            } catch {
              streamFailed = true
            }
            expect(streamFailed).toBe(true)
            expect(streamKilled).toBe(true)
            expect(stderrCancelled).toBe(true)

            const bigTimeoutCompile = await compileNorn(LIVE_WORKFLOW_NORN, {
              file: "leave_visual.norn",
              timeoutMs: 2 ** 31 + 1000,
            })
            expect(bigTimeoutCompile.artifacts.length).toBeGreaterThan(0)

            const confSession = VisualBuilderSession.empty({ file: "conf.norn", namespace: "conf" })
            const refusedCodes: string[] = []
            for (let i = 0; i < disallowedTsInputs.length; i++) {
              const res = await confSession.applyCommand({
                expectedRevision: i + 1,
                commandId: `conf-ts-${i}`,
                op: { kind: "replaceFromSource", dsl: "ts", source: disallowedTsInputs[i]! },
              })
              expect(res.ok).toBe(true)
              if (res.ok) {
                expect(res.draftSource.norn).toBeNull()
                refusedCodes.push(res.diagnostics[0]?.code ?? "")
              }
            }

            const tmpDir = mkdtempSync(join(tmpdir(), "norn-timeout-test-"))
            let timeoutCode = ""
            let outputLimitCode = ""
            let eventLoopTicked = false
            let sanitizedScenarioStatus = 0
            let sanitizedScenarioMsg = ""
            let timeoutScenarioStatus = 0
            let noAdmittedStatus = 0
            let noAdmittedMsg = ""
            try {
              const slowBin = join(tmpDir, "slow.sh")
              writeFileSync(slowBin, "#!/bin/sh\nsleep 5\n", "utf8")
              chmodSync(slowBin, 0o755)

              const tickTimer = setTimeout(() => {
                eventLoopTicked = true
              }, 20)
              try {
                await compileNorn(LIVE_WORKFLOW_NORN, {
                  file: "leave_visual.norn",
                  nornBin: slowBin,
                  timeoutMs: 120,
                })
              } catch (err) {
                if (err instanceof NornLangError) {
                  timeoutCode = err.diagnostics[0]?.code ?? ""
                }
              } finally {
                clearTimeout(tickTimer)
              }

              const noisyBin = join(tmpDir, "noisy.sh")
              writeFileSync(noisyBin, "#!/bin/sh\nhead -c 8192 /dev/zero | tr '\\0' 'a'\n", "utf8")
              chmodSync(noisyBin, 0o755)
              try {
                await compileNorn(LIVE_WORKFLOW_NORN, {
                  file: "leave_visual.norn",
                  nornBin: noisyBin,
                  maxOutputBytes: 1024,
                })
              } catch (err) {
                if (err instanceof NornLangError) {
                  outputLimitCode = err.diagnostics[0]?.code ?? ""
                }
              }

              const brokenSession = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
                nornBin: join(tmpDir, "secret-missing-host-binary"),
              })
              const slowSession = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
                nornBin: slowBin,
                timeoutMs: 120,
              })
              const unadmittedSession = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
              })
              const sessions = new Map<string, VisualBuilderSession>([
                ["org_demo/dev/broken", brokenSession],
                ["org_demo/dev/slow", slowSession],
                ["org_demo/dev/unadmitted", unadmittedSession],
              ])
              const handler = createStudioBuilderHandler({
                authenticate: async (req) =>
                  req.headers.get("x-token") === "ok"
                    ? {
                        actorId: "u-1",
                        orgId: "org_demo",
                        envId: "dev",
                        grants: ["builder.read", "builder.write", "builder.verify", "builder.scenario"] as readonly BuilderGrant[],
                      }
                    : null,
                resolveSession: async (grant, sessionId) => sessions.get(`${grant.orgId}/${grant.envId}/${sessionId}`) ?? null,
              })

              const unauthBadPost = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/unadmitted/command", {
                  method: "POST",
                  headers: { "content-type": "text/plain", origin: "https://evil.example" },
                  body: "{}",
                }),
              )
              expect(unauthBadPost.status).toBe(401)

              const badContentType = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/unadmitted/command", {
                  method: "POST",
                  headers: { "x-token": "ok", "content-type": "text/plain" },
                  body: "{}",
                }),
              )
              expect(badContentType.status).toBe(415)
              expect(badContentType.headers.get("x-content-type-options")).toBe("nosniff")

              const crossOriginPost = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/unadmitted/command", {
                  method: "POST",
                  headers: {
                    "x-token": "ok",
                    "content-type": "application/json; charset=utf-8",
                    origin: "https://evil.example",
                  },
                  body: JSON.stringify({ expectedRevision: 1, commandId: "c1", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
                }),
              )
              expect(crossOriginPost.status).toBe(403)

              const sameOriginPost = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/unadmitted/command", {
                  method: "POST",
                  headers: {
                    "x-token": "ok",
                    "content-type": "application/json; charset=utf-8",
                    origin: "http://studio.local",
                  },
                  body: JSON.stringify({ expectedRevision: 1, commandId: "c-same", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
                }),
              )
              expect(sameOriginPost.status).toBe(200)

              const strictOriginHandler = createStudioBuilderHandler({
                allowedOrigins: ["https://studio.norn.cloud"],
                authenticate: async () => ({
                  actorId: "u-1",
                  orgId: "org_demo",
                  envId: "dev",
                  grants: ["builder.read", "builder.write"] as readonly BuilderGrant[],
                }),
                resolveSession: async (grant, sessionId) => sessions.get(`${grant.orgId}/${grant.envId}/${sessionId}`) ?? null,
              })
              const missingOriginRes = await strictOriginHandler(
                new Request("http://studio.local/api/studio/builder/sessions/unadmitted/command", {
                  method: "POST",
                  headers: { "content-type": "application/json" },
                  body: JSON.stringify({ expectedRevision: 2, commandId: "c-no-orig", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
                }),
              )
              expect(missingOriginRes.status).toBe(403)

              const allowedOriginRes = await strictOriginHandler(
                new Request("http://studio.local/api/studio/builder/sessions/unadmitted/command", {
                  method: "POST",
                  headers: { "content-type": "application/json", origin: "https://studio.norn.cloud" },
                  body: JSON.stringify({ expectedRevision: 2, commandId: "c-allow-orig", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
                }),
              )
              expect(allowedOriginRes.status).toBe(200)

              const brokenRes = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/broken/scenario", {
                  method: "POST",
                  headers: { "x-token": "ok", "content-type": "application/json" },
                  body: JSON.stringify({ expectedRevision: 1, target: "draft", scenario: LIVE_WORKFLOW_SCENARIO }),
                }),
              )
              sanitizedScenarioStatus = brokenRes.status
              sanitizedScenarioMsg = ((await brokenRes.json()) as { readonly message: string }).message

              const brokenVerifyRes = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/broken/verify", {
                  method: "POST",
                  headers: { "x-token": "ok", "content-type": "application/json" },
                  body: JSON.stringify({ expectedRevision: 1 }),
                }),
              )
              const brokenVerifyJson = (await brokenVerifyRes.json()) as {
                readonly admitted: boolean
                readonly diagnostics: readonly { readonly code: string; readonly message: string }[]
              }
              expect(brokenVerifyRes.status).toBe(200)
              expect(brokenVerifyJson.admitted).toBe(false)
              expect(brokenVerifyJson.diagnostics[0]?.code).toBe("NORN-BRIDGE-VERIFY-ERROR")
              expect(brokenVerifyJson.diagnostics[0]?.message).toBe("verification failed")

              const slowRes = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/slow/scenario", {
                  method: "POST",
                  headers: { "x-token": "ok", "content-type": "application/json" },
                  body: JSON.stringify({ expectedRevision: 1, target: "draft", scenario: LIVE_WORKFLOW_SCENARIO }),
                }),
              )
              timeoutScenarioStatus = slowRes.status

              const noAdmRes = await handler(
                new Request("http://studio.local/api/studio/builder/sessions/unadmitted/scenario", {
                  method: "POST",
                  headers: { "x-token": "ok", "content-type": "application/json" },
                  body: JSON.stringify({ target: "admitted", scenario: LIVE_WORKFLOW_SCENARIO }),
                }),
              )
              noAdmittedStatus = noAdmRes.status
              noAdmittedMsg = ((await noAdmRes.json()) as { readonly message: string }).message
            } finally {
              rmSync(tmpDir, { recursive: true, force: true })
            }

            return {
              refusedAll: refusedCodes.length === disallowedTsInputs.length && refusedCodes.every((c) => c === "NORN-BRIDGE-TS-IMPORT-REFUSED"),
              timeoutCode,
              outputLimitCode,
              eventLoopTicked,
              sanitizedScenarioStatus,
              sanitizedScenarioMsg,
              timeoutScenarioStatus,
              noAdmittedStatus,
              noAdmittedMsg,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.refusedAll).toBe(true)
            expect(out.timeoutCode).toBe("NORN-LANG-TIMEOUT")
            expect(out.outputLimitCode).toBe("NORN-LANG-OUTPUT-LIMIT")
            expect(out.eventLoopTicked).toBe(true)
            expect(out.sanitizedScenarioStatus).toBe(400)
            expect(out.sanitizedScenarioMsg).toBe("scenario execution failed")
            expect(out.timeoutScenarioStatus).toBe(504)
            expect(out.noAdmittedStatus).toBe(400)
            expect(out.noAdmittedMsg).toBe("no admitted snapshot exists yet")
          }),
      ),
    ))

  test("visual bridge blocks silent roleGrant wildcard escalation, empty() source injection, view limit drift, empty optional strings, and returns appliedRevision on replay", () =>
    Effect.runPromise(
      checkProperty(
        "visual bridge enforces explicit roleGrant runAll, strict empty() init validation, normalized view limits, non-empty optional strings, and appliedRevision on replay",
        ["role_grant_escalation", "empty_init_injection", "view_limit_roundtrip", "optional_strings_and_replay"] as const,
        (mode) =>
          Effect.tryPromise(async () => {
            if (mode === "role_grant_escalation") {
              const session = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "leave_visual.norn",
                foundation: true,
              })
              const snap0 = session.getSnapshot()
              const readerPerm = snap0.draft.declarations.find(
                (d): d is VisualPermissionsDecl => d.kind === "permissions" && d.id === "reader",
              )!
              const workflowPerm = snap0.draft.declarations.find(
                (d): d is VisualPermissionsDecl => d.kind === "permissions" && d.id === "workflow_access",
              )!
              expect(readerPerm.roles[0]!.runAll).toBe(true)
              const editorRole = workflowPerm.roles.find((r) => r.role === "editor")!
              expect(editorRole.runAll).toBe(false)
              expect(editorRole.run).toEqual(["submit_leave"])

              const clearRun = await session.applyCommand({
                expectedRevision: 1,
                commandId: "clear-editor-run",
                op: { kind: "updateNodeField", nodeId: editorRole.nodeId, fieldPath: "run", value: [] },
              })
              expect(clearRun.ok).toBe(false)
              if (!clearRun.ok) expect(clearRun.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
              expect(session.getSnapshot().revision).toBe(1)
              expect(session.getSnapshot().draftSource.ts).toContain('grants: { "editor": [submit_leave]')

              const insertEmpty = await session.applyCommand({
                expectedRevision: 1,
                commandId: "insert-empty-role",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "intruder", run: [], reveal: [], declassify: [] },
                },
              })
              expect(insertEmpty.ok).toBe(false)
              if (!insertEmpty.ok) expect(insertEmpty.code).toBe("NORN-BRIDGE-INSERT-INVALID")

              const insertExplicitFalseEmpty = await session.applyCommand({
                expectedRevision: 1,
                commandId: "insert-false-empty-role",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "intruder", runAll: false, run: [], reveal: [], declassify: [] },
                },
              })
              expect(insertExplicitFalseEmpty.ok).toBe(false)
              if (!insertExplicitFalseEmpty.ok) expect(insertExplicitFalseEmpty.code).toBe("NORN-BRIDGE-INSERT-INVALID")

              const insertMixedRunAll = await session.applyCommand({
                expectedRevision: 1,
                commandId: "insert-mixed-runall",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "mixed", runAll: true, run: ["submit_leave"], reveal: [], declassify: [] },
                },
              })
              expect(insertMixedRunAll.ok).toBe(false)
              if (!insertMixedRunAll.ok) expect(insertMixedRunAll.code).toBe("NORN-BRIDGE-INSERT-INVALID")

              const insertMixedAllToken = await session.applyCommand({
                expectedRevision: 1,
                commandId: "insert-mixed-all-token",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "mixed2", run: ["all", "submit_leave"], reveal: [], declassify: [] },
                },
              })
              expect(insertMixedAllToken.ok).toBe(false)
              if (!insertMixedAllToken.ok) expect(insertMixedAllToken.code).toBe("NORN-BRIDGE-INSERT-INVALID")

              const insertFalseWithAllToken = await session.applyCommand({
                expectedRevision: 1,
                commandId: "insert-false-all-token",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "mixed3", runAll: false, run: ["all"], reveal: [], declassify: [] },
                },
              })
              expect(insertFalseWithAllToken.ok).toBe(false)
              if (!insertFalseWithAllToken.ok) expect(insertFalseWithAllToken.code).toBe("NORN-BRIDGE-INSERT-INVALID")

              const insertRevealOnly = await session.applyCommand({
                expectedRevision: 1,
                commandId: "insert-reveal-only",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "auditor", run: [], reveal: ["leave_visual.secret"], declassify: [] },
                },
              })
              expect(insertRevealOnly.ok).toBe(true)
              if (!insertRevealOnly.ok) throw new Error(insertRevealOnly.message)
              expect(insertRevealOnly.diagnostics).toEqual([])
              expect(insertRevealOnly.draftSource.ts).toContain('reveal: { "auditor": ["leave_visual.secret"] }')
              expect(insertRevealOnly.draftSource.ts).not.toContain('roles: ["auditor"]')
              const auditorId = insertRevealOnly.insertedNodeId!

              const clearAuditorReveal = await session.applyCommand({
                expectedRevision: 2,
                commandId: "clear-auditor-reveal",
                op: { kind: "updateNodeField", nodeId: auditorId, fieldPath: "reveal", value: [] },
              })
              expect(clearAuditorReveal.ok).toBe(false)
              if (!clearAuditorReveal.ok) expect(clearAuditorReveal.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

              const insertWildcard = await session.applyCommand({
                expectedRevision: 2,
                commandId: "insert-wildcard",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "superadmin", runAll: true, run: [], reveal: [], declassify: [] },
                },
              })
              expect(insertWildcard.ok).toBe(true)
              if (!insertWildcard.ok) throw new Error(insertWildcard.message)
              expect(insertWildcard.diagnostics).toEqual([])
              expect(insertWildcard.draftSource.ts).toContain('roles: ["superadmin"]')
              const superId = insertWildcard.insertedNodeId!

              const disableWildcardEmpty = await session.applyCommand({
                expectedRevision: 3,
                commandId: "disable-wildcard-empty",
                op: { kind: "updateNodeField", nodeId: superId, fieldPath: "runAll", value: false },
              })
              expect(disableWildcardEmpty.ok).toBe(false)
              if (!disableWildcardEmpty.ok) expect(disableWildcardEmpty.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

              const narrowWildcard = await session.applyCommand({
                expectedRevision: 3,
                commandId: "narrow-wildcard",
                op: { kind: "updateNodeField", nodeId: superId, fieldPath: "run", value: ["submit_leave"] },
              })
              expect(narrowWildcard.ok).toBe(true)
              if (!narrowWildcard.ok) throw new Error(narrowWildcard.message)
              expect(narrowWildcard.diagnostics).toEqual([])
              expect(narrowWildcard.draftSource.ts).not.toContain('roles: ["superadmin"]')
              expect(narrowWildcard.draftSource.ts).toContain('"superadmin": [submit_leave]')

              const insertAllToken = await session.applyCommand({
                expectedRevision: 4,
                commandId: "insert-all-token",
                op: {
                  kind: "insertNode",
                  parentNodeId: workflowPerm.nodeId,
                  collection: "roles",
                  node: { role: "ops_admin", run: ["all"], reveal: ["leave_visual.secret"], declassify: [] },
                },
              })
              expect(insertAllToken.ok).toBe(true)
              if (!insertAllToken.ok) throw new Error(insertAllToken.message)
              expect(insertAllToken.diagnostics).toEqual([])
              expect(insertAllToken.draftSource.norn).toContain("| can run all")
              expect(insertAllToken.draftSource.ts).toContain('roles: ["ops_admin"]')
              const opsAdminId = insertAllToken.insertedNodeId!

              const demoteOpsToRevealOnly = await session.applyCommand({
                expectedRevision: 5,
                commandId: "demote-ops-reveal-only",
                op: { kind: "updateNodeField", nodeId: opsAdminId, fieldPath: "run", value: [] },
              })
              expect(demoteOpsToRevealOnly.ok).toBe(true)
              if (!demoteOpsToRevealOnly.ok) throw new Error(demoteOpsToRevealOnly.message)
              expect(demoteOpsToRevealOnly.diagnostics).toEqual([])
              expect(demoteOpsToRevealOnly.draftSource.ts).not.toContain('roles: ["ops_admin"]')
              expect(demoteOpsToRevealOnly.draftSource.ts).toContain('"ops_admin": ["leave_visual.secret"]')

              const deleteSuper = await session.applyCommand({
                expectedRevision: 6,
                commandId: "delete-super",
                op: { kind: "deleteNode", nodeId: superId },
              })
              expect(deleteSuper.ok).toBe(true)
              return
            }

            if (mode === "empty_init_injection") {
              const badInits: readonly Record<string, unknown>[] = [
                { namespace: "vault\npermissions evil\n  role pwn" },
                { namespace: "and" },
                { namespace: "acme.and" },
                { namespace: "acme..shop" },
                { namespace: "acme.__proto__" },
                { namespace: "123bad" },
                { namespace: "" },
                { namespace: "vault", version: "1.0.0\nobject Evil" },
                { namespace: "vault", version: "1.0" },
                { namespace: "vault", version: "1.0.0-rc1" },
                { namespace: "vault", version: "01.0.0" },
                { namespace: "vault", version: "1.01.0" },
                { namespace: "vault", version: "1.0.00" },
                { namespace: "__proto__" },
                { namespace: "constructor" },
                { namespace: "prototype" },
                { namespace: "vault", scope: ["org", "env\npermissions evil\n  role pwn"] },
                { namespace: "vault", scope: ["and"] },
                { namespace: "vault", scope: ["org", "constructor"] },
                { namespace: "vault", scope: ["prototype"] },
                { namespace: "vault", access: "vault.desk\npermissions evil\n  role pwn" },
                { namespace: "vault", access: "desk" },
                { namespace: "vault", access: "vault.desk " },
                { namespace: "vault", access: "vault.and" },
                { namespace: "vault", access: "vault.__proto__" },
                { namespace: "vault", access: "constructor.desk" },
                { namespace: "vault", access: "vault.prototype" },
                { namespace: "vault", timezone: "" },
                { namespace: "vault", timezone: "UTC\nobject Evil" },
                { namespace: "vault", timezone: "Not/A_Real_Zone" },
                { namespace: "vault", timezone: "UTC " },
                { namespace: "vault", file: "" },
                { namespace: "vault", file: "   " },
                { namespace: "vault", file: "bad\nfile.norn" },
                { namespace: "vault", file: "bad\u0085file.norn" },
                { namespace: "vault", file: "bad\u2028file.norn" },
                { namespace: "vault", file: "bad\u2029file.norn" },
                { namespace: "vault", file: "bad\u007ffile.norn" },
              ]
              for (const bad of badInits) {
                let code = ""
                try {
                  VisualBuilderSession.empty(bad as { readonly namespace: string })
                } catch (err) {
                  if (err instanceof NornLangError) code = err.diagnostics[0]?.code ?? ""
                }
                expect(code).toBe("NORN-BRIDGE-INVALID-INIT")
              }

              const clean = VisualBuilderSession.empty({
                file: "vault.norn",
                namespace: "vault",
                version: "1.2.3",
                scope: ["org", "environment"],
                access: "vault.ops",
                timezone: "Africa/Cairo",
              })
              const snap = clean.getSnapshot()
              expect(snap.diagnostics).toEqual([])
              expect(snap.draft.domain.timezone).toBe("Africa/Cairo")
              const perm = snap.draft.declarations[0] as VisualPermissionsDecl
              expect(perm.kind).toBe("permissions")
              expect(perm.id).toBe("ops")
              expect(perm.roles[0]?.runAll).toBe(true)
              expect(snap.draftSource.norn).toContain("| can run all")

              const dotted = VisualBuilderSession.empty({ namespace: "acme.shop" })
              const dottedSnap = dotted.getSnapshot()
              expect(dottedSnap.diagnostics).toEqual([])
              expect(dottedSnap.draft.domain.namespace).toBe("acme.shop")
              expect(dottedSnap.draft.domain.access).toBe("acme.shop.desk")
              return
            }

            if (mode === "view_limit_roundtrip") {
              const session = VisualBuilderSession.fromNorn(FULL_COVERAGE_NORN, { file: "full_coverage.norn" })
              const snap0 = session.getSnapshot()
              const view0 = snap0.draft.declarations.find((d): d is VisualViewDecl => d.kind === "view")!
              expect(view0.limitDefault).toBe(20)
              expect(view0.limitMax).toBe(100)

              const clearMax = await session.applyCommand({
                expectedRevision: 1,
                commandId: "view-clear-max",
                op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitMax", value: null },
              })
              expect(clearMax.ok).toBe(true)
              if (!clearMax.ok) throw new Error(clearMax.message)
              expect(clearMax.diagnostics).toEqual([])
              expect(clearMax.draftSource.norn).not.toBeNull()
              const viewAfterClearMax = clearMax.draft.declarations.find((d): d is VisualViewDecl => d.nodeId === view0.nodeId)!
              expect(viewAfterClearMax.limitDefault).toBe(20)
              expect(viewAfterClearMax.limitMax).toBe(20)

              const raiseMax = await session.applyCommand({
                expectedRevision: 2,
                commandId: "view-raise-max",
                op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitMax", value: 50 },
              })
              expect(raiseMax.ok).toBe(true)
              if (!raiseMax.ok) throw new Error(raiseMax.message)
              expect(raiseMax.diagnostics).toEqual([])
              expect(raiseMax.draftSource.norn).toContain("|> limit 20 max 50")

              const badMaxBelowDef = await session.applyCommand({
                expectedRevision: 3,
                commandId: "view-bad-max",
                op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitMax", value: 10 },
              })
              expect(badMaxBelowDef.ok).toBe(false)
              if (!badMaxBelowDef.ok) expect(badMaxBelowDef.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

              const badDefAboveMax = await session.applyCommand({
                expectedRevision: 3,
                commandId: "view-bad-def",
                op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitDefault", value: 80 },
              })
              expect(badDefAboveMax.ok).toBe(false)
              if (!badDefAboveMax.ok) expect(badDefAboveMax.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

              const clearDef = await session.applyCommand({
                expectedRevision: 3,
                commandId: "view-clear-def",
                op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitDefault", value: null },
              })
              expect(clearDef.ok).toBe(true)
              if (!clearDef.ok) throw new Error(clearDef.message)
              expect(clearDef.diagnostics).toEqual([])
              expect(clearDef.draftSource.norn).not.toBeNull()
              const viewAfterClearDef = clearDef.draft.declarations.find((d): d is VisualViewDecl => d.nodeId === view0.nodeId)!
              expect(viewAfterClearDef.limitDefault).toBeUndefined()
              expect(viewAfterClearDef.limitMax).toBeUndefined()

              const badMaxWithoutDef = await session.applyCommand({
                expectedRevision: 4,
                commandId: "view-max-no-def",
                op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitMax", value: 50 },
              })
              expect(badMaxWithoutDef.ok).toBe(false)
              if (!badMaxWithoutDef.ok) expect(badMaxWithoutDef.code).toBe("NORN-BRIDGE-UPDATE-INVALID")

              const setDefOnly = await session.applyCommand({
                expectedRevision: 4,
                commandId: "view-set-def-only",
                op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitDefault", value: 15 },
              })
              expect(setDefOnly.ok).toBe(true)
              if (!setDefOnly.ok) throw new Error(setDefOnly.message)
              expect(setDefOnly.diagnostics).toEqual([])
              expect(setDefOnly.draftSource.norn).toContain("|> limit 15")
              const viewAfterSetDef = setDefOnly.draft.declarations.find((d): d is VisualViewDecl => d.nodeId === view0.nodeId)!
              expect(viewAfterSetDef.limitDefault).toBe(15)
              expect(viewAfterSetDef.limitMax).toBe(15)

              const insertDefaultOnlyView = await session.applyCommand({
                expectedRevision: 5,
                commandId: "insert-view-def-only",
                op: {
                  kind: "insertNode",
                  parentNodeId: snap0.draft.rootNodeId,
                  collection: "declarations",
                  node: {
                    kind: "view",
                    name: "v_def_only",
                    from: "Wallet",
                    groupBy: [],
                    show: [{ alias: "currency", expr: { kind: "field", name: "currency" } }],
                    sortBy: [],
                    limitDefault: 12,
                  },
                },
              })
              expect(insertDefaultOnlyView.ok).toBe(true)
              if (!insertDefaultOnlyView.ok) throw new Error(insertDefaultOnlyView.message)
              expect(insertDefaultOnlyView.diagnostics).toEqual([])
              expect(insertDefaultOnlyView.draftSource.norn).not.toBeNull()
              const insertedView = insertDefaultOnlyView.draft.declarations.find(
                (d): d is VisualViewDecl => d.nodeId === insertDefaultOnlyView.insertedNodeId,
              )!
              expect(insertedView.limitDefault).toBe(12)
              expect(insertedView.limitMax).toBe(12)

              const insertMaxOnlyView = await session.applyCommand({
                expectedRevision: 6,
                commandId: "insert-view-max-only",
                op: {
                  kind: "insertNode",
                  parentNodeId: snap0.draft.rootNodeId,
                  collection: "declarations",
                  node: {
                    kind: "view",
                    name: "v_max_only",
                    from: "Wallet",
                    groupBy: [],
                    show: [{ alias: "currency", expr: { kind: "field", name: "currency" } }],
                    sortBy: [],
                    limitMax: 50,
                  },
                },
              })
              expect(insertMaxOnlyView.ok).toBe(false)
              if (!insertMaxOnlyView.ok) expect(insertMaxOnlyView.code).toBe("NORN-BRIDGE-INSERT-INVALID")

              const insertBadOrderLimits = await session.applyCommand({
                expectedRevision: 6,
                commandId: "insert-view-bad-limits",
                op: {
                  kind: "insertNode",
                  parentNodeId: snap0.draft.rootNodeId,
                  collection: "declarations",
                  node: {
                    kind: "view",
                    name: "v_bad_lim",
                    from: "Wallet",
                    groupBy: [],
                    show: [{ alias: "currency", expr: { kind: "field", name: "currency" } }],
                    sortBy: [],
                    limitDefault: 50,
                    limitMax: 10,
                  },
                },
              })
              expect(insertBadOrderLimits.ok).toBe(false)
              if (!insertBadOrderLimits.ok) expect(insertBadOrderLimits.code).toBe("NORN-BRIDGE-INSERT-INVALID")

              for (const unsafeVal of [10_001, 1e21, Number.MAX_SAFE_INTEGER + 1, 10.5, 0, -1, Number.NaN] as const) {
                const expectedUpdCode = Number.isFinite(unsafeVal) ? "NORN-BRIDGE-UPDATE-INVALID" : "NORN-BRIDGE-INVALID-OP"
                const expectedInsCode = Number.isFinite(unsafeVal) ? "NORN-BRIDGE-INSERT-INVALID" : "NORN-BRIDGE-INVALID-OP"
                const badUpdateLimit = await session.applyCommand({
                  expectedRevision: 6,
                  commandId: `unsafe-view-limit-upd-${String(unsafeVal)}`,
                  op: { kind: "updateNodeField", nodeId: view0.nodeId, fieldPath: "limitMax", value: unsafeVal },
                })
                expect(badUpdateLimit.ok).toBe(false)
                if (!badUpdateLimit.ok) expect(badUpdateLimit.code).toBe(expectedUpdCode)

                const badInsertLimit = await session.applyCommand({
                  expectedRevision: 6,
                  commandId: `unsafe-view-limit-ins-${String(unsafeVal)}`,
                  op: {
                    kind: "insertNode",
                    parentNodeId: snap0.draft.rootNodeId,
                    collection: "declarations",
                    node: {
                      kind: "view",
                      name: "v_unsafe",
                      from: "Wallet",
                      groupBy: [],
                      show: [{ alias: "currency", expr: { kind: "field", name: "currency" } }],
                      sortBy: [],
                      limitDefault: unsafeVal,
                    },
                  },
                })
                expect(badInsertLimit.ok).toBe(false)
                if (!badInsertLimit.ok) expect(badInsertLimit.code).toBe(expectedInsCode)
              }
              return
            }

            const session = VisualBuilderSession.fromNorn(FULL_COVERAGE_NORN, { file: "full_coverage.norn" })
            const snap = session.getSnapshot()
            const walletObj = snap.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Wallet",
            )!
            const protectedProp = walletObj.properties.find((p) => p.protectedBy !== undefined)!
            const ledgerNode = walletObj.ledgers[0]!
            const actionNode = snap.draft.declarations.find(
              (d): d is VisualActionDecl => d.kind === "action" && d.access !== undefined,
            )!
            const viewNode = snap.draft.declarations.find((d): d is VisualViewDecl => d.kind === "view")!

            const emptyFieldTargets: readonly { readonly nodeId: string; readonly fieldPath: string }[] = [
              { nodeId: snap.draft.domain.nodeId, fieldPath: "timezone" },
              { nodeId: walletObj.nodeId, fieldPath: "extends" },
              { nodeId: protectedProp.nodeId, fieldPath: "protectedBy" },
              { nodeId: ledgerNode.nodeId, fieldPath: "unit" },
              { nodeId: actionNode.nodeId, fieldPath: "access" },
              { nodeId: viewNode.nodeId, fieldPath: "access" },
            ]
            for (let i = 0; i < emptyFieldTargets.length; i++) {
              const target = emptyFieldTargets[i]!
              const res = await session.applyCommand({
                expectedRevision: 1,
                commandId: `empty-opt-${i}`,
                op: { kind: "updateNodeField", nodeId: target.nodeId, fieldPath: target.fieldPath, value: "" },
              })
              expect(res.ok).toBe(false)
              if (!res.ok) expect(res.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
            }

            const emptyDomainTz = await session.applyCommand({
              expectedRevision: 1,
              commandId: "empty-domain-tz",
              op: { kind: "updateDomain", patch: { timezone: "" } },
            })
            expect(emptyDomainTz.ok).toBe(false)
            if (!emptyDomainTz.ok) expect(emptyDomainTz.code).toBe("NORN-BRIDGE-INVALID-OP")

            const c1 = await session.applyCommand({
              expectedRevision: 1,
              commandId: "clear-tz-null",
              op: { kind: "updateNodeField", nodeId: snap.draft.domain.nodeId, fieldPath: "timezone", value: null },
            })
            expect(c1.ok).toBe(true)
            if (!c1.ok) throw new Error(c1.message)
            expect(c1.revision).toBe(2)
            expect(c1.appliedRevision).toBe(2)
            expect(c1.draft.domain.timezone).toBeUndefined()

            const c2 = await session.applyCommand({
              expectedRevision: 2,
              commandId: "clear-view-access-null",
              op: { kind: "updateNodeField", nodeId: viewNode.nodeId, fieldPath: "access", value: null },
            })
            expect(c2.ok).toBe(true)
            if (!c2.ok) throw new Error(c2.message)
            expect(c2.revision).toBe(3)
            expect(c2.appliedRevision).toBe(3)

            const replayC1 = await session.applyCommand({
              expectedRevision: 1,
              commandId: "clear-tz-null",
              op: { kind: "updateNodeField", nodeId: snap.draft.domain.nodeId, fieldPath: "timezone", value: null },
            })
            expect(replayC1.ok).toBe(true)
            if (!replayC1.ok) throw new Error(replayC1.message)
            expect(replayC1.idempotentReplay).toBe(true)
            expect(replayC1.revision).toBe(3)
            expect(replayC1.appliedRevision).toBe(2)

            const goalNode = snap.draft.declarations.find((d): d is VisualGoalDecl => d.kind === "goal")!
            const labelsNode = snap.draft.declarations.find((d): d is VisualLabelsDecl => d.kind === "labels")!
            const customerObj = snap.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.unique.length > 0,
            )!
            const orderObj = snap.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.lifecycle !== undefined,
            )!
            const slotObj = snap.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.noOverlaps.length > 0,
            )!

            const badSortInsert = await session.applyCommand({
              expectedRevision: 3,
              commandId: "ins-empty-sort-col",
              op: {
                kind: "insertNode",
                parentNodeId: viewNode.nodeId,
                collection: "sortBy",
                node: { column: "", direction: "asc" },
              },
            })
            expect(badSortInsert.ok).toBe(false)
            if (!badSortInsert.ok) expect(badSortInsert.code).toBe("NORN-BRIDGE-INSERT-INVALID")

            const badObjectivePayloads: readonly { readonly node: Record<string, unknown>; readonly code: string }[] = [
              {
                node: { name: "", view: "wallet_summary", column: "total", unit: "EGP", per: "100", direction: "min", weight: 1, minWeight: 0, maxWeight: 5 },
                code: "NORN-BRIDGE-INSERT-INVALID",
              },
              {
                node: { name: "obj1", view: "wallet_summary", column: "total", unit: "EGP", per: "", direction: "min", weight: 1, minWeight: 0, maxWeight: 5 },
                code: "NORN-BRIDGE-INSERT-INVALID",
              },
              {
                node: { name: "obj2", view: "wallet_summary", column: "total", unit: "EGP", per: "100", direction: "min", weight: Number.NaN, minWeight: 0, maxWeight: 5 },
                code: "NORN-BRIDGE-INVALID-OP",
              },
              {
                node: { name: "obj3", view: "wallet_summary", column: "total", unit: "EGP", per: "100", direction: "min", weight: 1, minWeight: 0, maxWeight: Number.POSITIVE_INFINITY },
                code: "NORN-BRIDGE-INVALID-OP",
              },
            ]
            for (let i = 0; i < badObjectivePayloads.length; i++) {
              const badObjRes = await session.applyCommand({
                expectedRevision: 3,
                commandId: `ins-bad-obj-${i}`,
                op: {
                  kind: "insertNode",
                  parentNodeId: goalNode.nodeId,
                  collection: "objectives",
                  node: badObjectivePayloads[i]!.node,
                },
              })
              expect(badObjRes.ok).toBe(false)
              if (!badObjRes.ok) expect(badObjRes.code).toBe(badObjectivePayloads[i]!.code)
            }

            const emptyArrayUpdates: readonly { readonly nodeId: string; readonly fieldPath: string }[] = [
              { nodeId: customerObj.unique[0]!.nodeId, fieldPath: "fields" },
              { nodeId: labelsNode.nodeId, fieldPath: "requiredLocales" },
              { nodeId: walletObj.nodeId, fieldPath: "implements" },
              { nodeId: walletObj.nodeId, fieldPath: "markings" },
              { nodeId: orderObj.lifecycle!.nodeId, fieldPath: "states" },
              { nodeId: actionNode.nodeId, fieldPath: "confidentialOutcome" },
              { nodeId: viewNode.nodeId, fieldPath: "groupBy" },
              { nodeId: goalNode.nodeId, fieldPath: "constraints" },
              { nodeId: slotObj.noOverlaps[0]!.nodeId, fieldPath: "groupBy" },
            ]
            for (let i = 0; i < emptyArrayUpdates.length; i++) {
              const target = emptyArrayUpdates[i]!
              const badArrRes = await session.applyCommand({
                expectedRevision: 3,
                commandId: `upd-empty-arr-${i}`,
                op: { kind: "updateNodeField", nodeId: target.nodeId, fieldPath: target.fieldPath, value: [""] },
              })
              expect(badArrRes.ok).toBe(false)
              if (!badArrRes.ok) expect(badArrRes.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
            }

            const badInsertEmptyArray = await session.applyCommand({
              expectedRevision: 3,
              commandId: "ins-empty-unique-fields",
              op: {
                kind: "insertNode",
                parentNodeId: customerObj.nodeId,
                collection: "unique",
                node: { fields: [""] },
              },
            })
            expect(badInsertEmptyArray.ok).toBe(false)
            if (!badInsertEmptyArray.ok) expect(badInsertEmptyArray.code).toBe("NORN-BRIDGE-INSERT-INVALID")
          }),
      ),
    ))

  test("studio RPC enforces cumulative scenario step/fork caps, removes retired v2 ops, blocks cross-site Sec-Fetch-Site, and bounds concurrent runs with 429", () =>
    Effect.runPromise(
      checkContract(
        "studio_rpc enforces step/fork caps, retired-op rejection, Sec-Fetch-Site defense-in-depth, and maxConcurrentRuns 429 backpressure",
        ["studio_rpc_hardening"] as const,
        () =>
          Effect.tryPromise(async () => {
            const session = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
              file: "leave_visual.norn",
              foundation: true,
            })
            const sessions = new Map<string, VisualBuilderSession>([["org_demo/dev/s1", session]])
            const authGrant: StudioSessionGrant = {
              actorId: "u-1",
              orgId: "org_demo",
              envId: "dev",
              grants: ["builder.read", "builder.write", "builder.verify", "builder.scenario"] as readonly BuilderGrant[],
            }

            let badConfigThrew = false
            try {
              createStudioBuilderHandler({
                maxConcurrentRuns: 0,
                authenticate: async () => authGrant,
                resolveSession: async () => session,
              })
            } catch {
              badConfigThrew = true
            }

            const defaultHandler = createStudioBuilderHandler({
              authenticate: async () => authGrant,
              resolveSession: async (grant, sessionId) => sessions.get(`${grant.orgId}/${grant.envId}/${sessionId}`) ?? null,
            })

            const postScenario = (handler: (req: Request) => Promise<Response>, scenario: Record<string, unknown>, extraHeaders: Record<string, string> = {}) =>
              handler(
                new Request("http://studio.local/api/studio/builder/sessions/s1/scenario", {
                  method: "POST",
                  headers: { "content-type": "application/json", ...extraHeaders },
                  body: JSON.stringify({ target: "draft", scenario }),
                }),
              )

            let rejectedScenarioRunCalls = 0
            const origRunScenario = session.runScenario.bind(session)
            session.runScenario = async (...args) => {
              rejectedScenarioRunCalls += 1
              return origRunScenario(...args)
            }

            const tooManyTopSteps = await postScenario(defaultHandler, {
              name: "too-many",
              org: "org_demo",
              env: "dev",
              steps: Array.from({ length: 257 }, () => ({ op: "advance_clock", ms: 1 })),
            })
            const tooManyTopStepsBody = (await tooManyTopSteps.json()) as { readonly code: string }

            const tooManyNestedSteps = await postScenario(defaultHandler, {
              name: "too-many-nested",
              org: "org_demo",
              env: "dev",
              steps: Array.from({ length: 5 }, (_, idx) => ({
                op: "fork",
                world: `w${idx}`,
                steps: Array.from({ length: 52 }, () => ({ op: "advance_clock", ms: 1 })),
              })),
            })
            const tooManyNestedStepsBody = (await tooManyNestedSteps.json()) as { readonly code: string }

            const tooManyForks = await postScenario(defaultHandler, {
              name: "too-many-forks",
              org: "org_demo",
              env: "dev",
              steps: Array.from({ length: 17 }, (_, idx) => ({ op: "fork", world: `w${idx}`, steps: [] })),
            })
            const tooManyForksBody = (await tooManyForks.json()) as { readonly code: string }

            const retiredStepFixtures: readonly Record<string, unknown>[] = [
              { op: "observation", observed: {}, mapping: {} },
              { op: "assert_invariant" },
              { op: "assert_quarantine" },
              { op: "seed" },
            ]
            const retiredStatuses: number[] = []
            const retiredCodes: string[] = []
            for (const step of retiredStepFixtures) {
              const res = await postScenario(defaultHandler, {
                name: `retired-${String(step["op"])}`,
                org: "org_demo",
                env: "dev",
                steps: [step],
              })
              const body = (await res.json()) as { readonly code: string }
              retiredStatuses.push(res.status)
              retiredCodes.push(body.code)
            }
            session.runScenario = origRunScenario

            const crossSiteNoOriginPost = await defaultHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json", "sec-fetch-site": "cross-site" },
                body: JSON.stringify({ expectedRevision: 1, commandId: "cs-1", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
              }),
            )
            const crossSiteSameOriginHeaderPost = await defaultHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: {
                  "content-type": "application/json",
                  "sec-fetch-site": "cross-site",
                  origin: "http://studio.local",
                },
                body: JSON.stringify({ expectedRevision: 1, commandId: "cs-2", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
              }),
            )
            const crossSiteGet = await defaultHandler(
              new Request("http://studio.local/api/studio/builder/inventory", {
                method: "GET",
                headers: { "sec-fetch-site": "cross-site" },
              }),
            )
            const multiCrossSitePost = await defaultHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json", "sec-fetch-site": "same-origin, cross-site" },
                body: JSON.stringify({ expectedRevision: 1, commandId: "cs-multi", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
              }),
            )
            const sameOriginSitePost = await defaultHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json", "sec-fetch-site": "same-origin, same-site" },
                body: JSON.stringify({ expectedRevision: 1, commandId: "cs-ok", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
              }),
            )

            const allowedOriginHandler = createStudioBuilderHandler({
              allowedOrigins: ["https://studio.norn.cloud"],
              authenticate: async () => authGrant,
              resolveSession: async (grant, sessionId) => sessions.get(`${grant.orgId}/${grant.envId}/${sessionId}`) ?? null,
            })
            const crossSiteAllowedOrigin = await allowedOriginHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: {
                  "content-type": "application/json",
                  "sec-fetch-site": "same-origin, cross-site",
                  origin: "https://studio.norn.cloud",
                },
                body: JSON.stringify({ expectedRevision: 2, commandId: "cs-allow", op: { kind: "updateDomain", patch: { timezone: "Europe/Paris" } } }),
              }),
            )
            const crossSiteDisallowedOrigin = await allowedOriginHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: {
                  "content-type": "application/json",
                  "sec-fetch-site": "cross-site",
                  origin: "https://evil.example",
                },
                body: JSON.stringify({ expectedRevision: 3, commandId: "cs-deny", op: { kind: "updateDomain", patch: { timezone: "UTC" } } }),
              }),
            )

            let releaseGate!: () => void
            let gateActive = true
            let markEntered!: () => void
            const enteredPromise = new Promise<void>((resolve) => {
              markEntered = resolve
            })
            const gatePromise = new Promise<void>((resolve) => {
              releaseGate = resolve
            })
            const gatedSession = Object.create(session) as VisualBuilderSession
            gatedSession.runScenario = async () => {
              if (gateActive) {
                markEntered()
                await gatePromise
              }
              return { ok: true, passed: 1, failed: 0, rawReport: {}, revision: 3, target: "draft" }
            }
            const boundedHandler = createStudioBuilderHandler({
              maxConcurrentRuns: 1,
              authenticate: async () => authGrant,
              resolveSession: async () => gatedSession,
            })

            const firstRunPromise = postScenario(boundedHandler, {
              name: "first-run",
              org: "org_demo",
              env: "dev",
              steps: [{ op: "advance_clock", ms: 1 }],
            })
            await enteredPromise

            const secondScenario429 = await postScenario(boundedHandler, {
              name: "second-run",
              org: "org_demo",
              env: "dev",
              steps: [{ op: "advance_clock", ms: 1 }],
            })
            const secondScenarioBody = (await secondScenario429.json()) as { readonly code: string }

            const concurrentVerify429 = await boundedHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/verify", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({}),
              }),
            )
            const concurrentTsCmd429 = await boundedHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 3,
                  commandId: "ts-during-run",
                  op: { kind: "replaceFromSource", dsl: "ts", source: 'import { Norn } from "@norn/authoring/v2"\n' },
                }),
              }),
            )
            const visualEditWhileBusy = await boundedHandler(
              new Request("http://studio.local/api/studio/builder/sessions/s1/command", {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  expectedRevision: 3,
                  commandId: "visual-while-busy",
                  op: { kind: "updateDomain", patch: { timezone: "UTC" } },
                }),
              }),
            )

            gateActive = false
            releaseGate()
            const firstRunRes = await firstRunPromise
            const afterReleaseRes = await postScenario(boundedHandler, {
              name: "after-release",
              org: "org_demo",
              env: "dev",
              steps: [{ op: "advance_clock", ms: 1 }],
            })

            return {
              badConfigThrew,
              rejectedScenarioRunCalls,
              tooManyTopStepsStatus: tooManyTopSteps.status,
              tooManyTopStepsCode: tooManyTopStepsBody.code,
              tooManyNestedStepsStatus: tooManyNestedSteps.status,
              tooManyNestedStepsCode: tooManyNestedStepsBody.code,
              tooManyForksStatus: tooManyForks.status,
              tooManyForksCode: tooManyForksBody.code,
              retiredStatuses,
              retiredCodes,
              crossSiteNoOriginPostStatus: crossSiteNoOriginPost.status,
              crossSiteSameOriginHeaderPostStatus: crossSiteSameOriginHeaderPost.status,
              crossSiteGetStatus: crossSiteGet.status,
              multiCrossSitePostStatus: multiCrossSitePost.status,
              sameOriginSitePostStatus: sameOriginSitePost.status,
              crossSiteAllowedOriginStatus: crossSiteAllowedOrigin.status,
              crossSiteDisallowedOriginStatus: crossSiteDisallowedOrigin.status,
              secondScenarioStatus: secondScenario429.status,
              secondScenarioCode: secondScenarioBody.code,
              concurrentVerifyStatus: concurrentVerify429.status,
              concurrentTsCmdStatus: concurrentTsCmd429.status,
              visualEditWhileBusyStatus: visualEditWhileBusy.status,
              firstRunStatus: firstRunRes.status,
              afterReleaseStatus: afterReleaseRes.status,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.badConfigThrew).toBe(true)
            expect(out.rejectedScenarioRunCalls).toBe(0)
            expect(out.tooManyTopStepsStatus).toBe(400)
            expect(out.tooManyTopStepsCode).toBe("NORN-STUDIO-INVALID-SCENARIO")
            expect(out.tooManyNestedStepsStatus).toBe(400)
            expect(out.tooManyNestedStepsCode).toBe("NORN-STUDIO-INVALID-SCENARIO")
            expect(out.tooManyForksStatus).toBe(400)
            expect(out.tooManyForksCode).toBe("NORN-STUDIO-INVALID-SCENARIO")
            expect(out.retiredStatuses).toEqual([400, 400, 400, 400])
            expect(out.retiredCodes).toEqual([
              "NORN-STUDIO-INVALID-SCENARIO",
              "NORN-STUDIO-INVALID-SCENARIO",
              "NORN-STUDIO-INVALID-SCENARIO",
              "NORN-STUDIO-INVALID-SCENARIO",
            ])
            expect(out.crossSiteNoOriginPostStatus).toBe(403)
            expect(out.crossSiteSameOriginHeaderPostStatus).toBe(403)
            expect(out.crossSiteGetStatus).toBe(403)
            expect(out.multiCrossSitePostStatus).toBe(403)
            expect(out.sameOriginSitePostStatus).toBe(200)
            expect(out.crossSiteAllowedOriginStatus).toBe(200)
            expect(out.crossSiteDisallowedOriginStatus).toBe(403)
            expect(out.secondScenarioStatus).toBe(429)
            expect(out.secondScenarioCode).toBe("NORN-STUDIO-TOO-MANY-REQUESTS")
            expect(out.concurrentVerifyStatus).toBe(429)
            expect(out.concurrentTsCmdStatus).toBe(429)
            expect(out.visualEditWhileBusyStatus).toBe(200)
            expect(out.firstRunStatus).toBe(200)
            expect(out.afterReleaseStatus).toBe(200)
          }),
      ),
    ))

  test("visual bridge preserves v1.1 object, property, lifecycle, and action fields across edits and refuses lossy JSON numbers on TS reverse import", () =>
    Effect.runPromise(
      checkContract(
        "visual edits preserve immutable, createOnly, lifecycle.immutable, reversible, reverses, through, snapshot, derived_count, and derived_sum, and TS reverse import blocks lossy JSON numbers",
        ["v1_1_bridge"] as const,
        () =>
          Effect.tryPromise(async () => {
            const session = VisualBuilderSession.fromNorn(FULL_COVERAGE_NORN, { file: "full_v11.norn" })
            const snap0 = session.getSnapshot()
            const tagObj = snap0.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Tag",
            )!
            const customerObj = snap0.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Customer",
            )!
            const codeProp = customerObj.properties.find((p) => p.name === "code")!
            const orderObj = snap0.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Order",
            )!
            const postingObj = snap0.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Posting",
            )!
            const revAction = snap0.draft.declarations.find(
              (d): d is VisualActionDecl => d.kind === "action" && d.name === "reverse_posting",
            )!

            const editLabelRes = await session.applyCommand({
              commandId: "v11-edit-label",
              expectedRevision: snap0.revision,
              op: {
                kind: "updateNodeField",
                nodeId: tagObj.properties[0]!.nodeId,
                fieldPath: "name",
                value: "title",
              },
            })
            const afterEdit = session.getSnapshot()
            const afterNorn = afterEdit.draftSource.norn ?? ""
            const afterTs = afterEdit.draftSource.ts ?? ""

            const reloadRes = await session.applyCommand({
              commandId: "v11-reload-norn",
              expectedRevision: afterEdit.revision,
              op: {
                kind: "replaceFromSource",
                dsl: "norn",
                source: afterNorn,
              },
            })
            const afterReload = session.getSnapshot()
            const reloadedOrder = afterReload.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Order",
            )!
            const reloadedWallet = afterReload.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Wallet",
            )!
            const reloadedPosting = afterReload.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Posting",
            )!
            const reloadedTag = afterReload.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Tag",
            )!
            const reloadedCustomer = afterReload.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Customer",
            )!
            const reloadedRevAction = afterReload.draft.declarations.find(
              (d): d is VisualActionDecl => d.kind === "action" && d.name === "reverse_posting",
            )!
            const throughProp = reloadedOrder.properties.find((p) => p.name === "owner_code")!
            const badCreateOnlyOnThrough = await session.applyCommand({
              commandId: "v11-bad-through-create-only",
              expectedRevision: afterReload.revision,
              op: {
                kind: "updateNodeField",
                nodeId: throughProp.nodeId,
                fieldPath: "createOnly",
                value: true,
              },
            })

            const dir = mkdtempSync(join(tmpdir(), "norn-lossy-shim-"))
            let lossyRes
            try {
              const shimPath = join(dir, "norn-lossy.sh")
              const lossyJson = JSON.stringify([
                {
                  artifactId: "lossy.desk.policy",
                  irVersion: "2.0.0",
                  kind: "policy",
                  namespace: "lossy",
                  version: "1.0.0",
                  scope: { orgId: "org1", environmentId: "dev" },
                  payload: {
                    policyId: "lossy.desk",
                    rules: [],
                    extensions: {
                      "norn.v2/1.0.0": {
                        declared: true,
                        domain: { namespace: "lossy", version: "1.0.0", scope: ["org"], access: "lossy.desk" },
                        access: { policyId: "lossy.desk", roles: ["clerk"], version: "1.0.0" },
                      },
                    },
                  },
                },
                {
                  artifactId: "lossy.Item.entity",
                  irVersion: "2.0.0",
                  kind: "entity",
                  namespace: "lossy",
                  version: "1.0.0",
                  scope: { orgId: "org1", environmentId: "dev" },
                  payload: {
                    extensions: {
                      "norn.v2/1.0.0": {
                        object: {
                          name: "lossy.Item",
                          properties: { big: { type: { kind: "int", lo: 0, hi: "__LOSSY_NUM__" } } },
                        },
                      },
                    },
                  },
                },
              ]).replace('"__LOSSY_NUM__"', "9007199254740993")
              const payloadPath = join(dir, "lossy.json")
              writeFileSync(payloadPath, lossyJson, "utf8")
              writeFileSync(
                shimPath,
                `#!/bin/sh\nout=""\nwhile [ $# -gt 0 ]; do\n  if [ "$1" = "--out" ]; then\n    shift\n    out="$1"\n  fi\n  shift\ndone\ncp "${payloadPath}" "$out"\n`,
                { mode: 0o755 },
              )
              const lossySession = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "lossy.norn",
                nornBin: shimPath,
              })
              lossyRes = await lossySession.applyCommand({
                commandId: "lossy-ts-import",
                expectedRevision: lossySession.getSnapshot().revision,
                op: {
                  kind: "replaceFromSource",
                  dsl: "ts",
                  source: `import { Norn, T } from "@norn/authoring/v2"\nexport const d = Norn.domain({ namespace: "lossy", version: "1.0.0", scope: ["org"], access: "lossy.desk" })\n`,
                },
              })
            } finally {
              rmSync(dir, { recursive: true, force: true })
            }

            return {
              editOk: editLabelRes.ok,
              reloadOk: reloadRes.ok,
              initialTagImmutable: tagObj.immutable,
              initialCodeCreateOnly: codeProp.createOnly,
              initialLifecycleImmutable: orderObj.lifecycle?.immutable,
              initialPostingReversible: postingObj.reversible,
              initialRevActionReverses: revAction.reverses,
              reloadedTagImmutable: reloadedTag.immutable,
              reloadedCodeCreateOnly: reloadedCustomer.properties.find((p) => p.name === "code")?.createOnly,
              reloadedLifecycleImmutable: reloadedOrder.lifecycle?.immutable,
              reloadedOrderThrough: reloadedOrder.properties.find((p) => p.name === "owner_code")?.ty.kind,
              reloadedOrderSnapshot: reloadedOrder.properties.find((p) => p.name === "owner_tier")?.ty.kind,
              reloadedWalletDerivedCount: reloadedWallet.properties.find((p) => p.name === "entry_count")?.ty.kind,
              reloadedWalletDerivedSum: reloadedWallet.properties.find((p) => p.name === "net_posted")?.ty.kind,
              reloadedPostingReversible: reloadedPosting.reversible?.order,
              reloadedRevActionReverses: reloadedRevAction.reverses,
              afterNorn,
              afterTs,
              badThroughCreateOnlyOk: badCreateOnlyOnThrough.ok,
              lossyDiags: lossyRes.ok ? lossyRes.diagnostics : [],
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.editOk).toBe(true)
            expect(out.reloadOk).toBe(true)
            expect(out.badThroughCreateOnlyOk).toBe(false)
            expect(out.initialTagImmutable).toBe(true)
            expect(out.initialCodeCreateOnly).toBe(true)
            expect(out.initialLifecycleImmutable).toEqual(["confirmed"])
            expect(out.initialPostingReversible?.order).toBe("latest_first")
            expect(out.initialRevActionReverses?.target).toBe("orig")
            expect(out.initialRevActionReverses?.produced).toBe("rev")
            expect(out.reloadedTagImmutable).toBe(true)
            expect(out.reloadedCodeCreateOnly).toBe(true)
            expect(out.reloadedLifecycleImmutable).toEqual(["confirmed"])
            expect(out.reloadedOrderThrough).toBe("through")
            expect(out.reloadedOrderSnapshot).toBe("snapshot")
            expect(out.reloadedWalletDerivedCount).toBe("derivedCount")
            expect(out.reloadedWalletDerivedSum).toBe("derivedSum")
            expect(out.reloadedPostingReversible).toBe("latest_first")
            expect(out.reloadedRevActionReverses?.target).toBe("orig")
            expect(out.reloadedRevActionReverses?.produced).toBe("rev")
            expect(out.afterNorn).toContain("  immutable")
            expect(out.afterNorn).toContain("create_only")
            expect(out.afterNorn).toContain("| immutable confirmed")
            expect(out.afterNorn).toContain("reversible latest_first by wallet")
            expect(out.afterNorn).toContain("reverses orig as rev")
            expect(out.afterTs).toContain("immutable: true,")
            expect(out.afterTs).toContain('createOnly: ["code"],')
            expect(out.afterTs).toContain('immutable: ["confirmed"]')
            expect(out.afterTs).toContain('partitionBy: ["resource"]')
            expect(out.lossyDiags.some((d) => d.code === "NORN-BRIDGE-TS-PRINT-ERROR" && /IEEE-754/.test(d.message))).toBe(true)
          }),
      ),
    ))

  test("v1.1 bridge hardening verifies TS reverse-import hashes, protects derived rails, normalizes false booleans, and validates derivedSum sumType", () =>
    Effect.runPromise(
      checkContract(
        "visual bridge fails closed on TS reverse-import drift, single-line derived rail drops, false boolean drift, and non-numeric derivedSum sumType",
        ["hardening"] as const,
        () =>
          Effect.tryPromise(async () => {
            const session = VisualBuilderSession.fromNorn(FULL_COVERAGE_NORN, { file: "full_coverage.norn" })
            const snap0 = session.getSnapshot()
            const walletObj = snap0.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Wallet",
            )!
            const tagObj = snap0.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Tag",
            )!
            const customerObj = snap0.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Customer",
            )!
            const derivedCountProp = walletObj.properties.find((p) => p.name === "entry_count")!
            const derivedSumProp = walletObj.properties.find((p) => p.name === "net_posted")!
            const codeProp = customerObj.properties.find((p) => p.name === "code")!

            const snippetDerivedCount = await session.applyCommand({
              commandId: "snippet-derived-count-rails",
              expectedRevision: snap0.revision,
              op: {
                kind: "updateNodeField",
                nodeId: derivedCountProp.nodeId,
                fieldPath: "ty",
                value: "derived_count Posting via wallet",
              },
            })
            const snippetDerivedSum = await session.applyCommand({
              commandId: "snippet-derived-sum-rails",
              expectedRevision: snap0.revision,
              op: {
                kind: "updateNodeField",
                nodeId: derivedSumProp.nodeId,
                fieldPath: "ty",
                value: "derived_sum Posting.amount via wallet as -1000.00 to 1000.00",
              },
            })

            const badSumUpdateBool = await session.applyCommand({
              commandId: "bad-derived-sum-bool",
              expectedRevision: snap0.revision,
              op: {
                kind: "updateNodeField",
                nodeId: derivedSumProp.nodeId,
                fieldPath: "ty",
                value: {
                  kind: "derivedSum",
                  from: "Posting",
                  via: "wallet",
                  field: "amount",
                  sumType: { kind: "bool" },
                },
              },
            })
            const badSumUpdateText = await session.applyCommand({
              commandId: "bad-derived-sum-text",
              expectedRevision: snap0.revision,
              op: {
                kind: "updateNodeField",
                nodeId: derivedSumProp.nodeId,
                fieldPath: "ty",
                value: {
                  kind: "derivedSum",
                  from: "Posting",
                  via: "wallet",
                  field: "amount",
                  sumType: { kind: "text", maxBytes: 16 },
                },
              },
            })
            const badSumUpdateOption = await session.applyCommand({
              commandId: "bad-derived-sum-option",
              expectedRevision: snap0.revision,
              op: {
                kind: "updateNodeField",
                nodeId: derivedSumProp.nodeId,
                fieldPath: "ty",
                value: {
                  kind: "derivedSum",
                  from: "Posting",
                  via: "wallet",
                  field: "amount",
                  sumType: { kind: "option", inner: { kind: "int", lo: "0", hi: "10" } },
                },
              },
            })
            const badSumInsert = await session.applyCommand({
              commandId: "bad-derived-sum-insert",
              expectedRevision: snap0.revision,
              op: {
                kind: "insertNode",
                parentNodeId: walletObj.nodeId,
                collection: "properties",
                node: {
                  name: "bad_sum",
                  ty: {
                    kind: "derivedSum",
                    from: "Posting",
                    via: "wallet",
                    field: "amount",
                    sumType: { kind: "bool" },
                  },
                  markings: [],
                },
              },
            })
            const revAfterRefusals = session.getSnapshot().revision

            const clearCreateOnly = await session.applyCommand({
              commandId: "clear-create-only-false",
              expectedRevision: revAfterRefusals,
              op: {
                kind: "updateNodeField",
                nodeId: codeProp.nodeId,
                fieldPath: "createOnly",
                value: false,
              },
            })
            const clearImmutable = await session.applyCommand({
              commandId: "clear-immutable-false",
              expectedRevision: clearCreateOnly.ok ? clearCreateOnly.revision : revAfterRefusals,
              op: {
                kind: "updateNodeField",
                nodeId: tagObj.nodeId,
                fieldPath: "immutable",
                value: false,
              },
            })
            const clearNonBlank = await session.applyCommand({
              commandId: "clear-nonblank-false",
              expectedRevision: clearImmutable.ok ? clearImmutable.revision : revAfterRefusals,
              op: {
                kind: "updateNodeField",
                nodeId: codeProp.nodeId,
                fieldPath: "ty",
                value: { kind: "text", maxBytes: 32, nonBlank: false },
              },
            })
            const insertFalseBooleans = await session.applyCommand({
              commandId: "insert-false-booleans",
              expectedRevision: clearNonBlank.ok ? clearNonBlank.revision : revAfterRefusals,
              op: {
                kind: "insertNode",
                parentNodeId: snap0.draft.rootNodeId,
                collection: "declarations",
                node: {
                  kind: "object",
                  name: "PlainNote",
                  consumption: "unrestricted",
                  implements: [],
                  markings: [],
                  immutable: false,
                  properties: [
                    {
                      name: "title",
                      ty: { kind: "text", maxBytes: 32, nonBlank: false },
                      markings: [],
                      createOnly: false,
                    },
                  ],
                  links: [],
                  ownedRows: [],
                  unique: [],
                  noOverlaps: [],
                  ledgers: [],
                  laws: [],
                },
              },
            })

            const dir = mkdtempSync(join(tmpdir(), "norn-drift-shim-"))
            let driftRes
            let driftRevisionBefore = 0
            let driftRevisionAfter = 0
            let driftNsBefore = ""
            let driftNsAfter = ""
            let driftNornAfter: string | null = "unset"
            try {
              const shimPath = join(dir, "norn-drift.sh")
              const counterPath = join(dir, "calls.txt")
              const firstIrPath = join(dir, "first.json")
              const secondIrPath = join(dir, "second.json")
              const makeIr = (hi: number) =>
                JSON.stringify([
                  {
                    artifactId: "drift.desk.policy",
                    irVersion: "2.0.0",
                    kind: "policy",
                    namespace: "drift",
                    version: "1.0.0",
                    scope: { orgId: "org1", environmentId: "dev" },
                    payload: {
                      accessVersion: "0.1",
                      policyId: "drift.desk",
                      rules: [
                        {
                          ruleId: "read_Item",
                          actions: ["norn.read"],
                          resourceType: "drift.Item",
                          scope: { dimensions: ["org", "environment"] },
                          allOf: [{ role: { anyOf: ["clerk"] } }],
                        },
                      ],
                      extensions: {
                        "norn.v2/1.0.0": {
                          declared: true,
                          domain: { namespace: "drift", version: "1.0.0", scope: ["org"], access: "drift.desk" },
                          access: { policyId: "drift.desk", roles: ["clerk"], version: "1.0.0" },
                        },
                      },
                    },
                  },
                  {
                    artifactId: "drift.Item.entity",
                    irVersion: "2.0.0",
                    kind: "entity",
                    namespace: "drift",
                    version: "1.0.0",
                    scope: { orgId: "org1", environmentId: "dev" },
                    payload: {
                      extensions: {
                        "norn.v2/1.0.0": {
                          object: {
                            name: "drift.Item",
                            properties: { qty: { type: { kind: "int", lo: 0, hi } } },
                          },
                        },
                      },
                    },
                  },
                ])
              writeFileSync(firstIrPath, makeIr(10), "utf8")
              writeFileSync(secondIrPath, makeIr(99), "utf8")
              writeFileSync(
                shimPath,
                `#!/bin/sh\nout=""\nwhile [ $# -gt 0 ]; do\n  if [ "$1" = "--out" ]; then\n    shift\n    out="$1"\n  fi\n  shift\ndone\nif [ ! -f "${counterPath}" ]; then\n  echo 1 > "${counterPath}"\n  cp "${firstIrPath}" "$out"\nelse\n  cp "${secondIrPath}" "$out"\nfi\n`,
                { mode: 0o755 },
              )
              const driftSession = VisualBuilderSession.fromNorn(LIVE_WORKFLOW_NORN, {
                file: "drift.norn",
                nornBin: shimPath,
              })
              const beforeSnap = driftSession.getSnapshot()
              driftRevisionBefore = beforeSnap.revision
              driftNsBefore = beforeSnap.draft.domain.namespace
              driftRes = await driftSession.applyCommand({
                commandId: "drift-ts-import",
                expectedRevision: beforeSnap.revision,
                op: {
                  kind: "replaceFromSource",
                  dsl: "ts",
                  source: `import { Norn, T } from "@norn/authoring/v2"\nexport const d = Norn.domain({ namespace: "drift", version: "1.0.0", scope: ["org"], access: "drift.desk" })\n`,
                },
              })
              const afterSnap = driftSession.getSnapshot()
              driftRevisionAfter = afterSnap.revision
              driftNsAfter = afterSnap.draft.domain.namespace
              driftNornAfter = afterSnap.draftSource.norn
            } finally {
              rmSync(dir, { recursive: true, force: true })
            }

            const finalSnap = session.getSnapshot()
            const plainObj = finalSnap.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "PlainNote",
            )
            const finalCustomer = finalSnap.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Customer",
            )
            const finalTag = finalSnap.draft.declarations.find(
              (d): d is VisualObjectDecl => d.kind === "object" && d.name === "Tag",
            )
            const finalCode = finalCustomer?.properties.find((p) => p.name === "code")

            return {
              snap0Rev: snap0.revision,
              revAfterRefusals,
              snippetDerivedCount,
              snippetDerivedSum,
              badSumUpdateBool,
              badSumUpdateText,
              badSumUpdateOption,
              badSumInsert,
              clearCreateOnly,
              clearImmutable,
              clearNonBlank,
              insertFalseBooleans,
              finalCodeCreateOnly: finalCode?.createOnly,
              finalCodeNonBlank: finalCode?.ty.kind === "text" ? finalCode.ty.nonBlank : undefined,
              finalTagImmutable: finalTag?.immutable,
              plainImmutable: plainObj?.immutable,
              plainTitleCreateOnly: plainObj?.properties[0]?.createOnly,
              plainTitleNonBlank: plainObj?.properties[0]?.ty.kind === "text" ? plainObj.properties[0].ty.nonBlank : undefined,
              driftDiags: driftRes.ok ? driftRes.diagnostics : [],
              driftRevisionBefore,
              driftRevisionAfter,
              driftDraftUnchanged: driftNsBefore === driftNsAfter && driftNsAfter !== "drift",
              driftNornAfter,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.revAfterRefusals).toBe(out.snap0Rev)
            expect(out.snippetDerivedCount.ok).toBe(false)
            if (!out.snippetDerivedCount.ok) {
              expect(out.snippetDerivedCount.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
              expect(out.snippetDerivedCount.message).toMatch(/cannot edit derived property with rails via single-line snippet/)
            }
            expect(out.snippetDerivedSum.ok).toBe(false)
            if (!out.snippetDerivedSum.ok) {
              expect(out.snippetDerivedSum.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
              expect(out.snippetDerivedSum.message).toMatch(/cannot edit derived property with rails via single-line snippet/)
            }
            for (const bad of [out.badSumUpdateBool, out.badSumUpdateText, out.badSumUpdateOption]) {
              expect(bad.ok).toBe(false)
              if (!bad.ok) {
                expect(bad.code).toBe("NORN-BRIDGE-UPDATE-INVALID")
                expect(bad.message).toMatch(/derivedSum sumType must be a non-optional numeric type/)
              }
            }
            expect(out.badSumInsert.ok).toBe(false)
            if (!out.badSumInsert.ok) {
              expect(out.badSumInsert.code).toBe("NORN-BRIDGE-INSERT-INVALID")
              expect(out.badSumInsert.message).toMatch(/derivedSum sumType must be a non-optional numeric type/)
            }

            for (const okCmd of [out.clearCreateOnly, out.clearImmutable, out.clearNonBlank, out.insertFalseBooleans]) {
              expect(okCmd.ok).toBe(true)
              if (okCmd.ok) expect(okCmd.diagnostics).toEqual([])
            }
            expect(out.finalCodeCreateOnly).toBeUndefined()
            expect(out.finalCodeNonBlank).toBeUndefined()
            expect(out.finalTagImmutable).toBeUndefined()
            expect(out.plainImmutable).toBeUndefined()
            expect(out.plainTitleCreateOnly).toBeUndefined()
            expect(out.plainTitleNonBlank).toBeUndefined()

            expect(
              out.driftDiags.some((d) => d.code === "NORN-BRIDGE-TS-PRINT-ERROR" && /semantic hash mismatch/.test(d.message)),
            ).toBe(true)
            expect(out.driftRevisionAfter).toBe(out.driftRevisionBefore + 1)
            expect(out.driftDraftUnchanged).toBe(true)
            expect(out.driftNornAfter).toBeNull()
          }),
      ),
    ))
})
