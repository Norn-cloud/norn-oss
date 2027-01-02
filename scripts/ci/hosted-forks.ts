import { createPrivateKey, generateKeyPairSync, randomBytes, sign } from "node:crypto"
import { join, resolve } from "node:path"
import {
  type AppError,
  type CaptureResult,
  Effect,
  type EnvMap,
  Option,
  Schema,
  ScriptError,
  closeSync,
  currentEnv,
  currentProcess,
  decodeJson,
  ensureDir,
  jsonOrText,
  openSync,
  readFileText,
  request,
  runAsyncCapture,
  runMain,
  spawn,
  verifySha256,
  withTempDir,
  writeErrLine,
  writeFileSync,
  writeLine,
} from "./lib/runtime.ts"

export const ENGINE_SHA = "9bf4bbf2103451abc21985bc897e47c9145901b469034ecdd1332dd7ba7ab9cf"
const FIXTURE = join(import.meta.dir, "../../crates/norn-api/tests/fixtures/hosted_fork.json")
export const CELL = "org_demo/dev"
const QUERY = "orgId=org_demo&environmentId=dev"
const DEFINITIONS = "/v1/cell/definitions:"
const SIGN_INS = "/v1/cell/sign-ins:"
const CLOCK = "/v1/cell/clock:advance"
const PERSONAL = "/v1/cell/personal:"
const ISSUER = "hosted-forks"
const AUDIENCE = "norn-cell"

const Actors = Schema.Struct({
  actors: Schema.Array(Schema.Struct({
    actor_id: Schema.String,
    key: Schema.String,
    forked_from: Schema.optional(Schema.NullOr(Schema.String)),
  })),
})
const Copied = Schema.Struct({ actor: Schema.Struct({ actor_id: Schema.String }) })
const Home = Schema.Struct({
  standing: Schema.String,
  certified: Schema.Boolean,
  adopted: Schema.Boolean,
  commits: Schema.NullOr(Schema.Finite),
  paper: Schema.NullOr(Schema.Struct({ signature: Schema.String })),
})
const Fork = Schema.Struct({
  world: Schema.String,
  stage: Schema.String,
  forkActorId: Schema.NullOr(Schema.String),
})
const ForkText = Schema.fromJsonString(Fork)
const ForksText = Schema.fromJsonString(Schema.Array(Fork))
const Asked = Schema.Struct({ fork: Fork })
export const Plan = Schema.Struct({ baseVersion: Schema.Finite })
const Order = Schema.Struct({
  values: Schema.Struct({ status: Schema.optional(Schema.String), note: Schema.optional(Schema.String) }),
})
const Refusal = Schema.Struct({ code: Schema.String })
const ActionRefusal = Schema.Struct({ refusal: Refusal })
const Head = Schema.Struct({ seq: Schema.Finite, hash: Schema.String, commits: Schema.Finite })
const Change = Schema.Struct({
  operation: Schema.String,
  decision: Schema.String,
  rule: Schema.String,
  approvedBy: Schema.NullOr(Schema.String),
  terms: Schema.NullOr(Schema.Struct({
    reviewedInputsDigest: Schema.String,
    diffDigest: Schema.String,
    expectedMainHead: Head,
    frozenForkHead: Schema.NullOr(Head),
  })),
})
const Clock = Schema.Struct({ nowMs: Schema.Finite, done: Schema.Boolean, ran: Schema.Finite, notRun: Schema.Finite })
const Stored = Schema.Struct({ rows: Schema.Array(Schema.Struct({ action: Schema.String })) })
const Ledger = Schema.Struct({ rows: Schema.Array(Schema.Struct({ record: Schema.String })) })

export interface Answer {
  readonly status: number
  readonly body: unknown
}
export interface Child {
  kill(signal: "SIGKILL"): boolean
}
export interface Lab {
  readonly dir: string
  readonly bin: string
  readonly engine: string
  readonly children: Set<Child>
  readonly signIn: ReturnType<typeof issuer>
}

export const refused = (message: string) => new ScriptError({ message })
export const shaped = <A, E>(decoded: Effect.Effect<A, E>): Effect.Effect<A, ScriptError> =>
  Effect.mapError(decoded, cause => refused(String(cause)))
export const world = () => randomBytes(16).toString("hex")
export const codeOf = ({ body }: Answer) =>
  Schema.is(ActionRefusal)(body) ? body.refusal.code : Schema.is(Refusal)(body) ? body.code : ""
const MAIN = "org_demo\\/dev"
const keyOf = (fork: string) => `${MAIN}/fork/${fork}`
const median = (values: readonly number[]) => values.toSorted((a, b) => a - b)[Math.floor(values.length / 2)] ?? 0

function sealed(parts: readonly string[]): Buffer {
  return Buffer.concat(parts.flatMap(part => {
    const bytes = Buffer.from(part)
    const size = Buffer.alloc(8)
    size.writeBigUInt64BE(BigInt(bytes.length))
    return [size, bytes]
  }))
}

export function start(lab: Lab, name: string, file: string, env: EnvMap, words: readonly string[] = []): Effect.Effect<Child> {
  return Effect.sync(() => {
    const log = openSync(join(lab.dir, `${name}.log`), "a")
    const child = spawn(file, [...words], { env, stdio: ["ignore", log, log] })
    closeSync(log)
    lab.children.add(child)
    child.on("exit", () => lab.children.delete(child))
    return child
  })
}

export function until<A>(
  what: string,
  ask: Effect.Effect<A | undefined | false, AppError>,
  seconds = 30,
): Effect.Effect<A, ScriptError> {
  return Effect.gen(function* () {
    const end = Date.now() + seconds * 1000
    let last = "no answer"
    while (Date.now() < end) {
      const seen = yield* Effect.match(ask, {
        onFailure: error => {
          last = String(error)
          return undefined
        },
        onSuccess: value => value,
      })
      if (seen) return seen
      yield* Effect.sleep(200)
    }
    return yield* Effect.fail(refused(`FAILED waiting for ${what}: ${last}`))
  })
}

function call(base: string, path: string, init: RequestInit = {}): Effect.Effect<Answer, ScriptError> {
  return Effect.gen(function* () {
    const answered = yield* request(`${base}${path}`, { ...init, signal: AbortSignal.timeout(20_000) })
    const text = yield* Effect.tryPromise(() => answered.text())
    return { status: answered.status, body: jsonOrText(text) }
  }).pipe(Effect.mapError(cause => refused(`${base}${path}: ${String(cause)}`)))
}

function secrets() {
  const seed = randomBytes(32)
  return {
    admin: world(),
    token: world(),
    seed: seed.toString("base64"),
    signer: createPrivateKey({
      key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), seed]),
      format: "der",
      type: "pkcs8",
    }),
  }
}

export function issuer(ahead = () => 0) {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519")
  const kid = "hosted-forks"
  const keys = [{ ...publicKey.export({ format: "jwk" }), alg: "EdDSA", use: "sig", kid }]
  const packed = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url")
  const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => Response.json({ keys }) })
  const bearer = (who: string, role: string, held: string) => {
    const iat = Math.floor((Date.now() + ahead()) / 1000)
    const norn = { kind: "user", org: "org_demo", env: "dev", role, amr: "password", domainRoles: [held] }
    const claims = { iss: ISSUER, aud: AUDIENCE, sub: who, iat, exp: iat + 240, norn }
    const text = `${packed({ alg: "EdDSA", kid })}.${packed(claims)}`
    return `Bearer ${text}.${sign(null, Buffer.from(text), privateKey).toString("base64url")}`
  }
  return { url: `http://127.0.0.1:${server.port}/keys`, bearer, close: () => server.stop(true) }
}

export function desk(lab: Lab) {
  const port = 26_000 + Math.floor(Math.random() * 3000)
  const api = `http://127.0.0.1:${port}`
  const web = `http://127.0.0.1:${port + 1000}`
  const { admin, token, seed, signer } = secrets()
  const { signIn } = lab
  const settings = join(lab.dir, "homes.json")
  const watching = join(lab.dir, "watching.json")
  const homesBin = join(lab.bin, "norn-homes")
  let checks = 0

  const signsAs = (deployment: string, signingKey: string) => Effect.sync(() => {
    const setting = { endpoint: api, namespace: "default", token: admin, deployment, signingKey }
    writeFileSync(settings, JSON.stringify(setting), { mode: 0o600 })
    writeFileSync(watching, JSON.stringify({ ...setting, askAgainMs: 3000 }), { mode: 0o600 })
  })
  const prepare = Effect.gen(function* () {
    yield* signsAs("conformance", seed)
    for (const name of ["logs", "objects"]) yield* ensureDir(join(lab.dir, name))
  })
  const engineEnv: EnvMap = {
    PATH: currentEnv().PATH,
    HOME: lab.dir,
    RIVET__AUTH__ADMIN_TOKEN: admin,
    RIVET__GUARD__HOST: "127.0.0.1",
    RIVET__GUARD__PORT: `${port}`,
    RIVET__API_PEER__HOST: "127.0.0.1",
    RIVET__API_PEER__PORT: `${port + 1}`,
    RIVET__METRICS__HOST: "127.0.0.1",
    RIVET__METRICS__PORT: `${port + 10}`,
    RIVET__STORAGE__LOG_DIRECTORY: join(lab.dir, "logs"),
    RIVET__OBJECT_STORAGE__PRIMARY__FILE_SYSTEM__PATH: join(lab.dir, "objects"),
    RIVET__STORAGE__BALANCING__ENABLED: "false",
    RIVET__STORAGE__AUTO_PROVISION_PARTITIONS: "1",
    RIVET__STORAGE__LOG_SHARD__MAX_DISK_BYTES: "4294967296",
    RIVET__STORAGE__COLD_STORE__DISK_CACHE_BYTES: "0",
    RIVET__STORAGE__WRITE_TO_COLD_AFTER_MS: "5000",
    RIVET__STORAGE__STOP_TIMEOUT_MS: "6000",
    RIVET__STORAGE__STOP_TEARDOWN_MS: "2000",
    RIVET__PEGBOARD__NODE_LOST_THRESHOLD: "7000",
  }
  const runnerEnv = (key: string): EnvMap => ({
    ...currentEnv(),
    RIVET_ENDPOINT: api,
    RIVET_TOKEN: admin,
    RIVET_NAMESPACE: "default",
    NORN_HOME_DEPLOYMENT: "conformance",
    NORN_LISTEN: web.slice(7),
    NORN_JWKS_URL: signIn.url,
    NORN_JWT_ISSUER: ISSUER,
    NORN_HOME_KEYS: key,
    NORN_HOME_ENFORCED: "true",
    _RIVET_TEST_INSPECTOR_TOKEN: token,
  })

  const ok = (what: string, held: boolean, shown?: unknown): Effect.Effect<void, ScriptError> =>
    Effect.suspend(() => {
      if (!held) return Effect.fail(refused(`FAILED ${what}: ${JSON.stringify(shown)}`))
      checks += 1
      return writeLine(`ok: ${what}`)
    })
  const bounded = (ran: Effect.Effect<CaptureResult, ScriptError>, seconds: number) =>
    Effect.flatMap(Effect.timeoutOption(ran, seconds * 1000), Option.match({
      onNone: () => Effect.fail(refused(`a program ran longer than ${seconds} s`)),
      onSome: result => Effect.succeed(result),
    }))
  const homes = (...words: readonly string[]) => bounded(runAsyncCapture([homesBin, settings, ...words]), 120)
  const told = (...words: readonly string[]) =>
    Effect.flatMap(homes(...words), ran => ran.exitCode === 0
      ? Effect.succeed(ran.stdout.trim())
      : Effect.fail(refused(`FAILED norn-homes ${words.join(" ")}: ${ran.stdout}${ran.stderr}`)))
  const toldFork = (...words: readonly string[]) =>
    Effect.flatMap(told(...words), text => shaped(Schema.decodeUnknownEffect(ForkText)(text)))
  const list = Effect.flatMap(told("list", CELL), text => shaped(Schema.decodeUnknownEffect(ForksText)(text)))

  const rivet = (method: string, path: string, body?: unknown) =>
    call(api, `${path}${path.includes("?") ? "&" : "?"}namespace=default`, {
      method,
      headers: { "x-rivet-token": admin, "content-type": "application/json" },
      body: body ? JSON.stringify(body) : null,
    })
  const actors = Effect.gen(function* () {
    const listed = yield* rivet("GET", "/actors?name=cell&limit=100")
    return (yield* shaped(Schema.decodeUnknownEffect(Actors)(listed.body))).actors
  })
  const copy = (source: string, key: string) =>
    Effect.gen(function* () {
      const copied = yield* rivet("POST", `/actors/${source}/fork`, { key })
      return (yield* shaped(Schema.decodeUnknownEffect(Copied)(copied.body))).actor.actor_id
    })
  const person = (who = "operator-1", role = "member", held = "clerk") => ({
    authorization: signIn.bearer(who, role, held),
    "content-type": "application/json",
  })
  const roleFor = (path: string) => [DEFINITIONS, SIGN_INS, CLOCK, PERSONAL].some(held => path.startsWith(held)) ? "admin" : "member"
  const main = (path: string, body?: unknown) =>
    call(web, `${path}?${QUERY}`, {
      method: body ? "POST" : "GET",
      headers: person("operator-1", roleFor(path)),
      body: body ? JSON.stringify(body) : null,
    })
  const as = (who: string, path: string, body: unknown) =>
    call(web, `${path}?${QUERY}`, {
      method: "POST", headers: person(who, roleFor(path)), body: JSON.stringify(body),
    })
  const within = (fork: string, path: string, body?: unknown, visiting = false, who = "operator-1") =>
    call(web, `${path}?${QUERY}`, {
      method: body ? "POST" : "GET",
      headers: {
        ...(visiting ? person("visitor-1", "viewer", "visitor") : person(who, roleFor(path))),
        "x-norn-world": fork,
      },
      body: body ? JSON.stringify(body) : null,
    })
  const act = (action: string, order: string, input: unknown = {}) =>
    main(`/v2/actions/bench.${action}`, { ids: { order }, input, idempotencyKey: `${action}-${order}` })
  const order = (name: string) =>
    Effect.gen(function* () {
      const seen = yield* main(`/v1/objects/bench.Order/${name}`)
      if (seen.status !== 200) return yield* Effect.fail(refused(JSON.stringify(seen)))
      return (yield* shaped(Schema.decodeUnknownEffect(Order)(seen.body))).values
    })
  const inside = (actor: string, path: string, init: RequestInit = {}) =>
    call(api, `/gateway/${actor}@${admin}/request${path}`, init)
  const probe = (actor: string) =>
    Effect.gen(function* () {
      const answered = yield* inside(actor, "/_norn/home")
      if (answered.status !== 200) return yield* Effect.fail(refused(JSON.stringify(answered)))
      return yield* shaped(Schema.decodeUnknownEffect(Home)(answered.body))
    })
  const stored = (actor: string, table: string) =>
    Effect.gen(function* () {
      const answered = yield* inside(actor, `/inspector/database/rows?table=${table}`, {
        headers: { authorization: `Bearer ${token}` },
      })
      if (answered.status !== 200) return yield* Effect.fail(refused(JSON.stringify(answered)))
      return answered.body
    })
  const wakes = (actor: string) =>
    Effect.gen(function* () {
      const { rows } = yield* shaped(Schema.decodeUnknownEffect(Stored)(yield* stored(actor, "_rivet_schedule_events")))
      return rows.filter(row => row.action === "norn.wake").length
    })
  const handedWork = (actor: string) =>
    Effect.gen(function* () {
      const { rows } = yield* shaped(Schema.decodeUnknownEffect(Ledger)(yield* stored(actor, "_norn_outbox_record")))
      const counted = (kind: string) => rows.filter(row => row.record.includes(`"${kind}"`)).length
      return { asked: counted("requested"), fenced: counted("restoreFenced") }
    })
  const standsAs = (actor: string, standing: string) =>
    Effect.map(probe(actor), seen => seen.standing === standing && seen)
  const requested = (source: string, fork: string) => {
    const asked = {
      deployment: "conformance",
      namespace: "default",
      sourceActorId: source,
      world: fork,
      step: "request",
      creator: "operator-1",
      forkActorId: null,
      keepUntilMs: null,
    }
    const message = sealed([
      "norn.fork/1", asked.deployment, asked.namespace, source, fork, asked.step, asked.creator, "", "",
    ])
    return inside(source, "/_norn/forks", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ ...asked, signature: sign(null, message, signer).toString("base64") }),
    })
  }
  const runnerBin = join(lab.bin, "norn-cell-rivet")
  return {
    web, person, settings, watching, homesBin, seed, signsAs, prepare, engineEnv, runnerEnv, ok, homes, told, toldFork, list,
    rivet, actors, copy, main, as, within, act, order, inside, probe, wakes, handedWork, standsAs, requested,
    runner: (env: EnvMap) => start(lab, "runner", runnerBin, env),
    refusedRunner: (env: EnvMap) => bounded(runAsyncCapture([runnerBin], { env }), 10),
    passed: () => checks,
  }
}
export type Desk = ReturnType<typeof desk>

const gone = (d: Desk, actor: string) => Effect.map(d.actors, all => !all.some(one => one.actor_id === actor))

function refusesUnclearEnforcement(d: Desk, env: EnvMap): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const { NORN_HOME_DEPLOYMENT: _name, NORN_HOME_KEYS: _keys, ...unnamed } = env
    for (const [what, given] of [
      ["without keys", unnamed],
      ["with an unclear switch", { ...env, NORN_HOME_ENFORCED: "yes" }],
    ] as const) {
      const ran = yield* d.refusedRunner(given)
      const held = ran.exitCode > 0 && ran.stderr.includes("NORN_HOME_ENFORCED")
      yield* d.ok(`a runner told to enforce ${what} does not start`, held, ran)
    }
  })
}

function opensMain(d: Desk): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    yield* until("the runner", Effect.map(call(d.web, "/readyz"), seen => seen.status === 200))
    const early = yield* d.main("/v1/objects/bench.Order/o1")
    yield* d.ok("a cell without a certificate serves nobody", early.status === 503, early)
    const hidden = [yield* d.main("/_norn/home"), yield* d.main("/_norn/forks")]
    yield* d.ok("an outsider cannot reach the host's paths", hidden.every(seen => seen.status === 404), hidden)
    const waits = yield* d.told("fence-work", "operator-1", "--apply")
    yield* d.ok("a cell without a certificate takes a fence", waits.includes(`fenced: ${MAIN}: 0`), waits)
    yield* d.ok("the sweep certifies the cell", (yield* d.told("sweep")).includes("certified: org_demo"))
    yield* d.ok("a second sweep finds nothing to do", (yield* d.told("sweep")) === "")
    const artifacts = decodeJson(yield* readFileText(FIXTURE))
    const plan = yield* d.main("/v1/cell/definitions:plan", { artifacts })
    const { baseVersion } = yield* shaped(Schema.decodeUnknownEffect(Plan)(plan.body))
    const applied = yield* d.main("/v1/cell/definitions:apply", { artifacts, expectedVersion: baseVersion })
    yield* d.ok("the definitions are installed", applied.status === 200, { plan, applied })
    for (const order of ["o1", "o2"]) {
      const opened = yield* d.act("open", order, { note: order })
      yield* d.ok(`order ${order} is saved`, opened.status === 200, opened)
    }
    const waiting = yield* d.act("wait", "o1")
    yield* d.ok("a timer is set in main", waiting.status === 200, waiting)
    return Date.now() + 20_000
  })
}

interface Pair {
  readonly source: string
  readonly fork: string
  readonly name: string
}

interface Made {
  readonly source: string
  readonly first: string
  readonly actor: string
  readonly atFork: number
}

function forksOnce(d: Desk): Effect.Effect<Made, AppError> {
  return Effect.gen(function* () {
    const source = (yield* d.actors).find(actor => !actor.forked_from)?.actor_id ?? ""
    const atFork = (yield* d.probe(source)).commits ?? 0
    const before = yield* d.wakes(source)
    const first = world()
    const made = yield* d.toldFork("fork", CELL, first, "operator-1")
    const actor = made.forkActorId ?? ""
    const held = { before, after: yield* d.wakes(source), fork: yield* d.wakes(actor) }
    yield* d.ok("main holds its wake and both backups when it is forked", before === 3 && held.after === 3, held)
    yield* d.ok("the fork holds no wake", held.fork === 0, held)
    yield* d.ok("a fork becomes ready", made.stage === "ready" && actor !== "", made)
    const again = yield* d.toldFork("fork", CELL, first, "operator-1")
    yield* d.ok("asking again returns the same fork", again.forkActorId === actor, again)
    const seen = yield* d.probe(actor)
    const atHead = seen.standing === "preview" && seen.commits === atFork
    yield* d.ok("the fork stands as a preview at main's head", atHead, seen)
    const stranger = yield* d.within(first, "/v1/objects/bench.Order/o1", undefined, true)
    yield* d.ok("a person main refuses cannot enter the fork", stranger.status === 403, stranger)
    return { source, first, actor, atFork }
  })
}

function setsStraysAside(d: Desk, { source, first }: Made): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const wild = world()
    const copied = yield* d.copy(source, keyOf(wild))
    const stray = yield* until("the stray copy", d.standsAs(copied, "refused"))
    yield* d.ok("a copy main never asked for is set aside", !stray.adopted && !stray.certified, stray)
    const twin = yield* d.copy(source, "org_other\\/dev")
    const other = yield* until("the twin", d.probe(twin))
    yield* d.ok("a copy under another organisation's key is refused", other.standing === "refused", other)
    const taken = yield* d.rivet("POST", `/actors/${source}/fork`, { key: keyOf(first) })
    const { code } = yield* shaped(Schema.decodeUnknownEffect(Refusal)(taken.body))
    yield* d.ok("one key never holds two forks", taken.status >= 400 && code === "duplicate_key", taken)
    const reported = yield* d.told("sweep")
    yield* d.ok("the sweep reports the stray copy", reported.includes(wild), reported)
    const named = reported.includes("nobody asked for: org_other")
    yield* d.ok("the sweep reports the copy under another key", named, reported)
  })
}

function forksMany(d: Desk) {
  return Effect.gen(function* () {
    const times: number[] = []
    const many: (typeof Fork.Type)[] = []
    for (let n = 0; n < 7; n += 1) {
      const begun = performance.now()
      many.push(yield* d.toldFork("fork", CELL, world(), "operator-1"))
      times.push(performance.now() - begun)
    }
    yield* d.ok("seven more forks are ready", many.every(fork => fork.stage === "ready"), many)
    return { many, times }
  })
}

function worksInside(d: Desk, fork: string, other: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const path = "/v1/objects/bench.Order"
    const seen = yield* d.within(fork, `${path}/o2`)
    yield* d.ok("a person with access in main reads the fork", seen.status === 200, seen)
    const saved = yield* d.within(fork, "/v2/actions/bench.open", {
      ids: { order: "f1" }, input: { note: "only here" }, idempotencyKey: "open-f1",
    })
    yield* d.ok("they save an order in the fork", saved.status === 200, saved)
    const kept = yield* d.within(fork, `${path}/f1`)
    yield* d.ok("the fork shows the saved order", kept.status === 200, kept)
    const listed = yield* d.within(fork, path)
    const whole = listed.status === 200 && JSON.stringify(listed.body).includes("only here")
    yield* d.ok("the fork lists it", whole, listed)
    const home = [yield* d.main(`${path}/f1`), yield* d.within(other, `${path}/f1`)]
    yield* d.ok("main and another fork do not have it", home.every(one => one.status !== 200), home)
    const stranger = yield* d.within(fork, `${path}/f1`, undefined, true)
    yield* d.ok("a person without access in main cannot read it", stranger.status === 403, stranger)
    const nobody = world()
    const unknown = yield* d.within(nobody, `${path}/o2`)
    yield* d.ok("a fork nobody made cannot be entered", unknown.status >= 400, unknown)
    const made = (yield* d.actors).some(actor => actor.key === keyOf(nobody))
    yield* d.ok("asking for it makes no actor", !made)
    const unclear = yield* d.within("main", `${path}/o2`)
    yield* d.ok("an unclear fork name is refused", unclear.status === 400, unclear)
    const asked = yield* d.within(fork, "/v2/cell/fork-access", {})
    yield* d.ok("an outsider cannot ask main's own question", asked.status === 404, asked)
  })
}

function opened(text: string): readonly unknown[] {
  const Policy = Schema.Struct({ artifactId: Schema.Literal("bench.desk.policy") })
  const wider = text.replaceAll('"roles":["clerk"]', '"roles":["clerk","visitor"]')
    .replaceAll('"anyOf":["clerk"]', '"anyOf":["clerk","visitor"]')
  const all = decodeJson(wider)
  return Array.isArray(all) ? all.filter(one => Schema.is(Policy)(one)) : []
}

const clockOf = (d: Desk, fork: string, toMs?: number) =>
  Effect.gen(function* () {
    const told = yield* d.within(fork, CLOCK, toMs === undefined ? {} : { toMs })
    if (told.status !== 200) return yield* Effect.fail(refused(JSON.stringify(told)))
    return yield* shaped(Schema.decodeUnknownEffect(Clock)(told.body))
  })

const statusIn = (d: Desk, fork: string, name: string) =>
  Effect.gen(function* () {
    const seen = yield* d.within(fork, `/v1/objects/bench.Order/${name}`)
    return (yield* shaped(Schema.decodeUnknownEffect(Order)(seen.body))).values.status
  })

function movesTime(d: Desk, fork: string, actor: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const begun = yield* clockOf(d, fork)
    yield* Effect.sleep(1500)
    const later = yield* clockOf(d, fork)
    yield* d.ok("a fork's time stands still by itself", later.nowMs === begun.nowMs && later.done, { begun, later })
    const waiting = yield* d.within(fork, "/v2/actions/bench.wait", {
      ids: { order: "o2" }, input: {}, idempotencyKey: "wait-fork-o2",
    })
    yield* d.ok("a timer is set in the fork", waiting.status === 200, waiting)
    const half = yield* clockOf(d, fork, begun.nowMs + 10_000)
    const early = yield* statusIn(d, fork, "o2")
    yield* d.ok("it does not run before it is due", half.done && early !== "expired", { half, early })
    const target = begun.nowMs + 86_400_000
    const end = yield* until("the fork's next day", Effect.map(clockOf(d, fork, target), seen => seen.done && seen))
    const after = yield* statusIn(d, fork, "o2")
    yield* d.ok("a fork moved a day ahead runs it", end.nowMs === target && after === "expired", { end, after })
    const back = yield* d.within(fork, CLOCK, { toMs: begun.nowMs })
    yield* d.ok("a fork's time never goes back", back.status === 409, back)
    const home = yield* d.order("o2")
    yield* d.ok("main's record is as it was", home.status !== "expired", home)
    const held = yield* d.wakes(actor)
    yield* d.ok("a fork whose time moved holds no wake", held === 0, held)
    const mine = yield* d.main(CLOCK, { toMs: target })
    yield* d.ok("main's own time cannot be moved", mine.status === 409, mine)
    const stranger = yield* d.within(fork, CLOCK, {}, true)
    yield* d.ok("a person main refuses cannot read a fork's time", stranger.status === 403, stranger)
    return target
  })
}

function rebases(d: Desk, old: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const artifacts = opened(yield* readFileText(FIXTURE))
    const plan = { artifacts }
    for (const who of ["operator-2", "operator-3"]) {
      const known = yield* d.as(who, `${DEFINITIONS}plan`, plan)
      yield* d.ok(`${who} is known to main`, known.status === 200, known)
    }
    const planned = yield* d.within(old, `${DEFINITIONS}plan`, plan, false, "operator-2")
    const { baseVersion } = yield* shaped(Schema.decodeUnknownEffect(Plan)(planned.body))
    const change = { artifacts, expectedVersion: baseVersion }
    const tested = yield* d.within(old, `${DEFINITIONS}apply`, change, false, "operator-2")
    yield* d.ok("operator-2 changes definitions in a fork", tested.status === 200, tested)
    const only = yield* d.within(old, "/v2/actions/bench.open", {
      ids: { order: "old-only" }, input: { note: "old" }, idempotencyKey: "open-old-only",
    })
    yield* d.ok("the old fork has a record of its own", only.status === 200, only)
    const moved = yield* d.act("open", "o3", { note: "o3" })
    yield* d.ok("main moves on", moved.status === 200, moved)

    const next = world()
    yield* d.toldFork("fork", CELL, next, "operator-1")
    const ask = { from: old }
    const itself = yield* d.within(next, `${DEFINITIONS}rebase`, { from: next })
    yield* d.ok("a fork takes nothing from itself", codeOf(itself) === "fork.not_rebased", itself)
    const [taken, crossed] = yield* Effect.all([
      d.within(next, `${DEFINITIONS}rebase`, ask),
      d.within(old, `${DEFINITIONS}rebase`, { from: next }),
    ], { concurrency: 2 })
    yield* d.ok("a newer fork takes over the tested definitions", taken.status === 200, taken)
    yield* d.ok("two forks that ask each other at once both answer", codeOf(crossed) === "fork.not_rebased", crossed)
    const fresh = yield* d.within(next, "/v1/objects/bench.Order/o3")
    yield* d.ok("the newer fork has main's newer record", fresh.status === 200, fresh)
    const stayed = yield* d.within(next, "/v1/objects/bench.Order/old-only")
    yield* d.ok("the old fork's own record stays behind", stayed.status === 404, stayed)
    yield* d.toldFork("discard", CELL, old)
    const again = yield* d.within(next, `${DEFINITIONS}rebase`, ask)
    yield* d.ok("asking again after the old fork is gone returns the same answer",
      JSON.stringify(again) === JSON.stringify(taken), { taken, again })
    const another = yield* d.within(next, `${DEFINITIONS}rebase`, { from: world() })
    yield* d.ok("a fork takes definitions over once", codeOf(another) === "fork.rebased_from_another", another)

    const asked = yield* d.main(`${DEFINITIONS}propose`, { operation: "rebased-1", world: next })
    yield* d.ok("the newer fork's definitions are proposed to main", asked.status === 200, asked)
    const { terms } = yield* shaped(Schema.decodeUnknownEffect(Change)(asked.body))
    const approval = { operation: "rebased-1", terms }
    const own = yield* d.as("operator-2", `${DEFINITIONS}approve`, approval)
    yield* d.ok("their author in the old fork cannot approve them", own.status === 409, own)
    const yes = yield* d.as("operator-3", `${DEFINITIONS}approve`, approval)
    yield* d.ok("a third person can", yes.status === 200, yes)
    const dropped = yield* d.main(`${DEFINITIONS}abort`, { operation: "rebased-1" })
    yield* d.ok("the proposal is withdrawn", dropped.status === 200, dropped)
  })
}

function approvesAgain(d: Desk, [fork = "", other = ""]: readonly string[], terms: unknown): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const approval = { operation: "promote-1", terms }
    const ended = yield* d.main(`${SIGN_INS}end`, { person: "user:operator-2", reason: "lost laptop" })
    yield* d.ok("main ends the approver's sign-ins", ended.status === 200, ended)
    const inside = yield* call(d.web, `/v1/objects/bench.Order/o2?${QUERY}`, {
      headers: { ...d.person("operator-2"), "x-norn-world": fork },
    })
    yield* d.ok("a sign-in ended in main opens no fork", inside.status === 401, inside)
    const asked = yield* d.as("operator-2", `${DEFINITIONS}propose`, { operation: "ended", world: other })
    yield* d.ok("an ended sign-in proposes nothing", asked.status === 401, asked)
    const kept = yield* d.main(`${DEFINITIONS}change`, { operation: "ended" })
    yield* d.ok("its proposal is not kept", kept.status === 409, kept)
    const stale = yield* d.main(`${DEFINITIONS}apply`, { operation: "promote-1" })
    yield* d.ok("an approval from an ended sign-in installs nothing", stale.status === 409, stale)
    yield* Effect.sleep(32_000)
    const again = yield* d.as("operator-2", `${DEFINITIONS}approve`, approval)
    yield* d.ok("the approver signs in and approves again", again.status === 200, again)
  })
}

function promotes(d: Desk, forks: readonly string[]): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const [fork = "", other = ""] = forks
    const artifacts = opened(yield* readFileText(FIXTURE))
    const planned = yield* d.within(fork, `${DEFINITIONS}plan`, { artifacts })
    yield* d.ok("a change of definitions is planned in the fork", planned.status === 200, planned)
    const { baseVersion } = yield* shaped(Schema.decodeUnknownEffect(Plan)(planned.body))
    const tested = yield* d.within(fork, `${DEFINITIONS}apply`, { artifacts, expectedVersion: baseVersion })
    yield* d.ok("changed definitions are installed in the fork", tested.status === 200, { planned, tested })
    const held = yield* d.within(fork, "/v1/definitions")
    const before = yield* d.main("/v1/definitions")
    const apart = JSON.stringify(held.body) !== JSON.stringify(before.body)
    yield* d.ok("main does not have them", apart, { held, before })

    const visiting = yield* d.within(fork, "/v1/objects/bench.Order/o2", undefined, true)
    yield* d.ok("wider rules in the fork do not open main's records", visiting.status === 403, visiting)

    const known = yield* d.as("operator-2", `${DEFINITIONS}plan`, { artifacts })
    yield* d.ok("a second person may change definitions", known.status === 200, known)
    const alone = yield* d.main(`${DEFINITIONS}apply`, { artifacts, expectedVersion: baseVersion })
    yield* d.ok("one person alone may no longer change main", alone.status === 409, alone)

    const ask = { operation: "promote-1", world: fork }
    const asked = yield* d.main(`${DEFINITIONS}propose`, ask)
    yield* d.ok("a fork's definitions are proposed to main", asked.status === 200, asked)
    const change = yield* shaped(Schema.decodeUnknownEffect(Change)(asked.body))
    const again = yield* d.main(`${DEFINITIONS}propose`, ask)
    const same = yield* shaped(Schema.decodeUnknownEffect(Change)(again.body))
    yield* d.ok("proposing again keeps the same terms", JSON.stringify(same.terms) === JSON.stringify(change.terms), again)
    const late = yield* d.within(fork, "/v2/actions/bench.open", {
      ids: { order: "late" }, input: { note: "late" }, idempotencyKey: "open-late",
    })
    yield* d.ok("the fork takes no writes while main decides", late.status === 409, late)
    const read = yield* d.within(fork, "/v1/objects/bench.Order/o2")
    yield* d.ok("it can still be read", read.status === 200, read)

    const early = yield* d.main(`${DEFINITIONS}apply`, { operation: "promote-1" })
    yield* d.ok("nothing is installed without an approval", early.status === 409, early)
    const own = yield* d.main(`${DEFINITIONS}approve`, { operation: "promote-1", terms: change.terms })
    yield* d.ok("the proposer cannot approve", own.status === 409, own)
    const wrong = { ...change.terms, diffDigest: "0".repeat(64) }
    const other2 = yield* d.as("operator-2", `${DEFINITIONS}approve`, { operation: "promote-1", terms: wrong })
    yield* d.ok("an approval of something else is refused", other2.status === 409, other2)
    const yes = yield* d.as("operator-2", `${DEFINITIONS}approve`, { operation: "promote-1", terms: change.terms })
    yield* d.ok("the second person approves", yes.status === 200, yes)
    yield* approvesAgain(d, forks, change.terms)
    const landed = yield* d.main(`${DEFINITIONS}apply`, { operation: "promote-1" })
    yield* d.ok("the approved definitions are installed in main", landed.status === 200, landed)
    const replayed = yield* d.main(`${DEFINITIONS}apply`, { operation: "promote-1" })
    const exact = JSON.stringify(replayed) === JSON.stringify(landed)
    yield* d.ok("asking again returns the same answer", exact, { landed, replayed })
    const invited = yield* call(d.web, `/v1/objects/bench.Order/o2?${QUERY}`, {
      headers: d.person("visitor-1", "viewer", "visitor"),
    })
    yield* d.ok("the promoted rule now holds in main", invited.status === 200, invited)
    const order = yield* d.main("/v1/objects/bench.Order/f1")
    yield* d.ok("no record of the fork came with them", order.status !== 200, order)

    const behind = yield* d.main(`${DEFINITIONS}propose`, { operation: "promote-2", world: other })
    yield* d.ok("a fork without changes has nothing to promote", behind.status === 409, behind)
    const dropped = yield* d.main(`${DEFINITIONS}abort`, { operation: "promote-2" })
    yield* d.ok("a proposal can be withdrawn", dropped.status === 200, dropped)
    const free = yield* d.within(other, "/v2/actions/bench.open", {
      ids: { order: "f2" }, input: { note: "f2" }, idempotencyKey: "open-f2",
    })
    yield* d.ok("its fork takes writes again", free.status === 200, free)
  })
}

function finishesCutOffForks(d: Desk, lab: Lab, source: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const broken: string[] = []
    for (const delay of [15, 40, 80, 130]) {
      const next = world()
      broken.push(next)
      const asking = yield* start(lab, "asking", d.homesBin, currentEnv(), [
        d.settings, "fork", CELL, next, "operator-1",
      ])
      yield* Effect.sleep(delay)
      asking.kill("SIGKILL")
    }
    yield* Effect.sleep(300)
    yield* d.told("sweep")
    const listed = yield* d.list
    const half = listed.filter(fork => !["ready", "discarded"].includes(fork.stage))
    yield* d.ok("forks cut off half way are finished by the sweep", half.length === 0, half)
    const recorded = broken.filter(name => listed.some(fork => fork.world === name)).length
    yield* writeLine(`cut-off forks that main had recorded: ${recorded} of ${broken.length}`)

    const watch = yield* start(lab, "watch", d.homesBin, currentEnv(), [d.watching, "watch"])
    yield* Effect.sleep(8000)
    const left = world()
    const asked = yield* d.requested(source, left)
    const { fork } = yield* shaped(Schema.decodeUnknownEffect(Asked)(asked.body))
    const recordedOnly = asked.status === 200 && fork.stage === "requested"
    yield* d.ok("main records a request whose client then dies", recordedOnly, asked)
    const finished = yield* until("the abandoned request", Effect.map(d.list, all =>
      all.find(one => one.world === left && one.stage === "ready")))
    yield* d.ok("the running watch finishes it", finished.forkActorId !== null, finished)
    watch.kill("SIGKILL")
  })
}

function timersStayHome(d: Desk, { actor, atFork }: Made, due: number): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    yield* Effect.sleep(Math.max(0, due - Date.now()))
    const fired = yield* until("main's timer", Effect.map(d.order("o1"), seen => seen.status === "expired" && seen))
    yield* d.ok("main's timer fires", fired.status === "expired")
    yield* Effect.sleep(4000)
    const quiet = yield* d.probe(actor)
    yield* d.ok("the same timer never fires in the fork", quiet.commits === atFork, quiet)
    const left = yield* d.wakes(actor)
    yield* d.ok("the fork still holds no wake", left === 0, left)
  })
}

export function restarts(d: Desk, running: Child, env: EnvMap): Effect.Effect<Child> {
  return Effect.gen(function* () {
    running.kill("SIGKILL")
    yield* Effect.sleep(500)
    return yield* d.runner(env)
  })
}

function discards(d: Desk, { source, first, actor }: Made): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const ended = yield* d.toldFork("discard", CELL, first)
    yield* d.ok("a fork can be discarded", ended.stage === "discarded", ended)
    yield* d.ok("its actor is gone", yield* gone(d, actor))
    const closed = yield* d.within(first, "/v1/objects/bench.Order/o2")
    yield* d.ok("a discarded fork cannot be entered", closed.status >= 400, closed)
    const again = yield* d.toldFork("discard", CELL, first)
    yield* d.ok("discarding again changes nothing", again.stage === "discarded")
    const back = yield* d.homes("fork", CELL, first, "operator-1")
    yield* d.ok("a discarded fork cannot come back", back.exitCode !== 0)
    const late = yield* d.rivet("POST", `/actors/${source}/fork`, { key: keyOf(first) })
    yield* d.ok("a copy that lands after its discard is made", late.status === 200, late)
    yield* d.told("sweep")
    const left = (yield* d.actors).some(one => one.key === keyOf(first))
    yield* d.ok("the sweep removes the late copy", !left)
    const brief = world()
    yield* d.told("fork", CELL, brief, "operator-1", `${Date.now() + 1500}`)
    yield* Effect.sleep(1600)
    yield* d.told("sweep")
    const expired = (yield* d.list).find(fork => fork.world === brief)
    yield* d.ok("a fork past its keeping time is discarded", expired?.stage === "discarded", expired)
  })
}

function needsEnforcement(d: Desk, source: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    yield* until("main without enforcement", d.order("o2"), 60)
    const loose = world()
    const refusal = yield* d.homes("fork", CELL, loose, "operator-1")
    const told = refusal.exitCode !== 0 && refusal.stderr.includes("NORN_HOME_ENFORCED")
    yield* d.ok("no fork is made while certificates are optional", told, refusal)
    const direct = yield* d.requested(source, loose)
    yield* d.ok("main itself refuses such a request", direct.status === 403, direct)
    yield* d.ok("nothing was recorded", !(yield* d.list).some(fork => fork.world === loose))
  })
}

function changesKey(d: Desk, running: Child, env: EnvMap, { source, fork, name }: Pair) {
  return Effect.gen(function* () {
    const next = randomBytes(32).toString("base64")
    yield* d.signsAs("conformance", next)
    const key = yield* d.told("key")
    const both = yield* restarts(d, running, { ...env, NORN_HOME_KEYS: `${key},${env.NORN_HOME_KEYS}` })
    yield* until("main with two keys", d.standsAs(source, "main"), 60)
    const signed = (yield* d.told("sweep")).split("\n").filter(line => line.startsWith("certified: "))
    const everyone = signed.some(line => line.endsWith(MAIN)) && signed.some(line => line.includes(`#${name}`))
    yield* d.ok("the sweep signs main and its forks again with the new key", everyone, signed)
    const quiet = yield* d.told("sweep")
    yield* d.ok("the next sweep has nothing left to sign", !quiet.includes("certified: "), quiet)
    yield* d.signsAs("conformance", d.seed)
    const before = yield* d.probe(source)
    const stale = yield* d.homes("sweep")
    const after = yield* d.probe(source)
    const kept = after.certified && after.paper?.signature === before.paper?.signature
    yield* d.ok("a sweep with the old key fails and changes nothing", stale.exitCode !== 0 && kept, stale)
    yield* d.signsAs("conformance", next)
    const alone = { ...env, NORN_HOME_KEYS: key }
    const last = yield* restarts(d, both, alone)
    yield* until("main with the new key alone", d.standsAs(source, "main"), 60)
    yield* until("the fork with the new key alone", d.standsAs(fork, "preview"), 60)
    yield* d.ok("nothing is locked out when the old key is dropped", true)
    return { running: last, env: alone, next }
  })
}

function changesName(d: Desk, keyed: Child, old: EnvMap, next: string, { source, fork, name }: Pair) {
  return Effect.gen(function* () {
    yield* d.act("open", "o9", { note: "o9" })
    const waiting = yield* d.act("wait", "o9")
    yield* d.ok("a timer waits while the engine is renamed", waiting.status === 200, waiting)
    yield* d.signsAs("restored", next)
    const env = { ...old, NORN_HOME_DEPLOYMENT: "restored" }
    const renamed = yield* restarts(d, keyed, env)
    yield* until("main under another name", d.standsAs(source, "refused"), 60)
    const swept = yield* d.homes("sweep")
    const still = yield* d.probe(source)
    yield* d.ok("no sweep takes over a cell of another engine", swept.exitCode !== 0 && !still.certified, still)
    const wrong = yield* d.homes("rehome", "elsewhere", "--apply")
    yield* d.ok("a wrong old name moves nothing", wrong.exitCode !== 0 && !(yield* d.probe(source)).certified, wrong)
    const plan = yield* d.told("rehome", "conformance")
    const listed = plan.includes(`would rehome: ${MAIN}`) && plan.includes(keyOf(name))
    yield* d.ok("rehome first only lists", listed && !(yield* d.probe(source)).certified, plan)
    const open = yield* d.handedWork(source)
    yield* d.ok("work is open before rehome", open.asked > 0 && open.fenced === 0, open)
    const moved = yield* d.told("rehome", "conformance", "--apply")
    const shut = yield* d.handedWork(source)
    yield* d.ok("rehome fences all of it", shut.fenced === open.asked, shut)
    const copies = (yield* d.actors).filter(one => one.forked_from && !one.key.startsWith(`${MAIN}/fork/`))
    const held = yield* Effect.forEach(copies, one => d.probe(one.actor_id))
    const aside = held.length > 0 && held.every(one => !one.certified && one.standing === "refused")
    yield* d.ok("rehome leaves copies nobody asked for alone", aside && moved.includes("nobody asked for"), held)
    yield* d.ok("rehome moves main and its forks", moved.includes(`rehomed: ${MAIN}`) && moved.includes(keyOf(name)), moved)
    const fired = yield* until("the timer after rehome", Effect.map(d.order("o9"), seen => seen.status === "expired" && seen), 60)
    yield* d.ok("main's timer fires after rehome", fired.status === "expired", fired)
    const before = yield* d.probe(source)
    yield* Effect.sleep(4000)
    const after = yield* d.probe(source)
    yield* d.ok("it fires once", after.commits === before.commits, { before, after })
    const again = yield* d.told("rehome", "conformance", "--apply")
    yield* d.ok("rehome again changes nothing", !again.includes("rehomed: ") && again.includes("already certified: "), again)
    const first = yield* d.told("fence-work", "operator-1")
    yield* d.ok("fencing work first only lists", first.includes(`would fence: ${MAIN}`), first)
    const fenced = yield* d.told("fence-work", "operator-1", "--apply")
    const twice = yield* d.handedWork(source)
    const stored = fenced.includes(`fenced: ${MAIN}: ${open.asked}`) && twice.fenced === shut.fenced + open.asked
    yield* d.ok("an operator fences the open work of a running cell", stored, { fenced, twice })
    const last = yield* restarts(d, renamed, env)
    yield* until("main after rehome and a crash", d.standsAs(source, "main"), 60)
    yield* until("the fork after rehome and a crash", d.standsAs(fork, "preview"), 60)
    yield* d.ok("a crash after rehome changes nothing", true)
    return { running: last, env }
  })
}

function scenario(lab: Lab): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const d = desk(lab)
    yield* d.prepare
    yield* start(lab, "engine", lab.engine, d.engineEnv)
    yield* until("the engine", Effect.map(d.rivet("GET", "/actors?name=cell"), seen => seen.status === 200))
    const env = d.runnerEnv(yield* d.told("key"))
    yield* refusesUnclearEnforcement(d, env)
    let running = yield* d.runner(env)
    const due = yield* opensMain(d)
    const made = yield* forksOnce(d)
    yield* setsStraysAside(d, made)
    const { many, times } = yield* forksMany(d)
    yield* worksInside(d, many[1]?.world ?? "", many[2]?.world ?? "")
    const ahead = many[4]?.world ?? ""
    const target = yield* movesTime(d, ahead, many[4]?.forkActorId ?? "")
    yield* rebases(d, many[3]?.world ?? "")
    yield* promotes(d, [many[1]?.world ?? "", many[2]?.world ?? ""])
    yield* finishesCutOffForks(d, lab, made.source)
    yield* timersStayHome(d, made, due)

    running = yield* restarts(d, running, env)
    const back = yield* until("the fork after a crash", d.standsAs(made.actor, "preview"), 60)
    yield* d.ok("a fork survives a killed runner unchanged", back.commits === made.atFork, back)
    const kept = yield* until("main after a crash", d.order("o2"), 60)
    yield* d.ok("main survives a killed runner", kept.note === "o2", kept)
    const clock = yield* until("the moved fork after a crash", clockOf(d, ahead), 60)
    yield* d.ok("a fork keeps its time across a crash", clock.nowMs === target && clock.done, clock)
    yield* discards(d, made)

    running = yield* restarts(d, running, { ...env, NORN_HOME_ENFORCED: "false" })
    yield* needsEnforcement(d, made.source)

    const child = many[0]?.forkActorId ?? ""
    const name = many[0]?.world ?? ""
    running = yield* restarts(d, running, env)
    const pair = { source: made.source, fork: child, name }
    const keyed = yield* changesKey(d, running, env, pair)
    const renamed = yield* changesName(d, keyed.running, keyed.env, keyed.next, pair)
    yield* d.rivet("DELETE", `/actors/${made.source}`)
    yield* until("main's removal", gone(d, made.source))
    yield* restarts(d, renamed.running, renamed.env)
    const orphan = yield* until("the fork of a removed main", d.standsAs(child, "preview"), 60)
    const whole = (orphan.commits ?? 0) >= made.atFork
    yield* d.ok("a fork stays whole after its source is removed", whole, orphan)
    const stranded = yield* d.told("sweep")
    const named = stranded.includes("source is gone") && stranded.includes(name)
    yield* d.ok("the sweep reports a fork whose source is gone", named, stranded)
    yield* d.told("discard", CELL, name)
    yield* d.ok("such a fork can still be discarded", yield* gone(d, child))

    const slowest = Math.max(...times).toFixed(0)
    yield* writeLine(
      `fork to ready, whole command: median ${median(times).toFixed(0)} ms, slowest ${slowest} ms, 7 forks, small cell`,
    )
    yield* writeLine(`${d.passed()} checks passed`)
  })
}

export const showLogs = (dir: string) =>
  Effect.gen(function* () {
    for (const name of ["runner", "engine"]) {
      const log = yield* Effect.orElseSucceed(readFileText(join(dir, `${name}.log`)), () => "no log")
      yield* writeErrLine(`--- ${name}\n${log.split("\n").slice(-40).join("\n")}`)
    }
  })

function runHostedForks(): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const [engine, bin] = currentProcess().argv.slice(2)
    if (!engine || !bin) {
      return yield* Effect.fail(refused("usage: bun scripts/ci/hosted-forks.ts RIVET_ENGINE BIN_DIR"))
    }
    yield* verifySha256(engine, ENGINE_SHA)
    yield* withTempDir("hosted-forks-", dir => {
      const lab: Lab = {
        dir, bin: resolve(bin), engine: resolve(engine), children: new Set(), signIn: issuer(),
      }
      const stop = Effect.sync(() => {
        for (const child of lab.children) child.kill("SIGKILL")
        void lab.signIn.close()
      }).pipe(Effect.andThen(Effect.sleep(300)))
      return scenario(lab).pipe(Effect.tapError(() => showLogs(dir)), Effect.ensuring(stop))
    })
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runHostedForks()))
}
