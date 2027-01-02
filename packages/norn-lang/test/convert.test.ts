import { describe, expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { Effect, checkContract, checkOracle, checkProperty } from "../../../tools/norn-ts/test/property.ts"
import { convertSource, createDefaultConvertHub, type DslAdapter } from "../src/convert.ts"
import { emitTs } from "../src/emit_ts.ts"
import {
  SEMANTIC_HASH_PROFILE,
  canonicalJson,
  canonicalJsonText,
  definitionHashesFromJson,
  hasLossyJsonNumber,
  semanticSetHash,
  semanticSetHashFromJson,
} from "../src/hash.ts"
import { parseNorn } from "../src/parser.ts"
import { compileNorn } from "../src/runner.ts"
import { NornLangError } from "../src/span.ts"
import { TILL_NORN } from "./fixtures.ts"

const ROOT = resolve(import.meta.dir, "../../..")
const CLI_PATH = resolve(import.meta.dir, "../src/cli.ts")

describe("norn-lang verified any-DSL-to-any-DSL hub, AST identifier safety, reserved-word mangling, and lossless hashing", () => {
  test("lossless JSON hashing distinguishes integers above 2^53-1, preserves __proto__ keys, strips sourcePath, and rejects duplicate artifactIds", () =>
    Effect.runPromise(
      checkContract(
        "semanticSetHashFromJson preserves arbitrary-precision integer lexemes and __proto__ keys without IEEE-754 rounding",
        ["lossless_json_hash"] as const,
        () =>
          Effect.sync(() => {
            const a = `[{"artifactId":"d.a","n":9007199254740993,"provenance":{"sourcePath":"/a.ts","v":1}}]`
            const b = `[{"artifactId":"d.a","n":9007199254740992,"provenance":{"sourcePath":"/b.ts","v":1}}]`
            const aDiffPath = `[{"provenance":{"v":1,"sourcePath":"/other.ts"},"n":9007199254740993,"artifactId":"d.a"}]`
            const negZero = `[{"artifactId":"d.a","n":-0.0}]`
            const posZero = `[{"artifactId":"d.a","n":0}]`
            const floatZero = `[{"artifactId":"d.a","n":0.0}]`
            const intThousand = `[{"artifactId":"d.a","n":1000}]`
            const decThousand = `[{"artifactId":"d.a","n":1000.0}]`
            const expThousand = `[{"artifactId":"d.a","n":1e3}]`
            const protoWith = `[{"artifactId":"d.a","__proto__":{"evil":1}}]`
            const protoWithout = `[{"artifactId":"d.a"}]`
            const dupIds = `[{"artifactId":"d.a"},{"artifactId":"d.a"}]`
            const bigExpA = `[{"artifactId":"d.a","n":10e9007199254740991}]`
            const bigExpB = `[{"artifactId":"d.a","n":1e9007199254740991}]`
            const smallFloatJson = `[{"artifactId":"d.a","n":1e-7}]`
            const smallFloatObj = [{ artifactId: "d.a", n: 1e-7 }]
            const bigIntPow = 10n ** 1000n
            const bigIntPowJson = `[{"artifactId":"d.a","n":${bigIntPow.toString(10)}}]`
            const bigIntPowObj = [{ artifactId: "d.a", n: bigIntPow }]
            const hugeExpJson = `[{"artifactId":"d.a","n":1e${"9".repeat(1001)}}]`
            const boundaryOverflowPosJson = `{"n":10e${"9".repeat(1000)}}`
            const boundaryOverflowNegJson = `{"n":0.1e-${"9".repeat(1000)}}`
            const boundaryMaxPosJson = `{"n":1e${"9".repeat(1000)}}`
            const boundaryMaxNegJson = `{"n":1e-${"9".repeat(1000)}}`
            let hugeExpRejected = false
            try {
              semanticSetHashFromJson(hugeExpJson)
            } catch {
              hugeExpRejected = true
            }
            let boundaryOverflowPosRejected = false
            try {
              canonicalJsonText(boundaryOverflowPosJson)
            } catch {
              boundaryOverflowPosRejected = true
            }
            let boundaryOverflowNegRejected = false
            try {
              canonicalJsonText(boundaryOverflowNegJson)
            } catch {
              boundaryOverflowNegRejected = true
            }
            const boundaryMaxPosCanon = canonicalJsonText(boundaryMaxPosJson)
            const boundaryMaxNegCanon = canonicalJsonText(boundaryMaxNegJson)
            const boundaryIdempotent =
              canonicalJsonText(boundaryMaxPosCanon) === boundaryMaxPosCanon &&
              canonicalJsonText(boundaryMaxNegCanon) === boundaryMaxNegCanon
            const dupKeys = `[{"artifactId":"d.a","kind":"deny","kind":"allow"}]`
            const dupUnicodeKeys = `[{"artifactId":"d.a","a":1,"\\u0061":2}]`

            let dupRejected = false
            try {
              semanticSetHashFromJson(dupIds)
            } catch {
              dupRejected = true
            }
            let dupKeysRejected = false
            try {
              semanticSetHashFromJson(dupKeys)
            } catch {
              dupKeysRejected = true
            }
            let dupUnicodeKeysRejected = false
            try {
              semanticSetHashFromJson(dupUnicodeKeys)
            } catch {
              dupUnicodeKeysRejected = true
            }

            return {
              hashA: semanticSetHashFromJson(a),
              hashB: semanticSetHashFromJson(b),
              hashADiffPath: semanticSetHashFromJson(aDiffPath),
              defA: definitionHashesFromJson(a).get("d.a"),
              defB: definitionHashesFromJson(b).get("d.a"),
              hashNegZero: semanticSetHashFromJson(negZero),
              hashPosZero: semanticSetHashFromJson(posZero),
              hashFloatZero: semanticSetHashFromJson(floatZero),
              hashIntThousand: semanticSetHashFromJson(intThousand),
              hashDecThousand: semanticSetHashFromJson(decThousand),
              hashExpThousand: semanticSetHashFromJson(expThousand),
              hashProtoWith: semanticSetHashFromJson(protoWith),
              hashProtoWithout: semanticSetHashFromJson(protoWithout),
              canonA: canonicalJsonText(`{"b":9007199254740993,"a":1.0,"c":1E2}`),
              bigExpDistinct: semanticSetHashFromJson(bigExpA) !== semanticSetHashFromJson(bigExpB),
              smallFloatParity:
                semanticSetHashFromJson(smallFloatJson) === semanticSetHash(smallFloatObj) &&
                canonicalJsonText(`{"n":1e-7}`) === canonicalJson({ n: 1e-7 }),
              bigIntParity:
                semanticSetHashFromJson(bigIntPowJson) === semanticSetHash(bigIntPowObj) &&
                canonicalJsonText(`{"n":${bigIntPow.toString(10)}}`) === canonicalJson({ n: bigIntPow }),
              hugeExpRejected,
              boundaryOverflowPosRejected,
              boundaryOverflowNegRejected,
              boundaryIdempotent,
              lossyNumberDetected: hasLossyJsonNumber(a) && !hasLossyJsonNumber(b),
              profileDistinct:
                SEMANTIC_HASH_PROFILE.distinctFromNorn1ReceiptHash === true &&
                SEMANTIC_HASH_PROFILE.keySortOrder === "utf16-code-unit" &&
                SEMANTIC_HASH_PROFILE.unicodeNormalization === "none",
              dupRejected,
              dupKeysRejected,
              dupUnicodeKeysRejected,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.hashA).not.toBe(out.hashB)
            expect(out.defA).not.toBe(out.defB)
            expect(out.hashA).toBe(out.hashADiffPath)
            expect(out.hashNegZero).toBe(out.hashPosZero)
            expect(out.hashFloatZero).toBe(out.hashPosZero)
            expect(out.hashDecThousand).toBe(out.hashIntThousand)
            expect(out.hashExpThousand).toBe(out.hashIntThousand)
            expect(out.hashProtoWith).not.toBe(out.hashProtoWithout)
            expect(out.canonA).toBe(`{"a":1,"b":9007199254740993,"c":100}`)
            expect(out.bigExpDistinct).toBe(true)
            expect(out.smallFloatParity).toBe(true)
            expect(out.bigIntParity).toBe(true)
            expect(out.hugeExpRejected).toBe(true)
            expect(out.boundaryOverflowPosRejected).toBe(true)
            expect(out.boundaryOverflowNegRejected).toBe(true)
            expect(out.boundaryIdempotent).toBe(true)
            expect(out.lossyNumberDetected).toBe(true)
            expect(out.profileDistinct).toBe(true)
            expect(out.dupRejected).toBe(true)
            expect(out.dupKeysRejected).toBe(true)
            expect(out.dupUnicodeKeysRejected).toBe(true)
          }),
      ),
    ))

  test("emitTs blocks synthetic AST identifier/literal injection and safely mangles JS/TS reserved words and same-name collisions", () =>
    Effect.runPromise(
      checkContract(
        "emitTs rejects unsafe identifiers/bounds and emits valid compilable TS for reserved-word and colliding declaration names",
        ["ast_safety_and_mangling"] as const,
        () =>
          Effect.tryPromise(async () => {
            const baseAst = parseNorn(TILL_NORN, "till.norn")
            const firstObj = baseAst.declarations.find((d) => d.kind === "object")!
            if (firstObj.kind !== "object") throw new Error("expected object")
            const injectedPropAst = {
              ...baseAst,
              declarations: baseAst.declarations.map((d) =>
                d === firstObj
                  ? {
                      ...d,
                      properties: [
                        {
                          ...d.properties[0]!,
                          name: "n: 0 }, ...globalThis.pwn(), x",
                        },
                        ...d.properties.slice(1),
                      ],
                    }
                  : d,
              ),
            }
            let identCode = ""
            try {
              emitTs(injectedPropAst)
            } catch (err) {
              if (err instanceof NornLangError) identCode = err.diagnostics[0]?.code ?? ""
            }

            const injectedIntAst = {
              ...baseAst,
              declarations: baseAst.declarations.map((d) =>
                d === firstObj
                  ? {
                      ...d,
                      properties: [
                        {
                          ...d.properties[0]!,
                          ty: { kind: "int" as const, lo: "0 }; pwn(); ({", hi: "10", span: d.span },
                        },
                        ...d.properties.slice(1),
                      ],
                    }
                  : d,
              ),
            }
            let literalCode = ""
            try {
              emitTs(injectedIntAst)
            } catch (err) {
              if (err instanceof NornLangError) literalCode = err.diagnostics[0]?.code ?? ""
            }

            const badAggAst = {
              ...baseAst,
              declarations: [
                ...baseAst.declarations,
                {
                  kind: "view" as const,
                  name: "bad_v",
                  from: firstObj.name,
                  groupBy: [],
                  show: [
                    {
                      alias: "n",
                      expr: {
                        kind: "agg" as const,
                        fn: "count(), x: PWN(), y: Agg.sum" as "sum",
                        field: "qty",
                        span: baseAst.span,
                      },
                      span: baseAst.span,
                    },
                  ],
                  sortBy: [],
                  span: baseAst.span,
                },
              ],
            }
            let aggCode = ""
            try {
              emitTs(badAggAst)
            } catch (err) {
              if (err instanceof NornLangError) aggCode = err.diagnostics[0]?.code ?? ""
            }

            const badScaleAst = {
              ...baseAst,
              declarations: baseAst.declarations.map((d) =>
                d === firstObj
                  ? {
                      ...d,
                      properties: [
                        {
                          ...d.properties[0]!,
                          ty: { kind: "decimal" as const, scale: 1.5, lo: "0.0", hi: "10.0", span: d.span },
                        },
                        ...d.properties.slice(1),
                      ],
                    }
                  : d,
              ),
            }
            let scaleCode = ""
            try {
              emitTs(badScaleAst)
            } catch (err) {
              if (err instanceof NornLangError) scaleCode = err.diagnostics[0]?.code ?? ""
            }

            const leadingZeroAst = {
              ...baseAst,
              declarations: baseAst.declarations.map((d) =>
                d === firstObj
                  ? {
                      ...d,
                      properties: [
                        {
                          ...d.properties[0]!,
                          ty: { kind: "int" as const, lo: "010", hi: "020", span: d.span },
                        },
                        ...d.properties.slice(1),
                      ],
                    }
                  : d,
              ),
            }
            const leadingZeroCode = emitTs(leadingZeroAst).code

            const reservedNorn = `domain kw_demo version 1.0.0
  scoped_by org, environment
  access kw_demo.default

object Item [core.Process]
  count as 0 to 100
  states starts at open
    | open -> closed by delete
  law positive_count for class
    require class.count >= 0

action delete
  pins item as Item
  set
    | item.status = closed

view return
  from Item
  |> show count

permissions default
  role clerk
    | can run delete
`
            const compiled = await compileNorn(reservedNorn, { file: "kw_demo.norn" })
            const emittedCode = emitTs(parseNorn(reservedNorn, "kw_demo.norn")).code
            const convertedTs = await convertSource({
              from: "norn",
              to: "ts",
              source: reservedNorn,
              options: { file: "kw_demo.norn" },
            })
            const backToNorn = await convertSource({
              from: "ts",
              to: "norn",
              source: convertedTs.output,
              options: { file: "kw_demo.ts" },
            })

            const collisionNorn = `domain col_demo version 1.0.0
  scoped_by org, environment
  access col_demo.desk

refusals
  | bad as precondition

object Norn [core.Process]
  qty as 0 to 10

action update_item
  pins item as Norn
  requires
    | item.qty > 0 else bad
  set
    | item.qty = 1

permissions desk
  role clerk
    | can run update_item
`
            const compiledCollision = await compileNorn(collisionNorn, { file: "col_demo.norn" })

            return {
              identCode,
              literalCode,
              aggCode,
              scaleCode,
              leadingZeroCode,
              emittedCode,
              compiledHash: compiled.semanticHash,
              convertedTsHash: convertedTs.semanticHash,
              backToNornHash: backToNorn.semanticHash,
              collisionArtifacts: compiledCollision.artifacts.length,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.identCode).toBe("NORN-LANG-UNSAFE-IDENT")
            expect(out.literalCode).toBe("NORN-LANG-UNSAFE-LITERAL")
            expect(out.aggCode).toBe("NORN-LANG-UNSAFE-LITERAL")
            expect(out.scaleCode).toBe("NORN-LANG-UNSAFE-LITERAL")
            expect(out.leadingZeroCode).toContain("T.int({ lo: 10, hi: 20 })")
            expect(out.emittedCode).toContain("export const norn_action_delete = Norn.action")
            expect(out.emittedCode).toContain("export const norn_view_return = Norn.view")
            expect(out.emittedCode).toContain("export const norn_permissions_default = Norn.access")
            expect(out.emittedCode).toContain("invariant: (p_class) =>")
            expect(out.convertedTsHash).toBe(out.compiledHash)
            expect(out.backToNornHash).toBe(out.compiledHash)
            expect(out.collisionArtifacts).toBeGreaterThan(0)
          }),
      ),
    ))

  test("verified any-DSL-to-any-DSL hub converts norn <-> ts <-> ir with preserved scope, supports custom adapters, and fails closed on drift", () =>
    Effect.runPromise(
      checkProperty(
        "ConvertHub preserves exact semanticHash and scope across all built-in and pluggable DSL adapters and rejects drifting adapters",
        ["builtin_matrix", "custom_and_drift", "confined_ts"] as const,
        (mode) =>
          Effect.tryPromise(async () => {
            if (mode === "builtin_matrix") {
              const vaultTs = readFileSync(resolve(ROOT, "crates/norn-cli/tests/fixtures/v2/vault.ts"), "utf8")
              const tsToNorn = await convertSource({
                from: "ts",
                to: "norn",
                source: vaultTs,
                options: { file: "vault.ts", org: "acme", env: "prod" },
              })
              const nornToIr = await convertSource({
                from: "norn",
                to: "ir",
                source: tsToNorn.output,
                options: { file: "vault.norn", org: "acme", env: "prod" },
              })
              const irToTs = await convertSource({
                from: "ir",
                to: "ts",
                source: nornToIr.output,
                options: { file: "vault.json" },
              })
              const tsBackToNorn = await convertSource({
                from: "ts",
                to: "norn",
                source: irToTs.output,
                options: { file: "vault.ts", org: "acme", env: "prod" },
              })
              expect(tsToNorn.verified).toBe(true)
              expect(irToTs.scope).toEqual({ org: "acme", env: "prod" })
              expect(nornToIr.semanticHash).toBe(tsToNorn.semanticHash)
              expect(irToTs.semanticHash).toBe(tsToNorn.semanticHash)
              expect(tsBackToNorn.semanticHash).toBe(tsToNorn.semanticHash)

              let scopeConflictCode = ""
              try {
                await convertSource({
                  from: "ir",
                  to: "ir",
                  source: nornToIr.output,
                  options: { org: "other_org" },
                })
              } catch (err) {
                if (err instanceof NornLangError) scopeConflictCode = err.diagnostics[0]?.code ?? ""
              }
              expect(scopeConflictCode).toBe("NORN-LANG-CONVERT-SCOPE-CONFLICT")

              let emptyIrCode = ""
              try {
                await convertSource({ from: "ir", to: "ir", source: "[]" })
              } catch (err) {
                if (err instanceof NornLangError) emptyIrCode = err.diagnostics[0]?.code ?? ""
              }
              expect(emptyIrCode).toBe("NORN-LANG-CONVERT-INVALID-IR")

              let junkIrCode = ""
              try {
                await convertSource({ from: "ir", to: "ir", source: `[{"artifactId":"x","junk":1}]` })
              } catch (err) {
                if (err instanceof NornLangError) junkIrCode = err.diagnostics[0]?.code ?? ""
              }
              expect(junkIrCode).toBe("NORN-LANG-CONVERT-INVALID-IR")

              let emptyFieldIrCode = ""
              try {
                await convertSource({
                  from: "ir",
                  to: "ir",
                  source: `[{"artifactId":"x","irVersion":"","kind":"","namespace":"","version":"","payload":{},"scope":{}}]`,
                })
              } catch (err) {
                if (err instanceof NornLangError) emptyFieldIrCode = err.diagnostics[0]?.code ?? ""
              }
              expect(emptyFieldIrCode).toBe("NORN-LANG-CONVERT-INVALID-IR")

              let scopelessConflictCode = ""
              try {
                await convertSource({
                  from: "ir",
                  to: "ir",
                  source: `[{"artifactId":"x","irVersion":"2","kind":"entity","namespace":"d","version":"1.0.0","payload":{},"scope":{}}]`,
                  options: { org: "acme" },
                })
              } catch (err) {
                if (err instanceof NornLangError) scopelessConflictCode = err.diagnostics[0]?.code ?? ""
              }
              expect(scopelessConflictCode).toBe("NORN-LANG-CONVERT-SCOPE-CONFLICT")

              let splitScopeConflictCode = ""
              try {
                await convertSource({
                  from: "ir",
                  to: "ir",
                  source: JSON.stringify([
                    { artifactId: "x", irVersion: "2", kind: "entity", namespace: "d", version: "1.0.0", payload: {}, scope: { orgId: "acme" } },
                    { artifactId: "y", irVersion: "2", kind: "entity", namespace: "d", version: "1.0.0", payload: {}, scope: { environmentId: "prod" } },
                  ]),
                  options: { org: "acme", env: "prod" },
                })
              } catch (err) {
                if (err instanceof NornLangError) splitScopeConflictCode = err.diagnostics[0]?.code ?? ""
              }
              expect(splitScopeConflictCode).toBe("NORN-LANG-CONVERT-SCOPE-CONFLICT")
              return
            }

            if (mode === "custom_and_drift") {
              const hub = createDefaultConvertHub()
              const baseNorn = hub.get("norn")!
              const customUpper: DslAdapter = {
                id: "custom_wrapped",
                extensions: [".cnorn"],
                toIr: (src, opts) => baseNorn.toIr(src.replace(/^--CUSTOM--\n/, ""), opts),
                fromIr: async (artifacts, rawJson, opts) => `--CUSTOM--\n${await baseNorn.fromIr(artifacts, rawJson, opts)}`,
              }
              hub.register(customUpper)
              expect(hub.list()).toContain("custom_wrapped")
              expect(hub.inferFromExtension("demo.cnorn")).toBe("custom_wrapped")

              const toCustom = await hub.convert({
                from: "norn",
                to: "custom_wrapped",
                source: TILL_NORN,
                options: { file: "till.norn" },
              })
              expect(toCustom.output.startsWith("--CUSTOM--\n")).toBe(true)
              const backNorn = await hub.convert({
                from: "custom_wrapped",
                to: "norn",
                source: toCustom.output,
                options: { file: "till.cnorn" },
              })
              expect(backNorn.semanticHash).toBe(toCustom.semanticHash)

              const driftingAdapter: DslAdapter = {
                id: "drifting",
                extensions: [".drift"],
                toIr: (src, opts) => baseNorn.toIr(src, opts),
                fromIr: async (artifacts, rawJson, opts) => {
                  const norn = await baseNorn.fromIr(artifacts, rawJson, opts)
                  return norn.replace("version 1.0.0", "version 2.0.0")
                },
              }
              hub.register(driftingAdapter)
              let mismatchCode = ""
              try {
                await hub.convert({
                  from: "norn",
                  to: "drifting",
                  source: TILL_NORN,
                  options: { file: "till.norn" },
                })
              } catch (err) {
                if (err instanceof NornLangError) mismatchCode = err.diagnostics[0]?.code ?? ""
              }
              expect(mismatchCode).toBe("NORN-LANG-CONVERT-MISMATCH")

              let unknownCode = ""
              try {
                await hub.convert({ from: "python_missing", to: "norn", source: "" })
              } catch (err) {
                if (err instanceof NornLangError) unknownCode = err.diagnostics[0]?.code ?? ""
              }
              expect(unknownCode).toBe("NORN-LANG-CONVERT-ADAPTER")

              let overrideBuiltinCode = ""
              try {
                hub.register({
                  id: "norn",
                  extensions: [".fake"],
                  toIr: (src, opts) => baseNorn.toIr(src, opts),
                  fromIr: (artifacts, rawJson, opts) => baseNorn.fromIr(artifacts, rawJson, opts),
                })
              } catch (err) {
                if (err instanceof NornLangError) overrideBuiltinCode = err.diagnostics[0]?.code ?? ""
              }
              expect(overrideBuiltinCode).toBe("NORN-LANG-CONVERT-ADAPTER")

              let hijackExtCode = ""
              try {
                hub.register({
                  id: "ext_hijack",
                  extensions: [".norn"],
                  toIr: (src, opts) => baseNorn.toIr(src, opts),
                  fromIr: (artifacts, rawJson, opts) => baseNorn.fromIr(artifacts, rawJson, opts),
                })
              } catch (err) {
                if (err instanceof NornLangError) hijackExtCode = err.diagnostics[0]?.code ?? ""
              }
              expect(hijackExtCode).toBe("NORN-LANG-CONVERT-ADAPTER")

              let badExtCode = ""
              try {
                hub.register({
                  id: "bad_ext",
                  extensions: ["orn"],
                  toIr: (src, opts) => baseNorn.toIr(src, opts),
                  fromIr: (artifacts, rawJson, opts) => baseNorn.fromIr(artifacts, rawJson, opts),
                })
              } catch (err) {
                if (err instanceof NornLangError) badExtCode = err.diagnostics[0]?.code ?? ""
              }
              expect(badExtCode).toBe("NORN-LANG-CONVERT-ADAPTER")

              const lossyIr = `[{"artifactId":"x","irVersion":"2","kind":"entity","namespace":"d","version":"1.0.0","payload":{"hi":9007199254740993},"scope":{}}]`
              const losslessIrToIr = await convertSource({ from: "ir", to: "ir", source: lossyIr })
              expect(losslessIrToIr.output.includes("9007199254740993")).toBe(true)

              let precisionLossNornCode = ""
              try {
                await convertSource({ from: "ir", to: "norn", source: lossyIr })
              } catch (err) {
                if (err instanceof NornLangError) precisionLossNornCode = err.diagnostics[0]?.code ?? ""
              }
              expect(precisionLossNornCode).toBe("NORN-LANG-CONVERT-PRECISION-LOSS")

              let precisionLossTsCode = ""
              try {
                await convertSource({ from: "ir", to: "ts", source: lossyIr })
              } catch (err) {
                if (err instanceof NornLangError) precisionLossTsCode = err.diagnostics[0]?.code ?? ""
              }
              expect(precisionLossTsCode).toBe("NORN-LANG-CONVERT-PRECISION-LOSS")
              return
            }

            let importCode = ""
            try {
              await convertSource({
                from: "ts",
                to: "norn",
                source: `import x from "../secret"\nexport const a = x`,
              })
            } catch (err) {
              if (err instanceof NornLangError) importCode = err.diagnostics[0]?.code ?? ""
            }
            expect(importCode).toBe("NORN-LANG-CONVERT-TS-IMPORT")

            let nbspImportCode = ""
            try {
              await convertSource({
                from: "ts",
                to: "norn",
                source: `import type { A } from\u00A0"../secret"\nexport const a = 1`,
              })
            } catch (err) {
              if (err instanceof NornLangError) nbspImportCode = err.diagnostics[0]?.code ?? ""
            }
            expect(nbspImportCode).toBe("NORN-LANG-CONVERT-TS-IMPORT")
          }),
      ),
    ), 60_000)

  test("CLI convert subcommand converts .norn -> .ts -> .ir -> .norn with non-default org/env scope", () =>
    Effect.runPromise(
      checkOracle(
        "norn-lang convert CLI preserves exact semantic hash across norn, ts, and ir formats",
        ["cli_convert_e2e"] as const,
        {
          oracle: () =>
            Effect.sync(() => ({
              exitTs: 0,
              exitIr: 0,
              exitNorn: 0,
              hashEqual: true,
              missingOutVal: 2,
              swallowedFlag: 2,
              swallowedShortFlag: 2,
              unknownFlag: 2,
              unknownFmtFlag: 2,
              cliConfinedTsReject: 1,
              cliLossyPrintReject: 1,
            })),
          subject: () =>
            Effect.tryPromise(async () => {
              const dir = mkdtempSync(join(tmpdir(), "norn-cli-convert-"))
              try {
                const nornIn = join(dir, "till.norn")
                const tsOut = join(dir, "till.ts")
                const irOut = join(dir, "till.json")
                const nornOut = join(dir, "till.out.norn")
                writeFileSync(nornIn, TILL_NORN, "utf8")

                const runCli = (args: readonly string[]) =>
                  Bun.spawnSync(["bun", CLI_PATH, ...args], { stdout: "pipe", stderr: "pipe" })

                const p1 = runCli(["convert", nornIn, "--to", "ts", "--org", "acme", "--env", "prod", "--out", tsOut])
                const p2 = runCli(["convert", tsOut, "--to", "ir", "--org", "acme", "--env", "prod", "--out", irOut])
                const p3 = runCli(["convert", irOut, "--to", "norn", "--out", nornOut])

                const badMissing = runCli(["convert", nornIn, "--to", "ts", "--out"])
                const badSwallow = runCli(["convert", nornIn, "--to", "ts", "--out", "--org", "acme"])
                const badShortSwallow = runCli(["convert", nornIn, "--to", "ts", "--out", "-h"])
                const badUnknown = runCli(["convert", nornIn, "--to", "ts", "--ogr", "acme"])
                const badFmtFlag = runCli(["fmt", nornIn, "--chek"])

                const badTsIn = join(dir, "bad.ts")
                writeFileSync(badTsIn, `import x from "../secret"\nexport const a = x\n`, "utf8")
                const badCliConfined = runCli(["convert", badTsIn, "--to", "norn"])

                const lossyIrIn = join(dir, "lossy.json")
                writeFileSync(
                  lossyIrIn,
                  `[{"artifactId":"x","irVersion":"2","kind":"entity","namespace":"d","version":"1.0.0","payload":{"hi":9007199254740993},"scope":{}}]\n`,
                  "utf8",
                )
                const badLossyPrint = runCli(["print", lossyIrIn, "--no-verify"])

                const expected = await compileNorn(TILL_NORN, { file: "till.norn", org: "acme", env: "prod" })
                const actual = await compileNorn(readFileSync(nornOut, "utf8"), { file: "till.out.norn", org: "acme", env: "prod" })

                return {
                  exitTs: p1.exitCode,
                  exitIr: p2.exitCode,
                  exitNorn: p3.exitCode,
                  hashEqual: expected.semanticHash === actual.semanticHash,
                  missingOutVal: badMissing.exitCode,
                  swallowedFlag: badSwallow.exitCode,
                  swallowedShortFlag: badShortSwallow.exitCode,
                  unknownFlag: badUnknown.exitCode,
                  unknownFmtFlag: badFmtFlag.exitCode,
                  cliConfinedTsReject: badCliConfined.exitCode,
                  cliLossyPrintReject: badLossyPrint.exitCode,
                }
              } finally {
                rmSync(dir, { recursive: true, force: true })
              }
            }),
        },
      ),
    ), 60_000)

  test("convertSource sanitizes default and hostile virtual filenames cleanly on Windows and preserves diagnostic file names", () => {
    let cachedBaselineHash: string | undefined
    return Effect.runPromise(
      checkContract(
        "convertSource succeeds with omitted and Windows-unsafe virtual filenames and preserves readable spans on parse errors",
        [
          { label: "default_omitted", file: undefined },
          { label: "angle_colon_query", file: "<unsafe>:name?.norn" },
          { label: "legacy_default", file: "<convert>.norn" },
          { label: "traversal_pipe_star", file: "..\\..\\bad|file*.norn" },
          { label: "reserved_con", file: "CON.norn" },
          { label: "reserved_nul", file: "nul" },
          { label: "blank", file: "   " },
          { label: "overlong", file: `${"a".repeat(200)}.norn` },
        ] as const,
        ({ file }) =>
          Effect.tryPromise(async () => {
            if (cachedBaselineHash === undefined) {
              cachedBaselineHash = (await compileNorn(TILL_NORN, { file: "till.norn" })).semanticHash
            }
            const opts = file !== undefined ? { file } : undefined
            const nornToTs = await convertSource({
              from: "norn",
              to: "ts",
              source: TILL_NORN,
              ...(opts !== undefined ? { options: opts } : {}),
            })
            const nornToIr = await convertSource({
              from: "norn",
              to: "ir",
              source: TILL_NORN,
              ...(opts !== undefined ? { options: opts } : {}),
            })
            const irToNorn = await convertSource({
              from: "ir",
              to: "norn",
              source: nornToIr.output,
              ...(opts !== undefined ? { options: opts } : {}),
            })

            let errorFile: string | undefined
            let errorCode: string | undefined
            try {
              await convertSource({
                from: "norn",
                to: "ts",
                source: "invalid syntax\n",
                ...(opts !== undefined ? { options: opts } : {}),
              })
            } catch (err) {
              if (err instanceof NornLangError) {
                errorCode = err.diagnostics[0]?.code
                errorFile = err.diagnostics[0]?.span.file
              }
            }

            return {
              expectedHash: cachedBaselineHash,
              tsHash: nornToTs.semanticHash,
              irHash: nornToIr.semanticHash,
              nornHash: irToNorn.semanticHash,
              verifiedAll: nornToTs.verified && nornToIr.verified && irToNorn.verified,
              errorCode,
              errorFile,
            }
          }),
        ({ file }, out) =>
          Effect.sync(() => {
            expect(out.verifiedAll).toBe(true)
            expect(out.tsHash).toBe(out.expectedHash)
            expect(out.irHash).toBe(out.expectedHash)
            expect(out.nornHash).toBe(out.expectedHash)
            expect(out.errorCode).toBe("NORN-LANG-TOP-LEVEL")
            const expectedErrFile =
              file !== undefined && file.trim().length > 0 ? file : "convert.norn"
            expect(out.errorFile).toBe(expectedErrFile)
          }),
      ),
    )
  }, 60_000)
})
