import assert from "node:assert/strict"
import { objectSearch, type SearchAuthority } from "./adapter/object-search.ts"
import { cell } from "./cell.ts"
import { scope } from "./inbox.ts"
import { journey } from "./journey.ts"

await cell(async (...args) => {
  const app = await journey(args)
  const [, , connection] = args
  try {
    const before = app.queue("mine")
    for (const text of ["tim", "PTO", "vacaton", "إجازة"]) {
      const match = await app.search("mine", text, "", "")
      const choice = match.rows.find((row) => row.kind === "value" && row.title === "Time off")
      assert(choice)
      const selected = await app.search("mine", "", choice.id, "")
      assert.equal(selected.insert, "Time off")
      await assert.rejects(app.search("ops", "", choice.id, ""))
    }
    for (const text of ["Password reset", "نسيت كلمة السر"]) {
      const match = await app.search("mine", text, "", "")
      const choice = match.rows.find((row) => row.kind === "value" && row.title === "Sign-in help")
      assert(choice)
      assert.equal((await app.search("mine", "", choice.id, "")).insert, choice.title)
    }
    const calendar = await app.search("mine", "Calendar", "", "")
    assert(calendar.rows.some((row) => row.kind === "type" && row.title === "Calendar"))
    assert.deepEqual(app.queue("mine"), before)
    const submit = () => app.change("request", "mine", "2026-12-21", "Time off 2026-12-21 to 2026-12-23")
    const receipt = (await app.detail(await submit())).receipt
    assert(receipt)
    assert.equal((await app.detail(await submit())).receipt, receipt)

    let reads = 0
    let failure = 0
    let redact = false
    let candidate: { object_type: string; object_id: string; version: number } | undefined
    const subject: SearchAuthority = {
      ...scope,
      actor: "requester_1",
      grants: "requester",
      session: crypto.randomUUID(),
      async send(path, init) {
        if (path.startsWith("/v2/search/query?")) {
          assert.equal(JSON.parse(String(init.body)).query.include_snippets, false)
          return candidate
            ? Response.json({ hits: [{ ...candidate, snippet: "undisclosed" }] })
            : new Response(null, { status: 404 })
        }
        const record = path.startsWith("/v1/objects/")
        if (record) reads++
        if (record && failure) return new Response(null, { status: failure })
        const headers = new Headers(init.headers)
        headers.set("authorization", connection.bearer("requester"))
        const response = await fetch(connection.baseUrl + path, { ...init, headers })
        if (!response.ok || !path.startsWith("/v1/objects/requests.Request")) return response
        const data = await response.json()
        for (const row of data.records ?? [data]) {
          candidate ??= { object_type: row.objectType, object_id: row.id, version: row.version }
          if (redact) {
            row.masked = { kind: "redacted" }
            row.withheldProperties = ["start", "end"]
          }
        }
        return Response.json(data)
      },
    }
    const finder = () => objectSearch(async () => ({ ...subject }))
    const native = finder()
    const first = await native("PTO")
    assert.equal(first.index, "missing")
    assert(reads > 0 && reads <= 8)
    assert(first.rows.some((row) => row.title === "Time off" && row.kind === "value"))
    const record = first.rows.find((row) => row.kind === "record")
    assert(record && candidate)
    const detail = await native("", record.id)
    assert(detail.fields.some((field) => field.value === "2026-12-21"))
    const indexed = finder()
    const ranked = await indexed("PTO")
    assert.equal(ranked.index, "ranked")
    assert(!JSON.stringify(ranked).includes("undisclosed"))
    assert(!(await indexed("undisclosed")).rows.length)
    candidate.version++
    assert.equal((await indexed("PTO")).index, "empty")
    candidate.version--
    redact = true
    const withheld = await indexed("PTO")
    assert(!withheld.rows.some((row) => row.kind === "record" || row.title === "Time off"))
    await assert.rejects(native("", record.id))
    redact = false
    failure = 503
    assert.equal((await native("PTO")).state, "partial")
    failure = 403
    const denied = await native("PTO")
    assert.equal(denied.state, "denied")
    assert.deepEqual(denied.rows, [])
    await assert.rejects(native("", record.id))
    failure = 0
    for (const key of ["session", "org", "tenant", "environment", "actor", "grants"] as const) {
      const original = subject[key]
      subject[key] = "changed"
      await assert.rejects(native("", record.id))
      subject[key] = original
    }
    assert.equal((await native("", record.id)).kind, "record")
    assert.equal(app.queue("mine").length, before.length + 1)
    console.log("Signed lookup, replay, scope changes, projection, unavailable pages and index hints passed")
  } finally {
    app.close()
  }
})
