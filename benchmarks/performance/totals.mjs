import { strict as assert } from "node:assert"
import { randomBytes } from "node:crypto"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { Database } from "bun:sqlite"
import { tmpdir } from "node:os"
import { resolve } from "node:path"

const exe = resolve(process.argv[2])
const seed = Number(process.argv[3] ?? 1)
const rounds = Number(process.argv[4] ?? 400)
const query = "?orgId=org_demo&environmentId=dev"
const LABELS = ["a", "b", "c"]
const TEXT = LABELS.reduce((type, label) => `marking("desk.${label}", ${type})`, "T.text({ maxBytes: 32 })")
const TYPES = ["Note", "Ticket", "Sealed"]
const READERS = Array.from({ length: 1 << LABELS.length }, (_, bits) => ({
  actor: "reader-" + bits,
  roles: ["member", "clerk", ...LABELS.filter((_, at) => bits & (1 << at)).map((label) => "sees_" + label)],
}))
let state = seed >>> 0
const random = (below) => {
  state = (Math.imul(state, 1664525) + 1013904223) >>> 0
  return Math.floor((state / 4294967296) * below)
}
const pick = (values) => values[random(values.length)]

const source = (extra) => `import { Norn, T, marking } from "@norn/authoring/v2"
export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.staff" })
${LABELS.map((label) => `export const Secret_${label} = Norn.object(desk, { name: "Secret${label.toUpperCase()}", implements: ["commerce.Order"], markings: ["desk.${label}"], properties: {
  text: marking("desk.${label}", T.text({ maxBytes: 32 })) } })
export const keep_${label} = Norn.action(desk, { id: "keep_${label}", produces: { made: Secret_${label} }, decide: (_ctx) => ({ write: { made: { text: "${label}" } } }) })`).join("\n")}
export const Note = Norn.object(desk, { name: "Note", implements: ["commerce.Order"], properties: { text: ${TEXT},${extra} } })
export const Ticket = Norn.object(desk, { name: "Ticket", implements: ["commerce.Order"], consumption: "affine", properties: { text: ${TEXT} } })
export const Sealed = Norn.object(desk, { name: "Sealed", implements: ["commerce.Order"], markings: ["desk.b"], properties: { text: ${TEXT} } })
${TYPES.map((type) => `export const add_${type.toLowerCase()} = Norn.action(desk, { id: "add_${type.toLowerCase()}", produces: { made: ${type} }, input: { text: ${type}.properties.text },
  decide: (ctx) => ({ write: { made: { text: ctx.input.text } } }) })
${LABELS.map((label) => `export const copy_${label}_${type.toLowerCase()} = Norn.action(desk, { id: "copy_${label}_${type.toLowerCase()}", pins: { secret: Secret_${label} }, produces: { made: ${type} },
  decide: (ctx) => ({ write: { made: { text: ctx.secret.text } } }) })`).join("\n")}`).join("\n")}
export const change = Norn.action(desk, { id: "change", pins: { note: Note }, input: { text: Note.properties.text },
  decide: (ctx) => ({ write: { note: { text: ctx.input.text } } }) })
${LABELS.map((label) => `export const mark_${label} = Norn.action(desk, { id: "mark_${label}", pins: { note: Note, secret: Secret_${label} },
  decide: (ctx) => ({ write: { note: { text: ctx.secret.text } } }) })`).join("\n")}
export const use = Norn.action(desk, { id: "use", consumes: { ticket: Ticket }, produces: { made: Note },
  decide: (_ctx) => ({ write: { made: { text: "used" } } }) })
export const staff = Norn.access(desk, { id: "staff", roles: ["clerk"], reveal: { ${LABELS.map((label) => `sees_${label}: ["desk.${label}"]`).join(", ")} },
  grants: { clerk: [${LABELS.map((label) => "keep_" + label).join(", ")}, change, use, ${LABELS.map((label) => "mark_" + label).join(", ")}, ${TYPES.flatMap((type) => ["add_" + type.toLowerCase(), ...LABELS.map((label) => `copy_${label}_${type.toLowerCase()}`)]).join(", ")}] } })
`

const secret = randomBytes(32).toString("hex")
const scratch = mkdtempSync(resolve(tmpdir(), "norn-totals-"))
const promoted = { actor: "promoted", roles: READERS[0].roles }
let running
async function boot(extra) {
  writeFileSync(scratch + "/token", secret, { mode: 0o600 })
  writeFileSync(scratch + "/desk.ts", source(extra))
  const child = Bun.spawn(
    [exe, "serve", "--org", "org_demo", "--env", "dev", "--source", scratch + "/desk.ts", "--data-dir", scratch,
      "--token-file", scratch + "/token", "--bind", "127.0.0.1:0", "--no-cache"],
    { stdout: Bun.file(scratch + "/said"), stderr: "pipe" },
  )
  const reader = child.stderr.getReader()
  const said = { text: "" }
  let base
  while (!base) {
    const { done, value } = await reader.read()
    if (done) throw new Error("No listener: " + readFileSync(scratch + "/said", "utf8").slice(0, 3000) + said.text.slice(-3000))
    said.text += new TextDecoder().decode(value)
    base = said.text.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1]
  }
  void (async () => {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) return
      said.text += new TextDecoder().decode(value)
    }
  })()
  running = { child, base, said }
}
async function stop(signal) {
  running.child.kill(signal)
  await running.child.exited
  assert.ok(!running.said.text.includes("CELL-KEPT-COUNT"), running.said.text.slice(-2000))
}
async function ask(reader, path, body) {
  const headers = { "x-norn-dev-token": secret, "x-norn-actor": reader.actor, "x-norn-roles": reader.roles.join(","), "content-type": "application/json" }
  for (;;) {
    const response = await fetch(running.base + path, { headers, method: body ? "POST" : "GET", body: body && JSON.stringify(body) })
    const text = await response.text()
    if (response.status === 409 && text.includes("object.snapshot_moved")) continue
    return { status: response.status, value: JSON.parse(text) }
  }
}

async function settled() {
  for (let turn = 0; turn < 100; turn++) {
    const answer = await ask(READERS.at(-1), "/v1/objects/desk.Note" + query + "&limit=1&totalPending=true")
    if (!answer.value.totalPending) return
    await Bun.sleep(100)
  }
  throw new Error("the count did not finish")
}

async function check(at) {
  const found = {}
  for (const type of TYPES) {
    for (const reader of [...READERS, promoted]) {
      const path = "/v1/objects/desk." + type + query + "&limit=7"
      const quick = await ask(reader, path + "&totalPending=true")
      assert.equal(quick.status, 200, JSON.stringify(quick.value))
      let first = await ask(reader, path)
      assert.equal(first.status, 200, JSON.stringify(first.value))
      if (first.value.total.approximate) {
        done.lowerBounds++
        assert.equal(first.value.total.count, 256)
        const early = first
        await settled()
        first = await ask(reader, path)
        assert.equal(first.status, 200, JSON.stringify(first.value))
        assert.ok(first.value.total.count >= 256)
        assert.deepEqual(first.value.records, early.value.records)
      }
      if (quick.value.totalPending) {
        done.pending++
        assert.equal(quick.value.total ?? null, null)
        assert.ok(!("quarantineCount" in quick.value))
        assert.deepEqual(quick.value.records, first.value.records)
      } else assert.deepEqual(quick.value, first.value)
      const ids = first.value.records.map((record) => record.id)
      let next = first.value.next
      while (next) {
        const page = await ask(reader, path + "&after=" + encodeURIComponent(next))
        assert.equal(page.status, 200, JSON.stringify(page.value))
        ids.push(...page.value.records.map((record) => record.id))
        next = page.value.next
      }
      assert.equal(new Set(ids).size, ids.length)
      assert.deepEqual(first.value.total, { count: ids.length, approximate: false }, `${type} for ${reader.actor} at step ${at} of seed ${seed}`)
      ;(found[type] ??= []).push(ids.length)
    }
  }
  return found
}

function saved(change) {
  const store = new Database(scratch + "/cell.db")
  try {
    const rows = store.query(`SELECT "key", "value" FROM "_norn_meta" WHERE "key" LIKE 'count:%'`).all()
    if (change && rows.length) {
      const row = pick(rows)
      if (random(2)) store.run(`DELETE FROM "_norn_meta" WHERE "key" = ?`, [row.key])
      else store.run(`UPDATE "_norn_meta" SET "value" = replace("value", '1', '2') WHERE "key" = ?`, [row.key])
    }
    return rows.length
  } finally {
    store.close()
  }
}

const done = { seed, rounds, writes: 0, refused: 0, checks: 0, restarts: 0, kills: 0, damaged: 0, changes: 0, repeated: 0, grants: 0, cut: 0, pending: 0, lowerBounds: 0, savedCounts: 0 }
try {
  await boot("")
  const everyone = READERS.at(-1)
  const made = { Note: [], Ticket: [], Sealed: [] }
  let serial = 0
  let extra = ""
  const id = () => "r" + String(serial++).padStart(6, "0")
  const act = async (name, body) => {
    const answer = await ask(everyone, "/v2/actions/desk." + name + query, { input: {}, ...body, idempotencyKey: name + "-" + serial })
    const ok = answer.status === 200 && answer.value.ok === true
    done[ok ? "writes" : "refused"]++
    done.lastRefusal = ok ? done.lastRefusal : { name, value: answer.value }
    return ok
  }
  for (const label of LABELS) assert.ok(await act("keep_" + label, { ids: { made: "secret-" + label } }), JSON.stringify(done.lastRefusal))
  const send = (key) => ask(everyone, "/v2/actions/desk.add_note" + query, { ids: { made: key }, input: { text: "plain" }, idempotencyKey: "cut-" + key })
  const cut = async () => {
    const keys = [id(), id()]
    const sent = keys.map((key) => send(key).catch(() => undefined))
    await Bun.sleep(random(6))
    await stop("SIGKILL")
    await Promise.all(sent)
    await boot(extra)
    await check("the kill")
    for (const key of keys) {
      const again = await send(key)
      assert.ok(again.status === 200 && again.value.ok === true, JSON.stringify(again.value))
      made.Note.push(key)
    }
    done.cut++
  }
  let last
  for (let at = 0; at < rounds; at++) {
    const step = random(100)
    if (step < 55) {
      const type = pick(TYPES)
      const made_id = id()
      const label = pick([undefined, ...LABELS])
      const ok = label
        ? await act(`copy_${label}_${type.toLowerCase()}`, { ids: { made: made_id, secret: "secret-" + label } })
        : await act("add_" + type.toLowerCase(), { ids: { made: made_id }, input: { text: "plain" } })
      if (ok) made[type].push(made_id)
    } else if (step < 70 && made.Note.length) {
      const label = pick(LABELS)
      await act("mark_" + label, { ids: { note: pick(made.Note), secret: "secret-" + label } })
    } else if (step < 78 && made.Note.length) {
      await act("change", { ids: { note: pick(made.Note) }, input: { text: "changed" } })
    } else if (step < 92 && made.Ticket.length) {
      const note = id()
      if (await act("use", { ids: { ticket: pick(made.Ticket), made: note } })) made.Note.push(note)
    } else if (step < 93 && made.Note.length) {
      const key = made.Note.at(-1)
      if (key.startsWith("r")) {
        const body = { ids: { note: key }, input: { text: "again" }, idempotencyKey: "again-" + at }
        const answers = []
        for (let turn = 0; turn < 2; turn++) answers.push(await ask(everyone, "/v2/actions/desk.change" + query, body))
        assert.equal(answers[0].value.ok, answers[1].value.ok)
        done.repeated++
      }
    } else if (step < 95) {
      promoted.roles = pick(READERS).roles
      done.grants++
    } else if (step < 96) {
      await cut()
    } else if (step < 98) {
      const kill = random(2)
      await stop(kill ? "SIGKILL" : "SIGTERM")
      done[kill ? "kills" : "restarts"]++
      done.savedCounts = Math.max(done.savedCounts, saved(false))
      if (random(3) === 0) {
        saved(true)
        done.damaged++
      }
      await boot(extra)
    } else if (step === 99 && done.changes < 3) {
      await stop("SIGTERM")
      extra += ` memo${done.changes++}: T.option(T.text({ maxBytes: 8 })),`
      await boot(extra)
    }
    if (random(2)) await settled()
    if (at % 5 === 0 || step >= 92) {
      last = await check(at)
      done.checks++
    }
  }
  await stop("SIGTERM")
  console.log(JSON.stringify({ schema: "norn.totals/1", evidence: "sampled", ...done, last }))
} finally {
  if (running && running.child.exitCode === null) running.child.kill("SIGKILL")
  rmSync(scratch, { recursive: true, force: true })
}
