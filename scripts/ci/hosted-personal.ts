import { join, resolve } from "node:path"
import { cpSync, readFileSync, readdirSync, rmSync } from "node:fs"
import {
  type AppError,
  Effect,
  type EnvMap,
  Schema,
  currentEnv,
  currentProcess,
  decodeJson,
  ensureDir,
  jsonOrText,
  readFileText,
  request,
  runAsyncCapture,
  runMain,
  verifySha256,
  withTempDir,
  writeFileSync,
  writeLine,
} from "./lib/runtime.ts"
import {
  CELL,
  type Child,
  type Desk,
  ENGINE_SHA,
  type Lab,
  Plan,
  codeOf,
  desk,
  issuer,
  refused,
  restarts,
  shaped,
  showLogs,
  start,
  until,
  world,
} from "./hosted-forks.ts"

const BAO_SHA = "5c89a3f9548bcde54f33f2c55b7eb378814d100c63a7ce8f332ba9330f9ec04a"
const FIXTURE = join(import.meta.dir, "../../crates/norn-api/tests/fixtures/hosted_person.json")
const LATER = `
#define _GNU_SOURCE
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>
int clock_gettime(clockid_t id, struct timespec *at) {
  int failed = syscall(SYS_clock_gettime, id, at);
  if (!failed && (id == CLOCK_REALTIME || id == CLOCK_REALTIME_COARSE)) at->tv_sec += AHEAD;
  return failed;
}
int gettimeofday(struct timeval *at, void *zone) {
  struct timespec now;
  int failed = clock_gettime(CLOCK_REALTIME, &now);
  if (!failed) { at->tv_sec = now.tv_sec; at->tv_usec = now.tv_nsec / 1000; }
  return failed;
}
time_t time(time_t *at) {
  struct timespec now;
  clock_gettime(CLOCK_REALTIME, &now);
  if (at) *at = now.tv_sec;
  return now.tv_sec;
}
`
const PEOPLE = "/v1/objects/care.Person"
const DAY = 86_400_000
const CROWD = Array.from({ length: 70 }, (_one, at) => `p${at}`)
const PERSONAL = "/v1/cell/personal:"
const POLICY = [
  `path "transit/keys/*" { capabilities = ["create", "update", "read", "delete"] }`,
  `path "transit/datakey/plaintext/*" { capabilities = ["update"] }`,
  `path "transit/decrypt/*" { capabilities = ["update"] }`,
].join("\n")

const Artifacts = Schema.Array(Schema.Record(Schema.String, Schema.Unknown))
const Started = Schema.Struct({ keys_base64: Schema.Array(Schema.String), root_token: Schema.String })
const Token = Schema.Struct({ auth: Schema.Struct({ client_token: Schema.String }) })
const Keys = Schema.Struct({ data: Schema.Struct({ keys: Schema.Array(Schema.String) }) })
const Person = Schema.Struct({ values: Schema.Struct({ note: Schema.String, story: Schema.Unknown }) })
const State = Schema.Struct({ state: Schema.String, recoverableUntilMs: Schema.NullOr(Schema.Number) })

interface Bao {
  readonly env: EnvMap
  readonly run: Effect.Effect<Child, AppError>
  readonly stop: (child: Child) => Effect.Effect<void>
  readonly names: Effect.Effect<readonly string[], AppError>
  readonly loses: (name: string) => Effect.Effect<void, AppError>
  readonly data: string
}

function openBao(lab: Lab, file: string): Effect.Effect<{ readonly bao: Bao; readonly running: Child }, AppError> {
  return Effect.gen(function* () {
    const port = 21_000 + Math.floor(Math.random() * 3000)
    const address = `http://127.0.0.1:${port}`
    const data = join(lab.dir, "bao")
    const config = join(lab.dir, "bao.hcl")
    const tokenFile = join(lab.dir, "bao.token")
    yield* ensureDir(data)
    writeFileSync(config, [
      `storage "raft" {\n  path = "${data}"\n  node_id = "one"\n}`,
      `listener "tcp" {\n  address = "127.0.0.1:${port}"\n  tls_disable = true\n}`,
      `api_addr = "${address}"`,
      `cluster_addr = "http://127.0.0.1:${port + 1}"`,
    ].join("\n"))
    const ask = (method: string, path: string, token: string, body?: unknown): Effect.Effect<unknown, AppError> =>
      Effect.gen(function* () {
        const answered = yield* request(`${address}/v1/${path}`, {
          method, headers: { "x-vault-token": token }, body: body ? JSON.stringify(body) : null,
          signal: AbortSignal.timeout(10_000),
        })
        const text = yield* Effect.tryPromise(() => answered.text())
        if (answered.status >= 300) return yield* Effect.fail(refused(`${path}: ${answered.status} ${text}`))
        return text === "" ? true : jsonOrText(text)
      }).pipe(Effect.mapError(cause => refused(`the key service: ${String(cause)}`)))
    const serve = start(lab, "bao", file, { PATH: currentEnv().PATH, HOME: lab.dir }, ["server", `-config=${config}`])
    const running = yield* serve
    const started = yield* until("the key service", ask("PUT", "sys/init", "", { secret_shares: 1, secret_threshold: 1 }))
    const { keys_base64: [key], root_token: root } = yield* shaped(Schema.decodeUnknownEffect(Started)(started))
    const unseal = until("the key service to open", ask("PUT", "sys/unseal", "", { key }))
    yield* unseal
    yield* until("the transit engine", ask("POST", "sys/mounts/transit", root, { type: "transit" }))
    yield* ask("PUT", "sys/policies/acl/norn", root, { policy: POLICY })
    const made = yield* ask("POST", "auth/token/create", root, { policies: ["norn"], ttl: "1h", no_parent: true })
    const token = yield* shaped(Schema.decodeUnknownEffect(Token)(made))
    writeFileSync(tokenFile, `${token.auth.client_token}\n`, { mode: 0o600 })
    const bao: Bao = {
      data,
      env: {
        NORN_OPENBAO_ADDR: address,
        NORN_OPENBAO_TOKEN_FILE: tokenFile,
        NORN_OPENBAO_BACKUPS_KEPT_DAYS: "1",
      },
      run: Effect.gen(function* () {
        const child = yield* serve
        yield* unseal
        yield* until("its keys", ask("GET", "transit/keys?list=true", root))
        return child
      }),
      stop: child => Effect.sync(() => void child.kill("SIGKILL")).pipe(Effect.andThen(Effect.sleep(500))),
      names: Effect.gen(function* () {
        const listed = yield* ask("GET", "transit/keys?list=true", root)
        return (yield* shaped(Schema.decodeUnknownEffect(Keys)(listed))).data.keys
      }),
      loses: name => ask("POST", `transit/keys/${name}/config`, root, { deletion_allowed: true }).pipe(
        Effect.andThen(ask("DELETE", `transit/keys/${name}`, root)),
        Effect.asVoid,
      ),
    }
    return { bao, running }
  })
}

const act = (d: Desk, action: string, person: string, input: unknown, key = world()) =>
  d.main(`/v2/actions/care.${action}`, { ids: { person }, input, idempotencyKey: key })

const person = (d: Desk, id: string): Effect.Effect<{ readonly note: string; readonly story: unknown }, AppError> =>
  Effect.gen(function* () {
    const seen = yield* d.main(`${PEOPLE}/${id}`)
    if (seen.status !== 200) return yield* Effect.fail(refused(JSON.stringify(seen)))
    return (yield* shaped(Schema.decodeUnknownEffect(Person)(seen.body))).values
  })

const shows = (word: string) => (story: unknown) =>
  typeof story === "object" && story !== null && "personal" in story && story.personal === word

const stands = (d: Desk, id: string) =>
  Effect.gen(function* () {
    const told = yield* d.main(`${PERSONAL}state`, { objectType: "care.Person", record: id })
    if (told.status !== 200) return yield* Effect.fail(refused(JSON.stringify(told)))
    return yield* shaped(Schema.decodeUnknownEffect(State)(told.body))
  })

function holding(dir: string, text: string): readonly string[] {
  const wanted = Buffer.from(text)
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile())
    .map(entry => join(entry.parentPath, entry.name))
    .filter(file => readFileSync(file).includes(wanted))
}

function opensMain(d: Desk): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    yield* until("the runner", Effect.map(d.main("/readyz"), seen => seen.status !== 502))
    yield* d.main(PEOPLE)
    yield* until("the certificate", Effect.map(d.told("sweep"), told => told.includes("certified: org_demo")))
    const artifacts = yield* shaped(Schema.decodeUnknownEffect(Artifacts)(decodeJson(yield* readFileText(FIXTURE))))
    const plan = yield* d.main("/v1/cell/definitions:plan", { artifacts })
    yield* d.ok("a type with personal text can be planned", plan.status === 200, plan)
    const { baseVersion } = yield* shaped(Schema.decodeUnknownEffect(Plan)(plan.body))
    const applied = yield* d.main("/v1/cell/definitions:apply", { artifacts, expectedVersion: baseVersion })
    yield* d.ok("a type with personal text is installed", applied.status === 200, { plan, applied })
    const plain = yield* act(d, "enroll", "z", { note: "no story" })
    yield* d.ok("a person without personal text is saved without a key service", plain.status === 200, plain)
    const told = yield* act(d, "enroll", "y", { note: "n", story: "never saved" })
    yield* d.ok("personal text is refused without a key service", codeOf(told) === "personal.not_here", told)
  })
}

interface Told {
  readonly stories: Readonly<Record<string, string>>
  readonly control: string
}

function saves(d: Desk, bao: Bao): Effect.Effect<Told, AppError> {
  return Effect.gen(function* () {
    const control = `control-${world()}`
    const stories = { a: `a "quoted" ${world()} é`, b: `b ${world()}`, c: `c ${world()}` }
    const key = world()
    const first = yield* act(d, "enroll", "a", { note: control, story: stories.a }, key)
    yield* d.ok("personal text is saved", first.status === 200, first)
    const again = yield* act(d, "enroll", "a", { note: control, story: stories.a }, key)
    yield* d.ok("the same call again returns the same receipt", JSON.stringify(again) === JSON.stringify(first), again)
    const other = yield* act(d, "enroll", "a", { note: control, story: "other text" }, key)
    yield* d.ok("the same call with other text is refused", other.status === 409, other)
    const bare = world()
    yield* act(d, "enroll", "b", { note: control }, bare)
    const added = yield* act(d, "enroll", "b", { note: control, story: stories.b }, bare)
    yield* d.ok("a call that had no text takes none later", added.status === 409, added)
    yield* d.ok("and that makes no key", (yield* bao.names).length === 2, yield* bao.names)
    yield* act(d, "enroll", "c", { note: control })
    const both = yield* Effect.all(
      [act(d, "rewrite", "b", { story: stories.b }), act(d, "rewrite", "b", { story: stories.b })],
      { concurrency: 2 },
    )
    yield* d.ok("two first texts at once leave one readable text", both.some(one => one.status === 200), both)
    const late = yield* act(d, "rewrite", "c", { story: stories.c })
    yield* d.ok("text is added later", late.status === 200, late)
    for (const [id, story] of Object.entries(stories)) {
      const seen = yield* person(d, id)
      yield* d.ok(`${id}'s own text is shown`, seen.story === story, seen)
    }
    const long = yield* act(d, "rewrite", "c", { story: "x".repeat(2_001) })
    yield* d.ok("text over its limit is refused", long.status === 400, long)
    for (const [what, path] of [["list", PEOPLE], ["view", "/v1/views/care.people"]] as const) {
      const page = yield* d.main(path)
      const text = JSON.stringify(page.body)
      const whole = Object.values(stories).every(story => text.includes(JSON.stringify(story).slice(1, -1)))
      yield* d.ok(`the ${what} shows everyone's text`, page.status === 200 && whole, page)
    }
    return { stories, control }
  })
}

function staysOut(d: Desk, lab: Lab, { stories, control }: Told): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const fork = world()
    const made = yield* d.toldFork("fork", CELL, fork, "operator-1")
    yield* d.ok("a fork is made", made.stage === "ready", made)
    const seen = yield* d.within(fork, `${PEOPLE}/a`)
    const text = JSON.stringify(seen.body)
    yield* d.ok("a fork withholds personal text", text.includes('"personal":"withheld"') && text.includes(control), seen)
    const saved = yield* d.within(fork, "/v2/actions/care.rewrite", {
      ids: { person: "a" }, input: { story: "in a fork" }, idempotencyKey: world(),
    })
    yield* d.ok("a fork takes no personal text", saved.status === 403, saved)
    yield* Effect.sleep(8000)
    yield* d.ok("the engine's files hold the plain note", holding(lab.dir, control).length > 0)
    for (const [id, story] of Object.entries(stories)) {
      const found = holding(lab.dir, story.split(" ").at(id === "a" ? 2 : 1) ?? "")
      yield* d.ok(`no file holds ${id}'s text`, found.length === 0, found)
    }
  })
}

function outage(d: Desk, bao: Bao, running: Child, told: Told): Effect.Effect<Child, AppError> {
  return Effect.gen(function* () {
    yield* bao.stop(running)
    const seen = yield* d.main(`${PEOPLE}/a`)
    yield* d.ok("without the key service nothing is called erased", codeOf(seen) === "personal.keys_unavailable", seen)
    const plain = yield* act(d, "annotate", "a", { note: told.control })
    yield* d.ok("other fields are still saved", plain.status === 200, plain)
    const next = yield* bao.run
    yield* d.ok("the text is back with the key service", (yield* person(d, "a")).story === told.stories.a)
    return next
  })
}

function copies(from: string, to: string): void {
  for (const entry of readdirSync(from, { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name.startsWith("bao") || entry.name === "cell-backup") continue
    rmSync(join(to, entry.name), { recursive: true, force: true })
    cpSync(join(from, entry.name), join(to, entry.name), { recursive: true })
  }
}

const engineOf = (d: Desk, lab: Lab) => Effect.gen(function* () {
  const engine = yield* start(lab, "engine", lab.engine, d.engineEnv)
  yield* until("the engine", Effect.map(d.rivet("GET", "/actors?name=cell"), seen => seen.status === 200))
  return engine
})

const erasesMany = (d: Desk, told: Told) => Effect.gen(function* () {
  const asked = yield* Effect.forEach(CROWD, id => Effect.gen(function* () {
    yield* act(d, "enroll", id, { note: told.control })
    return yield* d.main(`${PERSONAL}erase`, { objectType: "care.Person", record: id })
  }), { concurrency: 8 })
  yield* d.ok("records without personal text are erased at once", asked.every(one => one.status === 200), asked[0])
})

const allStand = (d: Desk, word: string, after = 0) =>
  until(`everyone to be ${word}`, Effect.flatMap(
    Effect.forEach(CROWD, id => stands(d, id), { concurrency: 8 }),
    all => {
      const other = all.find(one => one.state !== word || (one.recoverableUntilMs ?? 0) <= after)
      return other ? Effect.fail(refused(JSON.stringify(other))) : Effect.succeed(true)
    },
  ), 90).pipe(Effect.andThen(d.ok(`all ${CROWD.length} others are ${word} too`, true)))

function asksToErase(d: Desk, told: Told): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const named = { objectType: "care.Person", record: "a" }
    const soon = yield* d.main(`${PERSONAL}erase`, { ...named, waitDays: 1 })
    yield* d.ok("an erasure waits seven days or more", soon.status === 400, soon)
    const asked = yield* d.main(`${PERSONAL}erase`, named)
    yield* d.ok("an erasure is asked for", asked.status === 200, asked)
    yield* d.ok("the text is hidden at once", shows("suspended")((yield* person(d, "a")).story))
    const more = yield* act(d, "rewrite", "a", { story: "more" })
    yield* d.ok("no new text is taken", codeOf(more) === "personal.suspended", more)
    yield* d.as("operator-2", `${PERSONAL}state`, named)
    const alone = yield* d.main(`${PERSONAL}keep`, named)
    yield* d.ok("the person who asked cannot stop it alone", codeOf(alone) === "personal.same_person", alone)
    const kept = yield* d.as("operator-2", `${PERSONAL}keep`, named)
    yield* d.ok("another person stops it", kept.status === 200, kept)
    yield* d.ok("the text is shown again", (yield* person(d, "a")).story === told.stories.a)
    const again = yield* d.main(`${PERSONAL}erase`, named)
    yield* d.ok("it is asked for again", again.status === 200, again)
    const empty = yield* d.main(`${PERSONAL}erase`, { ...named, record: "nobody" })
    yield* d.ok("a record that does not exist is not erased", empty.status === 404, empty)
  })
}

interface Ended {
  readonly bao: Bao
  readonly before: number
  readonly told: Told
}

const ends = (d: Desk, { bao, before, told }: Ended, word: "destroyed" | "erased", after = 0) =>
  Effect.gen(function* () {
    let date = 0
    yield* until(`the text to be ${word}`, Effect.gen(function* () {
      yield* d.main(`${PEOPLE}/a`)
      const now = yield* stands(d, "a")
      date = now.recoverableUntilMs ?? 0
      return now.state === word && date > after && (yield* bao.names).length === before - 1
    }), 90)
    const seen = yield* person(d, "a")
    yield* d.ok(`the text is ${word} and the record stays`, shows(word)(seen.story) && seen.note === told.control, seen)
    for (const id of ["b", "c"] as const) {
      yield* d.ok(`${id}'s text is still shown`, (yield* person(d, id)).story === told.stories[id])
    }
    return date
  })

const laterBy = (lab: Lab, days: number) => Effect.gen(function* () {
  const source = join(lab.dir, "later.c")
  const library = join(lab.dir, `later-${days}.so`)
  writeFileSync(source, LATER)
  const built = yield* runAsyncCapture(["cc", "-shared", "-fPIC", "-O2", `-DAHEAD=${days * DAY / 1000}`, "-o", library, source])
  if (built.exitCode !== 0) return yield* Effect.fail(refused(built.stderr))
  return library
})

function scenario(lab: Lab, file: string, clock: { ahead: number }): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const d = desk(lab)
    yield* d.prepare
    let engine = yield* engineOf(d, lab)
    const env = d.runnerEnv(yield* d.told("key"))
    let running = yield* d.runner(env)
    yield* opensMain(d)
    const { bao, running: service } = yield* openBao(lab, file)
    const keyed = { ...env, ...bao.env }
    running = yield* restarts(d, running, keyed)
    yield* until("main with a key service", Effect.map(d.main(`${PEOPLE}/z`), seen => seen.status === 200), 60)
    const told = yield* saves(d, bao)
    yield* staysOut(d, lab, told)
    const open = yield* outage(d, bao, service, told)
    const cellBackup = join(lab.dir, "cell-backup")
    const stops = Effect.gen(function* () {
      running.kill("SIGKILL")
      engine.kill("SIGKILL")
      yield* Effect.sleep(10_000)
    })
    yield* stops
    yield* ensureDir(cellBackup)
    copies(lab.dir, cellBackup)
    engine = yield* engineOf(d, lab)
    running = yield* d.runner(keyed)
    yield* until("main after its backup", Effect.map(d.main(`${PEOPLE}/z`), seen => seen.status === 200), 60)
    yield* asksToErase(d, told)
    yield* erasesMany(d, told)
    const before = (yield* bao.names).length
    yield* bao.stop(open)
    const kept = join(lab.dir, "bao-backup")
    cpSync(bao.data, kept, { recursive: true })
    let again = yield* bao.run

    const wakes = (days: number) => Effect.gen(function* () {
      clock.ahead = days * DAY
      running = yield* restarts(d, running, { ...keyed, LD_PRELOAD: yield* laterBy(lab, days) })
      yield* until(`main ${days} days later`, Effect.map(d.main(`${PEOPLE}/z`), seen => seen.status === 200), 60)
    })
    const ended: Ended = { bao, before, told }
    yield* wakes(8)
    const first = yield* ends(d, ended, "destroyed")
    yield* allStand(d, "destroyed")
    yield* wakes(10)
    yield* ends(d, ended, "erased")
    yield* allStand(d, "erased")
    const asked = yield* d.main(`${PERSONAL}recheck`, {})
    yield* d.ok("a recheck is asked for", asked.status === 200, asked)
    const doubted = yield* person(d, "a")
    yield* d.ok("and nothing is called erased until it is done", !shows("erased")(doubted.story), doubted)
    const second = yield* ends(d, ended, "destroyed", first)
    yield* allStand(d, "destroyed", first)
    yield* Effect.sleep(5000)
    const late = yield* act(d, "rewrite", "a", { story: "after" })
    yield* d.ok("an erased person takes no text", codeOf(late) === "personal.destroyed", late)
    const edited = yield* act(d, "annotate", "a", { note: told.control })
    yield* d.ok("an erased person's other fields are still saved", edited.status === 200, edited)

    yield* bao.stop(again)
    rmSync(bao.data, { recursive: true })
    cpSync(kept, bao.data, { recursive: true })
    again = yield* bao.run
    yield* d.ok("a restored key service holds the key again", (yield* bao.names).length === before)
    yield* wakes(11)
    yield* ends(d, ended, "destroyed", second)
    yield* wakes(13)
    yield* ends(d, ended, "erased")

    yield* stops
    copies(cellBackup, lab.dir)
    engine = yield* engineOf(d, lab)
    yield* wakes(13)
    const named = { objectType: "care.Person", record: "a" }
    const older = yield* person(d, "a")
    yield* d.ok("a restored cell does not bring erased text back", shows("missing")(older.story), older)
    const repeated = yield* d.main(`${PERSONAL}erase`, named)
    yield* d.ok("the erasure is asked for again", repeated.status === 200, repeated)
    yield* wakes(21)
    yield* ends(d, ended, "destroyed")
    yield* Effect.forEach(yield* bao.names, bao.loses)
    const lost = yield* d.main(PEOPLE)
    const words = JSON.stringify(lost.body)
    yield* d.ok(
      "a lost key shows as missing and the list still answers",
      lost.status === 200 && words.split('"personal":"missing"').length === 3 && words.includes('"personal":"destroyed"'),
      lost,
    )
    yield* writeLine(`${d.passed()} checks passed`)
  })
}

function runHostedPersonal(): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const [engine, bin, bao] = currentProcess().argv.slice(2)
    if (!engine || !bin || !bao) {
      return yield* Effect.fail(refused("usage: bun scripts/ci/hosted-personal.ts RIVET_ENGINE BIN_DIR BAO"))
    }
    yield* verifySha256(engine, ENGINE_SHA)
    yield* verifySha256(bao, BAO_SHA)
    const clock = { ahead: 0 }
    yield* withTempDir("hosted-personal-", dir => {
      const lab: Lab = {
        dir, bin: resolve(bin), engine: resolve(engine), children: new Set(), signIn: issuer(() => clock.ahead),
      }
      const stop = Effect.sync(() => {
        for (const child of lab.children) child.kill("SIGKILL")
        void lab.signIn.close()
      }).pipe(Effect.andThen(Effect.sleep(300)))
      return scenario(lab, resolve(bao), clock).pipe(Effect.tapError(() => showLogs(dir)), Effect.ensuring(stop))
    })
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runHostedPersonal()))
}
