import { describe, expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { Effect, checkContract, checkOracle, checkProperty } from "../../../tools/norn-ts/test/property.ts"
import { convertSource, createDefaultConvertHub, type DslAdapter } from "../src/convert.ts"
import { emitTs } from "../src/emit_ts.ts"
import {
  canonicalJsonText,
  definitionHashesFromJson,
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
            const protoWith = `[{"artifactId":"d.a","__proto__":{"evil":1}}]`
            const protoWithout = `[{"artifactId":"d.a"}]`
            const dupIds = `[{"artifactId":"d.a"},{"artifactId":"d.a"}]`

            let dupRejected = false
            try {
              semanticSetHashFromJson(dupIds)
            } catch {
              dupRejected = true
            }

            return {
              hashA: semanticSetHashFromJson(a),
              hashB: semanticSetHashFromJson(b),
              hashADiffPath: semanticSetHashFromJson(aDiffPath),
              defA: definitionHashesFromJson(a).get("d.a"),
              defB: definitionHashesFromJson(b).get("d.a"),
              hashNegZero: semanticSetHashFromJson(negZero),
              hashPosZero: semanticSetHashFromJson(posZero),
              hashProtoWith: semanticSetHashFromJson(protoWith),
              hashProtoWithout: semanticSetHashFromJson(protoWithout),
              canonA: canonicalJsonText(`{"b":9007199254740993,"a":1}`),
              dupRejected,
            }
          }),
        (_tag, out) =>
          Effect.sync(() => {
            expect(out.hashA).not.toBe(out.hashB)
            expect(out.defA).not.toBe(out.defB)
            expect(out.hashA).toBe(out.hashADiffPath)
            expect(out.hashNegZero).toBe(out.hashPosZero)
            expect(out.hashProtoWith).not.toBe(out.hashProtoWithout)
            expect(out.canonA).toBe(`{"a":1,"b":9007199254740993}`)
            expect(out.dupRejected).toBe(true)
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
              return
            }

            let importCode = ""
            try {
              await convertSource({
                from: "ts",
                to: "norn",
                source: `import x from "../secret"\nexport const a = x`,
                options: { confineImports: true },
              })
            } catch (err) {
              if (err instanceof NornLangError) importCode = err.diagnostics[0]?.code ?? ""
            }
            expect(importCode).toBe("NORN-LANG-CONVERT-TS-IMPORT")
          }),
      ),
    ))

  test("CLI convert subcommand converts .norn -> .ts -> .ir -> .norn with non-default org/env scope", () =>
    Effect.runPromise(
      checkOracle(
        "norn-lang convert CLI preserves exact semantic hash across norn, ts, and ir formats",
        ["cli_convert_e2e"] as const,
        {
          oracle: () => Effect.sync(() => ({ exitTs: 0, exitIr: 0, exitNorn: 0, hashEqual: true })),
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

                const expected = await compileNorn(TILL_NORN, { file: "till.norn", org: "acme", env: "prod" })
                const actual = await compileNorn(readFileSync(nornOut, "utf8"), { file: "till.out.norn", org: "acme", env: "prod" })

                return {
                  exitTs: p1.exitCode,
                  exitIr: p2.exitCode,
                  exitNorn: p3.exitCode,
                  hashEqual: expected.semanticHash === actual.semanticHash,
                }
              } finally {
                rmSync(dir, { recursive: true, force: true })
              }
            }),
        },
      ),
    ))
})
