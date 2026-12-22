import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import {
  chmodSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "../../tools/norn-ts/src/file-system.ts"
import { Http, Layer } from "../../tools/norn-ts/src/script-runtime.ts"
import {
  Arbitrary,
  Effect,
  Schema,
  between,
  checkProperty,
  constantFrom,
  matching,
} from "../../tools/norn-ts/test/property.ts"
import { withTempDir } from "./lib/runtime.ts"
import {
  CommandRunner,
  REPO_ROOT,
  RUST_TOOLCHAIN,
  SPOCK_SHA256,
  SPOCK_VERSION,
  VERUS_SHA256,
  VERUS_TOOLCHAIN,
  VERUS_VERSION,
  Z3_PIP_VERSION,
  Z3_WHEEL_SHA256,
  buildCargoCommand,
  decodeGateProofReport,
  downloadVerified,
  parseCliArgs,
  resolveGateBinary,
  runFastLoop,
  sha256Bytes,
  validateCargoCommand,
  type CommandResult,
  type CommandRunnerService,
  type CommandSpec,
} from "./local-fast-loop.ts"

const CRATE_NAME = matching(/^[a-z][a-z0-9-]{1,20}$/)

describe("local-fast-loop", () => {
  test("pins match norn-skeleton-guard proofs/units.rs and ci.yml", () => {
    const unitsRs = readFileSync(join(REPO_ROOT, "crates/norn-skeleton-guard/src/proofs/units.rs"), "utf8")
    const ciYml = readFileSync(join(REPO_ROOT, ".github/workflows/ci.yml"), "utf8")
    const pins = {
      "verus version": { pin: VERUS_VERSION, rust: (pin: string) => `VERUS_VERSION: &str = "${pin}"`, workflow: (pin: string) => `version=${pin}\n` },
      "verus digest": { pin: VERUS_SHA256, rust: (pin: string) => `"${pin}"`, workflow: (pin: string) => `digest=${pin}\n` },
      "spock release": { pin: SPOCK_VERSION, rust: (pin: string) => `SPOCK_RELEASE: &str = "${pin}"`, workflow: (pin: string) => `download/${pin}/` },
      "spock digest": { pin: SPOCK_SHA256, rust: (pin: string) => `"${pin}"`, workflow: (pin: string) => pin },
      "z3 version": { pin: Z3_PIP_VERSION, rust: null, workflow: (pin: string) => `z3_solver-${pin}-` },
      "z3 digest": { pin: Z3_WHEEL_SHA256, rust: null, workflow: (pin: string) => pin },
    }
    return Effect.runPromise(
      checkProperty(
        "both sources hold each proof tool pin and no other value for it",
        Arbitrary.all({ name: constantFrom(Object.keys(pins) as (keyof typeof pins)[]), at: between(0, 63), other: matching(/^[a-z0-9]$/) }),
        ({ name, at, other }) =>
          Effect.sync(() => {
            const { pin, rust, workflow } = pins[name]
            const index = at % pin.length
            const changed = pin.slice(0, index) + other + pin.slice(index + 1)
            for (const [source, text] of [[unitsRs, rust], [ciYml, workflow]] as const) {
              if (text === null) continue
              assert(source.includes(text(pin)), `missing ${name}`)
              assert.equal(source.includes(text(changed)), changed === pin)
            }
          }),
      ),
    )
  })

  test("buildCargoCommand only emits zero-link shim-safe check/clippy invocations", () =>
    Effect.runPromise(
      checkProperty(
        "cargo-command-policy",
        Arbitrary.all([
          Arbitrary.array(CRATE_NAME, { minLength: 0, maxLength: 3 }),
          Arbitrary.schema(Schema.Boolean),
          Arbitrary.schema(Schema.Boolean),
        ]),
        ([crates, clippy, allTargets]) =>
          buildCargoCommand(crates, clippy, allTargets).pipe(
            Effect.map(cmd => {
              assert.equal(cmd[0], "cargo")
              assert.equal(cmd[1], clippy ? "clippy" : "check")
              assert.equal(cmd.includes("--release"), false)
              assert.equal(cmd.includes("--target-dir"), false)
              assert.equal(cmd.includes("-j"), false)
              assert.equal(cmd.includes("--jobs"), false)
              assert.equal(cmd.some(tok => tok.startsWith("+")), false)
              assert.equal(cmd.includes("--workspace"), crates.length === 0)
              assert.equal(cmd.includes("--all-targets"), allTargets)
            }),
          ),
      ),
    ))

  test("validateCargoCommand rejects build/test and disallowed shim flags", () =>
    Effect.runPromise(
      checkProperty(
        "cargo-policy-rejections",
        constantFrom<readonly string[]>([
          ["cargo", "build", "-p", "norn-core"],
          ["cargo", "test", "-p", "norn-core"],
          ["cargo", "run", "-p", "norn-cli"],
          ["cargo", "check", "--target-dir", "/tmp/x"],
          ["cargo", "check", "--target-dir=/tmp/x"],
          ["cargo", "check", "--release"],
          ["cargo", "check", "-j", "4"],
          ["cargo", "check", "--jobs=2"],
          ["cargo", "+1.100.0", "check", "-p", "norn-core"],
          ["cargo", "clippy", "--release", "-p", "norn-core"],
        ]),
        badCmd =>
          Effect.result(validateCargoCommand(badCmd)).pipe(
            Effect.map(res => {
              assert.equal(res._tag, "Failure")
              if (res._tag === "Failure") {
                assert.equal(res.failure._tag, "CargoPolicyError")
              }
            }),
          ),
      ),
    ))

  test("parseCliArgs parses valid flags and rejects malformed invocations", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty(
          "valid cli flags parse into matching CliOptions",
          Arbitrary.all([
            Arbitrary.array(CRATE_NAME, { minLength: 1, maxLength: 2 }),
            Arbitrary.schema(Schema.Boolean),
            Arbitrary.schema(Schema.Boolean),
            Arbitrary.schema(Schema.Boolean),
          ]),
          ([crates, clippy, allTargets, cold]) =>
            parseCliArgs([
              ...crates.flatMap(c => ["--crate", c]),
              ...(clippy ? ["--clippy"] : []),
              ...(allTargets ? ["--all-targets"] : []),
              ...(cold ? ["--cold"] : []),
              "--base",
              "oss/main",
              "--json",
            ]).pipe(
              Effect.map(parsed => {
                assert.deepEqual(parsed.crates, crates)
                assert.equal(parsed.clippy, clippy)
                assert.equal(parsed.allTargets, allTargets)
                assert.equal(parsed.coldProofs, cold)
                assert.equal(parsed.baseRef, "oss/main")
                assert.equal(parsed.json, true)
              }),
            ),
          { runs: 16 },
        )
        yield* checkProperty(
          "invalid cli arguments fail closed",
          Arbitrary.all({
            before: Arbitrary.array(constantFrom(["--clippy", "--cold", "--json"]), { maxLength: 3 }),
            fault: constantFrom(["unknown", "no value", "flag as value"]),
            option: constantFrom(["--crate", "--base", "--root", "--tools-dir", "--norn-gate"]),
            name: CRATE_NAME,
          }),
          ({ before, fault, option, name }) =>
            Effect.result(parseCliArgs([...before, ...(fault === "unknown" ? [`--no-such-${name}`] : fault === "no value" ? [option] : [option, "--json"])])).pipe(
              Effect.map(res => {
                assert.equal(res._tag, "Failure")
              }),
            ),
        )
      }),
    ))

  test("downloadVerified verifies sha256, hits cache, and fails closed on mismatch or offline miss", () =>
    Effect.runPromise(
      checkProperty(
        "downloadVerified enforces sha256 and offline cache rules",
        matching(/^[a-z0-9-]{4,24}$/),
        payloadText =>
          withTempDir("norn-fast-loop-dl-", dir =>
            Effect.gen(function* () {
              const payload = new TextEncoder().encode(payloadText)
              const digest = sha256Bytes(payload)
              const dest = join(dir, "tool.bin")

              let fetches = 0
              const okFetch: typeof fetch = (() => {
                fetches += 1
                return Promise.resolve(new Response(payload, { status: 200 }))
              }) as typeof fetch

              const offlineMiss = yield* Effect.result(
                downloadVerified("https://example.invalid/tool", dest, digest, false),
              )
              assert.equal(offlineMiss._tag, "Failure")

              const fetched = yield* downloadVerified("https://example.invalid/tool", dest, digest, true).pipe(
                Effect.provide(Layer.succeed(Http, okFetch)),
              )
              assert.equal(fetched, dest)
              assert.equal(fetches, 1)

              const cached = yield* downloadVerified("https://example.invalid/tool", dest, digest, false).pipe(
                Effect.provide(Layer.succeed(Http, okFetch)),
              )
              assert.equal(cached, dest)
              assert.equal(fetches, 1)

              const badFetch: typeof fetch = (() =>
                Promise.resolve(new Response(new TextEncoder().encode(`${payloadText}!`), { status: 200 }))) as typeof fetch
              const badRes = yield* Effect.result(
                downloadVerified("https://example.invalid/bad", join(dir, "bad.bin"), digest, true).pipe(
                  Effect.provide(Layer.succeed(Http, badFetch)),
                ),
              )
              assert.equal(badRes._tag, "Failure")
            }),
          ),
        { runs: 8 },
      ),
    ))

  test("runFastLoop delegates gate/spock/verus to norn-gate and enforces zero-link cargo", () =>
    Effect.runPromise(
      checkProperty(
        "runFastLoop delegates proofs to norn-gate and runs shim-safe cargo",
        Arbitrary.all([CRATE_NAME, Arbitrary.schema(Schema.Boolean), Arbitrary.schema(Schema.Boolean)]),
        ([crateName, clippy, cold]) =>
          withTempDir("norn-fast-loop-run-", dir =>
            Effect.gen(function* () {
              const fakeGate = join(dir, "norn-gate")
              const verusRoot = join(dir, "tools", "verus", VERUS_VERSION, "verus-x86-linux")
              const spockDir = join(dir, "tools", "spock", SPOCK_VERSION)
              const z3Dir = join(dir, "tools", "z3", Z3_PIP_VERSION, "bin")
              mkdirSync(verusRoot, { recursive: true })
              mkdirSync(spockDir, { recursive: true })
              mkdirSync(z3Dir, { recursive: true })
              for (const bin of [fakeGate, join(verusRoot, "verus"), join(verusRoot, "z3"), join(spockDir, "spock"), join(z3Dir, "z3")]) {
                writeFileSync(bin, "#!/bin/sh\nexit 0\n")
                chmodSync(bin, 0o755)
              }
              const stubHash = sha256Bytes(new TextEncoder().encode("#!/bin/sh\nexit 0\n"))
              writeFileSync(
                join(dir, "tools", "verus", VERUS_VERSION, ".verified.json"),
                JSON.stringify({ archiveSha256: VERUS_SHA256, binaries: { verus: stubHash, z3: stubHash } }),
              )
              writeFileSync(
                join(dir, "tools", "spock", SPOCK_VERSION, ".verified.json"),
                JSON.stringify({ archiveSha256: SPOCK_SHA256, binaries: { spock: stubHash } }),
              )
              writeFileSync(
                join(dir, "tools", "z3", Z3_PIP_VERSION, ".verified.json"),
                JSON.stringify({ archiveSha256: Z3_WHEEL_SHA256, binaries: { z3: stubHash } }),
              )

              const missingExplicit = yield* Effect.result(resolveGateBinary(dir, join(dir, "missing-gate")))
              assert.equal(missingExplicit._tag, "Failure")

              const seen: CommandSpec[] = []
              const runner: CommandRunnerService = {
                run: spec => {
                  seen.push(spec)
                  if (spec.cmd[1] === "prove") {
                    const isVerus = spec.cmd.includes("--verus")
                    const report = {
                      ok: true,
                      key: "deadbeef",
                      elapsed_ms: 42,
                      units: [
                        { id: isVerus ? "verus:mod" : "spock:prove:commitment", key: "k1", outcome: "cached", elapsed_ms: 10, failure: null },
                      ],
                    }
                    const prefixedStdout = `OK 1/1 guards (12ms, files=1 hits=1)\n${JSON.stringify(report, null, 2)}\n`
                    assert.equal(decodeGateProofReport(prefixedStdout)._tag, "Some")
                    return Effect.succeed<CommandResult>({
                      exitCode: 0,
                      stdout: prefixedStdout,
                      stderr: "",
                      wallSeconds: 0.05,
                      peakRssKib: 8192,
                    })
                  }
                  return Effect.succeed<CommandResult>({
                    exitCode: 0,
                    stdout: "OK",
                    stderr: "",
                    wallSeconds: 0.1,
                    peakRssKib: 16384,
                  })
                },
                which: () => Effect.succeed(undefined),
              }

              const opts = yield* parseCliArgs([
                "--root",
                dir,
                "--tools-dir",
                join(dir, "tools"),
                "--norn-gate",
                fakeGate,
                "--base",
                "oss/main",
                "--crate",
                crateName,
                ...(clippy ? ["--clippy"] : []),
                ...(cold ? ["--cold"] : []),
                "--no-download",
                "--json",
              ])
              const outcome = yield* runFastLoop(opts).pipe(Effect.provide(Layer.succeed(CommandRunner, runner)))
              assert.equal(outcome.ok, true)
              assert.equal(seen.length, 4)

              writeFileSync(join(spockDir, "spock"), "#!/bin/sh\necho tampered\n")
              const tampered = yield* Effect.result(
                runFastLoop(opts).pipe(Effect.provide(Layer.succeed(CommandRunner, runner))),
              )
              assert.equal(tampered._tag, "Failure")

              assert.deepEqual(seen[0]?.cmd, [fakeGate, "local", "--fast", "--root", dir, "--base", "oss/main"])
              assert.equal(seen[0]?.envOverrides?.RUSTUP_TOOLCHAIN, RUST_TOOLCHAIN)

              assert.deepEqual(seen[1]?.cmd, [
                fakeGate,
                "prove",
                "--spock",
                "--root",
                dir,
                "--json",
                "--spock-bin",
                join(spockDir, "spock"),
                ...(cold ? ["--cold"] : []),
              ])
              assert.equal(seen[1]?.envOverrides?.SPOCK_BIN, join(spockDir, "spock"))

              assert.deepEqual(seen[2]?.cmd, [
                fakeGate,
                "prove",
                "--verus",
                "--root",
                dir,
                "--json",
                ...(cold ? ["--cold"] : []),
              ])
              assert.equal(seen[2]?.envOverrides?.RUSTUP_TOOLCHAIN, VERUS_TOOLCHAIN)
              assert.equal(seen[2]?.envOverrides?.VERUS_Z3_PATH, join(verusRoot, "z3"))

              assert.deepEqual(seen[3]?.cmd, ["cargo", clippy ? "clippy" : "check", "-p", crateName])
              assert.equal(seen[3]?.envOverrides?.RUSTUP_TOOLCHAIN, RUST_TOOLCHAIN)

              const summary = JSON.parse(outcome.output) as { ok: boolean; stages: { name: string; status: string }[] }
              assert.equal(summary.ok, true)
              assert.deepEqual(
                summary.stages.map(s => [s.name, s.status]),
                [
                  ["gate", "pass"],
                  ["spock", "pass"],
                  ["verus", "pass"],
                  ["cargo", "pass"],
                ],
              )
            }),
          ),
        { runs: 8 },
      ),
    ))
})
