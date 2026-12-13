import { currentProcess } from "./runtime-process.ts"
import { Result, Cause, Effect, Option, Schema } from "effect"
import { parseArtifactJson } from "./canonical.ts"
import { existsSync, readFileSync, realpathSync, statSync } from "./file-system.ts"
import { isAbsolute, join, relative, resolve, sep } from "node:path"
import { ProjectError, readProject } from "./project.ts"

const LOOPBACK_URL = /^http:\/\/(?:127\.0\.0\.1|\[::1\]):\d{1,5}$/

/** One local principal of the running session. */
export interface SeedSession {
  readonly url: string
  readonly scope: { readonly orgId: string; readonly environmentId: string }
  readonly developer: string
  /** Every local principal's token, by actor. */
  readonly tokens: ReadonlyMap<string, string>
}

const isRecord = Schema.is(Schema.Record(Schema.String, Schema.Unknown))
const decodeBody = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Unknown))

/** Whether `path`, with every symlink resolved, is inside the project root `realRoot`. */
function insideProject(realRoot: string, path: string): boolean {
  let real: string
  const realResult = Result.try(() => realpathSync(path))
  if (Result.isFailure(realResult)) {
    return false
  } else { real = realResult.success } // a dangling link resolves nowhere, so not inside the project
  return real.startsWith(realRoot + sep)
}

/**
 * The running `norn dev` of `root`, as its descriptor (`norn-dev/1`) names it.
 * A token file is read only when it resolves, symlinks and all, inside the
 * project: a bearer token is never read from anywhere else.
 */
export function seedSession(root: string): SeedSession {
  return Result.getOrThrowWith(Result.gen(function* () {
    const path = join(root, ".norn/dev.json")
    if (!existsSync(path)) return yield* Result.fail(new ProjectError("cli.project.io", `No running norn dev in ${root}: start it there first (${path} is missing).`, 3))
    const invalid = (why: string) => new ProjectError("cli.project.io", `${path} is not a loopback norn-dev/1 descriptor: ${why}.`, 3)
    let descriptor: unknown
    const descriptorResult = Result.try(() => JSON.parse(readFileSync(path, "utf8")))
    if (Result.isFailure(descriptorResult)) {
      return yield* Result.fail(invalid("it is not JSON"))
    } else { descriptor = descriptorResult.success }
    if (!isRecord(descriptor) || descriptor["format"] !== "norn-dev/1") return yield* Result.fail(invalid("its format is not norn-dev/1"))
    const { url, scope, actor } = descriptor
    if (typeof url !== "string" || !LOOPBACK_URL.test(url)) return yield* Result.fail(invalid("its url is not a loopback address"))
    if (!isRecord(scope) || typeof scope["orgId"] !== "string" || typeof scope["environmentId"] !== "string") return yield* Result.fail(invalid("it names no scope"))
    if (typeof actor !== "string" || actor === "") return yield* Result.fail(invalid("it names no actor"))
    const realRoot = realpathSync(root)
    const token = (file: unknown): string => Result.getOrThrowWith(Result.gen(function* () {
        if (typeof file !== "string") return yield* Result.fail(invalid("a session names no token file"))
        const at = resolve(root, file)
        const inside = relative(resolve(root), at)
        if (inside.startsWith("..") || isAbsolute(inside)) return yield* Result.fail(new ProjectError("cli.project.io", `The token file ${file} is outside the project.`, 3))
        if (!existsSync(at)) return yield* Result.fail(new ProjectError("cli.project.io", `The token file ${file} is missing: restart norn dev in ${root}.`, 3))
        if (!insideProject(realRoot, at)) return yield* Result.fail(new ProjectError("cli.project.io", `The token file ${file} is outside the project.`, 3))
        if (!statSync(at).isFile()) return yield* Result.fail(new ProjectError("cli.project.io", `The token file ${file} is not a file: restart norn dev in ${root}.`, 3))
        return readFileSync(at, "utf8").trim()
      }), error => error)
    const sessionOf = (value: unknown): { actor: string; tokenFile: unknown } => Result.getOrThrowWith(Result.gen(function* () {
        if (!isRecord(value) || typeof value["actor"] !== "string" || value["actor"] === "") return yield* Result.fail(invalid("a session names no actor"))
        return { actor: value["actor"], tokenFile: value["tokenFile"] }
      }), error => error)
    const tokens = new Map<string, string>([[actor, token(descriptor["tokenFile"])]])
    if (descriptor["reviewer"] !== undefined) {
      const reviewer = sessionOf(descriptor["reviewer"])
      tokens.set(reviewer.actor, token(reviewer.tokenFile))
    }
    const principals = descriptor["principals"] ?? []
    if (!Array.isArray(principals)) return yield* Result.fail(invalid("its principals are not a list"))
    for (const principal of principals.map(sessionOf)) tokens.set(principal.actor, token(principal.tokenFile))
    return { url, scope: { orgId: scope["orgId"], environmentId: scope["environmentId"] }, developer: actor, tokens }
  }), error => error)
}

export interface SeedCall {
  readonly actor: string
  readonly action: string
  readonly idempotencyKey: string
  readonly input: Record<string, unknown>
}

/** The project's seed calls; a document that is not `norn-calls/1` is a ProjectError. */
export function readSeed(root: string): SeedCall[] {
  return Result.getOrThrowWith(Result.gen(function* () {
    const path = join(root, "seed/calls.json")
    if (!existsSync(path)) return []
    const invalid = (why: string) => new ProjectError("cli.project.io", `${path} is not a norn-calls/1 document: ${why}.`, 3)
    let document: unknown
    const documentResult = Result.try(() => JSON.parse(readFileSync(path, "utf8")))
    if (Result.isFailure(documentResult)) {
      return yield* Result.fail(invalid("it is not JSON"))
    } else { document = documentResult.success }
    if (!isRecord(document) || document["format"] !== "norn-calls/1" || !Array.isArray(document["calls"])) return yield* Result.fail(invalid("it is not an object with format norn-calls/1 and a calls list"))
    return document["calls"].map((call: unknown, index: number): SeedCall => Result.getOrThrowWith(Result.gen(function* () {
        const text = (key: string) => isRecord(call) && typeof call[key] === "string" && call[key] !== ""
        if (!isRecord(call) || !text("actor") || !text("action") || !text("idempotencyKey") || !isRecord(call["input"])) {
          return yield* Result.fail(invalid(`call ${index} is not { actor, action, idempotencyKey, input } with non-empty text and an object input`))
        }
        return { actor: call["actor"] as string, action: call["action"] as string, idempotencyKey: call["idempotencyKey"] as string, input: call["input"] }
      }), error => error))
  }), error => error)
}

/** A call the cell parked for a decision, and the decision it waits on. */
export interface ParkedCall {
  readonly step: string
  readonly decision: unknown
}

/** What the seed did (with the calls parked for a decision), or the cell's refusal that stopped it. */
export type SeedResult =
  | { readonly ok: true; readonly calls: number; readonly parked: readonly ParkedCall[] }
  | { readonly ok: false; readonly step: string; readonly status: number; readonly refusal: unknown }

/**
 * Send each call as its actor; stop at the first refusal. A call parked for a
 * decision (202, APPROVAL-1) is not a refusal: it is reported and the seed goes on.
 */
export function seed(session: SeedSession, calls: readonly SeedCall[], fetcher: typeof fetch = fetch): Promise<SeedResult> {
  return Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<SeedResult, ProjectError> {
    const query = new URLSearchParams({ orgId: session.scope.orgId, environmentId: session.scope.environmentId }).toString()
    const parked: ParkedCall[] = []
    for (const call of calls) {
      const token = session.tokens.get(call.actor)
      if (token === undefined) return yield* new ProjectError("cli.project.invalid_manifest", `The seed sends a call as ${call.actor}, who is not a local principal of this norn dev: name it in norn.json dev.principals.`)
      const response = yield* Effect.promise(() => fetcher(`${session.url}/v1/actions/${encodeURIComponent(call.action)}?${query}`, {
        method: "POST",
        headers: { authorization: `Bearer ${token}`, "content-type": "application/json", accept: "application/json" },
        body: JSON.stringify({ input: call.input, idempotencyKey: call.idempotencyKey }),
      }))
      const text = yield* Effect.promise(() => response.text())
      if (response.status === 200) continue
      const body = text === "" ? null : Option.getOrElse(decodeBody(text), () => text)
      const step = `${call.action} as ${call.actor} (${call.idempotencyKey})`
      if (response.status === 202) {
        parked.push({ step, decision: isRecord(body) ? body["decision"] ?? null : null })
        continue
      }
      return { ok: false, step, status: response.status, refusal: body }
    }
    return { ok: true, calls: calls.length, parked }
  }))
}

/** Preserve the native planner's exact action and commitment. Validate the entire plan before dispatch. */
export function plannedCalls(plan: unknown, actor: string): SeedCall[] {
  return Result.getOrThrowWith(Result.gen(function* () {
    const invalid = () => new ProjectError("cli.project.invalid_manifest", "Expected an admitted norn.apply.plan/1 without drift.")
    if (!isRecord(plan) || plan["format"] !== "norn.apply.plan/1" || !Array.isArray(plan["steps"])) return yield* Result.fail(invalid())
    const calls: SeedCall[] = []
    for (const step of plan["steps"]) {
      if (!isRecord(step) || (step["tier"] !== "config" && step["tier"] !== "master")) return yield* Result.fail(invalid())
      if (step["op"] === "noop") continue
      const call = step["call"]
      if ((step["op"] !== "create" && step["op"] !== "update") || !isRecord(call)) return yield* Result.fail(invalid())
      const { action, input, idempotencyKey } = call
      if (typeof action !== "string" || typeof idempotencyKey !== "string" || !isRecord(input)
        || input["objectType"] !== step["objectType"] || input["key"] !== step["key"] || !isRecord(input["fields"])) return yield* Result.fail(invalid())
      calls.push({ actor, action, input, idempotencyKey })
    }
    return calls
  }), error => error)
}

const catalogCalls = Effect.fnUntraced(function* (args: readonly string[], session: SeedSession) {
  const usage = () => new ProjectError("cli.project.usage", "Usage: norn-ts seed --artifacts FILE --manifest FILE [--state FILE] [--strict-drift] [--actor ID] [--json]", 2)
  const options = new Map<string, string>()
  for (let i = 0; i < args.length; i++) {
    const flag = args[i]
    if (flag === "--strict-drift") continue
    const value = args[++i]
    if (!flag || !["--artifacts", "--manifest", "--state", "--actor"].includes(flag) || options.has(flag) || !value || value.startsWith("--")) return yield* usage()
    options.set(flag, value)
  }
  if (!options.has("--artifacts") || !options.has("--manifest")) return yield* usage()
  const actor = options.get("--actor") ?? session.developer
  options.delete("--actor")
  const command = ["apply", "--json", ...Array.from(options.entries()).flat()]
  if (args.includes("--strict-drift")) command.push("--strict-drift")
  const { runNorn } = yield* Effect.promise(() => import("./native-compiler.ts"))
  const result = runNorn(command)
  if (result.exitCode !== 0) return yield* new ProjectError("cli.project.invalid_manifest", result.stdout || result.stderr || "Native apply refused the plan.")
  return plannedCalls(parseArtifactJson(result.stdout), actor)
})

/** Run in the project while its `norn dev` serves. Catalog mode never replays unrelated seed calls. */
export function seedCli(args: readonly string[]): Promise<number> {
  return Effect.runPromise(Effect.gen(function* () {
    const options = args.filter((arg) => arg !== "--json")
    const { root } = readProject()
    const session = seedSession(root)
    const calls = options.length ? yield* Effect.catchCause(catalogCalls(options, session), cause => {
      const error = Cause.squash(cause)
      return Effect.fail(error instanceof ProjectError ? error :
        new ProjectError("cli.project.io", `Cannot run native norn apply: ${String(error)}`, 3))
    }) : readSeed(root)
    const result = yield* Effect.promise(() => seed(session, calls))
    if (args.includes("--json")) currentProcess().stdout.write(`${JSON.stringify(result)}\n`)
    else if (result.ok) {
      currentProcess().stdout.write(`seeded ${result.calls} call(s)${result.parked.length > 0 ? `, ${result.parked.length} parked for a decision` : ""}\n`)
      for (const call of result.parked) currentProcess().stdout.write(`  parked: ${call.step}, waiting on decision ${JSON.stringify(isRecord(call.decision) ? call.decision["id"] ?? null : null)}\n`)
    }
    else currentProcess().stdout.write(`refused at ${result.step} (${result.status}): ${JSON.stringify(result.refusal)}\n`)
    return result.ok ? 0 : 1
  }))
}
