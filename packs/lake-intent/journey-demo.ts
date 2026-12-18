import assert from "node:assert/strict"
import { cell } from "./cell.ts"
import { journey } from "./journey.ts"

await cell(async (...args) => {
  let calls = 0
  const app = await journey(args, async () => {
    calls++
    throw Error("Unexpected inference")
  })
  try {
    const [, transport] = args
    const open = await app.detail("transfer")
    assert.equal(open.choices.cards, false)
    const email = await app.detail("mail")
    assert.equal(email.source.initials, "MH")
    assert.equal(email.source.kind, "email")
    assert.equal(
      email.source.fields.every((f) => f.linked),
      true,
    )
    assert.equal(email.source.fields.find((f) => f.id === "amount")?.tone, "indigo")
    const confirm = (item: typeof open, choice: string) => app.change("confirm", item.ref, item.revision, choice)
    const compose = (text: string) => app.change("compose", "ops", "", text)
    assert.deepEqual(
      open.choices.items.map((o) => o.id),
      ["east", "west"],
    )
    assert.equal(open.selected, "")
    assert.deepEqual(
      open.source.lines[0]!.highlights.map((h) => h.quote),
      ["Ahmed", "5k"],
    )
    await assert.rejects(app.detail("private"), /Unavailable/)
    await assert.rejects(confirm(open, ""), /Choose/)
    await assert.rejects(confirm(open, "other"), /Choose/)
    await assert.rejects(confirm({ ...open, revision: "stale" }, "east"), /Stale/)
    assert.equal((await app.detail(open.ref)).done, "")
    const before = await transport.load("inbox.Target", "west")
    await confirm(open, "west")
    const proposal = await app.detail(open.ref)
    assert.ok(proposal.receipt)
    assert.equal(proposal.selected, "west")
    await confirm(open, "west")
    await assert.rejects(confirm(open, "east"), /Already submitted/)
    assert.equal((await app.detail(open.ref)).receipt, proposal.receipt)
    assert.deepEqual(await transport.load("inbox.Target", "west"), before)
    const leave = await app.detail("leave")
    assert.equal(leave.choices.cards, true)
    assert.deepEqual(
      leave.choices.items.map((o) => o.week.filter((d) => d.marked).map((d) => d.value)),
      [
        ["18", "19"],
        ["25", "26"],
      ],
    )
    assert.deepEqual(
      leave.source.fields.map((f) => [f.id, f.quote]),
      [
        ["request", "time off"],
        ["dates", "next weekend"],
      ],
    )
    await assert.rejects(confirm(leave, "2026-12-22"), /Choose/)
    await confirm(leave, "2026-12-25")
    assert.match((await app.detail("leave")).done, /25 Dec.*26 Dec/)
    const help = await app.detail("help")
    assert.deepEqual(
      help.source.fields.map((f) => [f.id, f.quote]),
      [
        ["priority", "All customers"],
        ["request", "locked out"],
      ],
    )
    await confirm(help, "urgent")
    assert.match((await app.detail("help")).done, /Urgent ticket/)
    assert.equal(app.queue("ops").filter((item) => item.done).length, 1)
    assert.equal(app.queue("mine").filter((item) => item.done).length, 2)
    assert.throws(() => app.queue("all"), /Unavailable space/)
    const draft = await app.detail(await compose("Ahmed"))
    assert.equal(draft.choices.items.length, 0)
    assert.equal(await compose("Ahmed"), draft.ref)
    assert.equal((await app.advice(draft.ref, draft.revision)).status, "local")
    await assert.rejects(app.change("predict", draft.ref, draft.revision, ""), /Unavailable/)
    assert.equal(calls, 0)
    const advice = await Promise.all([app.advice(open.ref, open.revision), app.advice(open.ref, open.revision)])
    assert.equal(calls, 1)
    assert.equal(advice[0]!.status, "fallback")
    assert.equal((await app.detail("mail")).choices.items[0]?.id, "east")
    assert.equal(leave.personal, true)
    assert.equal(open.personal, false)
    await assert.rejects(app.advice(open.ref, "stale"), /Stale/)
    await assert.rejects(app.original("invalid", "pdf", false), /Unavailable/)
    const conflict = await app.detail(await compose("I sent Ahmed 5k for the East or West site."))
    assert.equal(conflict.conflictingSites, true)
    assert.deepEqual(
      conflict.source.fields.filter((f) => f.label === "Site").map((f) => f.quote),
      ["East", "West"],
    )
    assert.equal(conflict.choices.items.length, 0)
    await assert.rejects(confirm(conflict, "west"), /Choose/)
    for (const sample of [conflict, leave, help, open]) {
      const ids = sample.source.fields.map((f) => f.id)
      assert.equal(new Set(ids).size, ids.length)
      assert.deepEqual(
        sample.source.lines.flatMap((line) =>
          line.paragraphs.flatMap((p) => p.chunks.map((c) => c.field).filter(Boolean)),
        ),
        ids,
      )
    }
    const corrected = await app.detail(await compose("Sent Ahmed 5k for east site expenses"))
    assert.deepEqual(
      corrected.choices.items.map((o) => o.id),
      ["east"],
    )
    assert.notEqual(corrected.ref, draft.ref)
    assert.equal((await app.detail(draft.ref)).source.original, "Ahmed")
    assert.equal(
      (await app.detail(await compose("Sent Ahmed 5k and need time off next weekend"))).choices.items.length,
      0,
    )
    await assert.rejects(compose("x".repeat(751)), /Message unavailable/)
    const personal = await app.detail(
      await app.change("compose", "mine", "", "Sent Ahmed 5k for east site expenses"),
    )
    assert.notEqual(personal.ref, corrected.ref)
    assert.ok(app.queue("mine").some((row) => row.id === personal.ref))
    assert.ok(!app.queue("ops").some((row) => row.id === personal.ref))
    assert.ok(!app.queue("mine").some((row) => row.id === corrected.ref))
    assert.equal(personal.personal, true)
    assert.equal(personal.source.fields.length, 0)
    await assert.rejects(confirm(personal, "east"), /Choose/)
    const unclear = await app.detail(await app.change("compose", "mine", "", "Can I take a day?"))
    assert.equal(unclear.kind, "unknown")
    assert.equal(unclear.choices.items.length, 0)
    assert.equal(unclear.personal, true)
    const misdirected = await app.detail(await compose("time off next weekend"))
    assert.equal(misdirected.choices.items.length, 0)
    await assert.rejects(confirm(misdirected, "2026-12-25"), /Choose/)
    if (process.argv.includes("--media")) {
      for (const id of ["pdf", "image"]) {
        const doc = await app.detail(id)
        assert.equal(doc.source.fields.find((f) => f.id === "amount")?.value, "5,000")
        assert.equal(doc.source.boxes.length, 3)
        assert.deepEqual(
          doc.source.boxes.map((b) => b.tone),
          doc.source.fields.map((f) => f.tone),
        )
        const token = doc.source.originalPath.split("/")[2]!
        const [page, original] = await Promise.all([
          app.original(token, id, true),
          app.original(token, id, false),
          app.advice(id, doc.revision),
        ])
        assert.equal(page.data.subarray(1, 4).toString(), "PNG")
        assert.equal(original.type, id === "pdf" ? "application/pdf" : "image/png")
        if (id === "pdf") assert.equal(original.data.subarray(0, 5).toString(), "%PDF-")
      }
      console.log("Concurrent preview, original and classification reads passed for PDF and image.")
    }
    console.log(
      "Scoped selection, proposal replay, unchanged target, explicit leave, support, correction and egress denial passed.",
    )
  } finally {
    app.close()
  }
})
