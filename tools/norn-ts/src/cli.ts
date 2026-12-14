#!/usr/bin/env bun
import { currentProcess, exit } from "./runtime-process.ts"
/** Compile typed definitions and run the authoritative Rust checker ABI. */
import { Cause, Effect, Result } from "effect"
import { ProjectError } from "./project.ts"
import { existsSync, statSync, writeFileSync } from "./file-system.ts"
import { join, resolve } from "node:path"
import { ProfileChecker, compileDashboards, compileQuestions } from "./native-compiler.ts"
import { loadChecker, sourceMappedDiagnostics, staleCheckerWarning } from "./checker-abi.ts"
import { admit } from "./pack.ts"

function projectCommand(run: () => number | Promise<number | void>) {
  return Effect.runPromise(Effect.catchCause(Effect.promise(() => Promise.resolve(run())), cause => {
    const error = Cause.squash(cause)
    if (!(error instanceof ProjectError)) return Effect.die(error)
    currentProcess().stdout.write(`${JSON.stringify(error.diagnostic)}\n`)
    return Effect.succeed(error.exitCode)
  }))
}

const commandFlags: Readonly<Record<string, readonly string[]>> = {
  check: ["--org", "--env", "--forbid-unsafe-zen", "--json"],
  compile: ["--org", "--env", "--out", "--forbid-unsafe-zen", "--json"],
  profile: ["--org", "--env", "--json"], question: ["--out", "--json"], dashboard: ["--out", "--json"],
  codegen: ["--ts", "--check", "--out", "--org", "--env", "--base"],
  setup: ["--version", "--base-url", "--cache-dir", "--repo", "--help", "-h"],
  init: ["--namespace", "--org", "--env", "--template", "--no-install", "--json"],
  fmt: ["--check", "--json"], seed: ["--json", "--artifacts", "--manifest", "--state", "--strict-drift", "--actor"], explain: ["--wording", "--locale", "--json"],
  plan: ["--url", "--org", "--env", "--email", "--password-env", "--token-env", "--expected-version", "--json"],
}
const { argv } = currentProcess()
const subcommand = argv[2] ?? ""
const allowed = Object.hasOwn(commandFlags, subcommand) ? commandFlags[subcommand] : subcommand === "apply" ? commandFlags.plan : undefined
if (allowed) {
  const unknown = argv.slice(3).find((arg) => /^--?[a-z]/i.test(arg) && !allowed.includes(arg))
  if (unknown) {
    const { closestFlag } = await import("./cli-flags.ts")
    const suggestion = closestFlag(unknown, allowed)
    const message = `Unknown flag ${unknown} for ${subcommand}.${suggestion ? ` Did you mean ${suggestion}?` : ""}`
    if (argv.includes("--json")) {
      currentProcess().stdout.write(`${JSON.stringify({ code: "cli.project.usage", message })}\n`)
    } else currentProcess().stderr.write(`${message}\n`)
    exit(2)
  }
}

if (subcommand === "--version" || subcommand === "-V") {
  const { versionLine } = await import("./build-info.ts")
  currentProcess().stdout.write(`${versionLine()}\n`)
  exit(0)
}
if (subcommand === "fmt") {
  const { fmt } = await import("./fmt.ts")
  exit((await projectCommand(() => fmt(argv.slice(3)))) ?? 0)
}
if (subcommand === "explain") {
  const { explain } = await import("./explain.ts")
  exit(await explain(argv.slice(3)))
}
if (subcommand === "codegen") {
  const { codegenCli } = await import("./codegen.ts")
  exit(await codegenCli(argv.slice(3)))
}
if (subcommand === "dev") {
  const { dev } = await import("./dev.ts")
  exit((await projectCommand(() => dev(argv.slice(3)))) ?? 0)
}
if (subcommand === "seed") {
  const { seedCli } = await import("./seed.ts")
  exit((await projectCommand(() => seedCli(argv.slice(3)))) ?? 0)
}
if (subcommand === "plan" || subcommand === "apply") {
  const { main } = await import("./apply.ts")
  exit(await main(subcommand, argv.slice(3)))
}
if (subcommand === "setup") {
  const { setupCli } = await import("./setup.ts")
  exit(await setupCli(argv.slice(3)))
}
if (subcommand === "init") {
  const { init } = await import("./init.ts")
  exit((await projectCommand(() => init(argv.slice(3)))) ?? 0)
}

const [command, input, ...flags] = argv.slice(2)
function option(name: string): string | undefined {
  const index = flags.indexOf(name)
  const value = index < 0 ? undefined : flags[index + 1]
  return value === undefined || value.startsWith("--") ? undefined : value
}
const hasFlag = (name: string): boolean => flags.includes(name)
if (!input || (command !== "check" && command !== "compile" && command !== "profile" && command !== "question" && command !== "dashboard")) {
  currentProcess().stderr.write("usage: norn-ts <check|compile|profile> <pack-dir|file.ts> --org ID --env ID [--forbid-unsafe-zen] [--out FILE]\n       norn-ts question <file.ts> [--out FILE]\n       norn-ts dashboard <file.ts> [--out FILE]\n       norn-ts explain <action|law|concept> <id> [--wording FILE --locale TAG] [--json]\n       norn-ts codegen --ts <artifacts.json|dir|pack-dir> [--base SET]... [--out FILE.d.ts] [--check]\n       norn-ts setup [--version TAG] [--base-url URL]\n       norn-ts init <dir> | norn-ts dev [--port N] [--json] | norn-ts seed [--json] | norn-ts fmt\n       norn-ts plan|apply <pack-dir|file.ts> --url URL --org ID --env ID (--email EMAIL --password-env VAR | --token-env VAR)\n")
  exit(2)
}
if (!existsSync(input)) {
  currentProcess().stderr.write(`${command}: ${input} does not exist\n`)
  exit(2)
}
if (command === "profile") {
  if (!statSync(input).isFile()) exit(1)
  const reports = new ProfileChecker().check([resolve(input)])
  currentProcess().stdout.write(`${JSON.stringify(reports)}\n`)
  exit(reports.every((report) => report.diagnostics.length === 0) ? 0 : 1)
}
if (command === "question" || command === "dashboard") {
  if (!statSync(input).isFile()) { currentProcess().stderr.write(`${command} expects one TypeScript module\n`); exit(2) }
  const result = command === "question" ? compileQuestions(resolve(input)) : compileDashboards(resolve(input))
  if (!result.ok) { currentProcess().stdout.write(`${JSON.stringify(result)}\n`); exit(1) }
  const document = `${JSON.stringify("questions" in result ? result.questions : result.dashboards)}\n`
  const output = option("--out")
  if (output) writeFileSync(output, document)
  else currentProcess().stdout.write(document)
  exit(0)
}
// A project directory (one holding norn.json) is read exactly as `norn dev`
// and `norn explain` read it: its manifest's sources and scope, its JSON
// artifacts and definitions (one loader, `compileProjectPack`).
const project = statSync(input).isDirectory() && existsSync(join(input, "norn.json"))
const orgId = option("--org")
const environmentId = option("--env")
if (!project && (!orgId || !environmentId)) {
  currentProcess().stderr.write("--org and --env are required\n")
  exit(2)
}
if (command === "check") {
  // Before compiling: a project whose sources do not compile is told too.
  const { warnAuthoringVersion } = await import("./authoring-version.ts")
  warnAuthoringVersion(resolve(input))
}
const forbidUnsafeZen = hasFlag("--forbid-unsafe-zen") ? true : undefined
const { loadInputPack } = await import("./worker.ts")
const { pack, omitted } = loadInputPack(input, {
  ...(orgId && environmentId ? { scope: { orgId, environmentId } } : {}),
  ...(forbidUnsafeZen !== undefined ? { forbidUnsafeZen } : {}),
})
if (!pack.ok) {
  currentProcess().stdout.write(`${JSON.stringify(pack)}\n`)
  exit(1)
}
if (command === "compile") {
  const output = option("--out")
  const document = `${JSON.stringify(pack.artifacts)}\n`
  if (output) writeFileSync(output, document)
  else currentProcess().stdout.write(document)
} else {
  const loaded = await Effect.runPromise(Effect.result(Effect.tryPromise(() => {
    const stale = staleCheckerWarning()
    if (stale) currentProcess().stderr.write(`${stale}\n`)
    return loadChecker()
  })))
  const checker = Result.getOrUndefined(loaded)
  if (!checker) {
    const error = Result.isFailure(loaded) ? loaded.failure.cause : "NORN_CHECKER_WASM_PKG is not set"
    const { cliDiagnostic, formatCliDiagnostic, registeredCodes } = await import("./cli-diagnostic.ts")
    const detail = (error instanceof Error ? error.message : String(error))
      .split(/\r\n|[\r\n\u0085\u2028\u2029]/)
      // oxlint-disable-next-line no-control-regex -- Strips control characters from terminal error output.
      .map((line) => line.replace(/[\u0000-\u001f\u007f-\u009f]+/g, " ").trim())
      .filter((line) => line.length > 0 && !/^at\s/.test(line))
      .join(" ")
      .replace(/\s+/g, " ")
    const base = registeredCodes().get("cli.setup.checker_unavailable")?.message ?? ""
    const message = base ? (detail ? `${base} (${detail})` : base) : detail
    const refusal = new ProjectError("cli.setup.checker_unavailable", message, 2)
    currentProcess().stderr.write(`${formatCliDiagnostic(cliDiagnostic(refusal))}\n`)
    exit(refusal.exitCode)
  }
  const { report } = admit(checker, pack)
  const { runExamples } = await import("./examples.ts")
  const failedExamples = report.admitted ? runExamples(checker, pack.artifacts, pack.examples) : []
  const diagnostics = [...pack.warnings, ...sourceMappedDiagnostics(report.diagnostics.diagnostics, pack.sourceMap), ...failedExamples]
  const admitted = report.admitted && failedExamples.length === 0
  const { omittedLines } = await import("./worker.ts")
  for (const line of omittedLines(omitted)) currentProcess().stderr.write(`${line}\n`)
  currentProcess().stdout.write(`${JSON.stringify({ ...report, admitted, diagnostics, ...(omitted.length > 0 ? { omittedDefinitions: omitted } : {}) })}\n`)
  exit(admitted ? 0 : 1)
}
