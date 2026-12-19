import assert from "node:assert/strict"
import { cell } from "./cell.ts"
import { journey } from "./journey.ts"
import { mentions, previewBoxes, receiptDetails } from "./display.ts"
import { preview } from "./inbox.ts"
import { mediaSample } from "./media-samples.ts"
import { draftIntent } from "./draft.ts"

await cell(async (...args) => {
  let calls = 0
  const app = await journey(args, async () => {
    calls++
    throw Error("Unexpected inference")
  }, async (kind) => {
    const sample = await mediaSample(kind)
    if (kind === "pdf" || kind === "image") {
      const { source, media } = sample
      const plan = preview(source)
      const hits = mentions(source, plan.options.flatMap((item) => item.hits)).filter((hit) => hit.id === "amount")
      assert.deepEqual(receiptDetails(source).map((field) => field.field), ["fee", "reference"])
      assert.deepEqual(receiptDetails({ ...source, segments: source.segments.concat(source.segments) }), [])
      assert.deepEqual(receiptDetails({ ...source, record: "other" }), [])
      const withoutCurrency = media.words.filter((word) => word.text !== "EGP")
      assert.equal(previewBoxes(media, source, hits).length, 1)
      assert.deepEqual(previewBoxes({ ...media, words: withoutCurrency }, source, hits), [])
      assert.deepEqual(previewBoxes({ ...media, words: media.words.concat(media.words) }, source, hits), [])
    }
    return sample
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
    assert.match(open.note, /name and amount/i)
    assert.ok(open.choices.items.every((o) => o.detail === ""))
    assert.match(email.choices.items[0]!.detail, /site/)
    assert.equal(open.selected, "")
    assert.deepEqual(open.source.missing.map((field) => field.id), ["site"])
    assert.deepEqual(email.source.missing, [])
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
    const text = "I want to take time off next weekend"
    const initial = app.queue("mine")
    const message = "  🗓 " + text + " please"
    const suggestion = draftIntent(message, true)
    const marked = (body: string) =>
      draftIntent(body, true).highlights.map(({ role, start, end }) => [role, body.slice(start, end)])
    assert.deepEqual(marked(message), [["intent", "time off"], ["choice", "next weekend"]])
    assert.deepEqual(marked("Next weekend?"), [["choice", "Next weekend"]])
    assert.deepEqual(marked("Time off"), [["intent", "Time off"]])
    assert.deepEqual(marked("I can’t sign in"), [["intent", "can’t sign in"]])
    assert.deepEqual(marked("time off next weekend or next weekend"), [["intent", "time off"]])
    assert.deepEqual(marked("I paid for time off next weekend"), [])
    assert.deepEqual(draftIntent(text, false).highlights, [])
    assert.deepEqual(suggestion.options.map((o) => o.id), ["2026-12-18", "2026-12-25"])
    for (const value of ["tim", "time off", "time off next we", "PTO", "I can’t si"]) {
      const typed = draftIntent(value, true)
      assert(!("completion" in typed))
      assert.equal(typed.options.length, 0)
    }
    assert.equal(draftIntent("time off 2027-02-29", true).options.length, 0)
    assert.equal(draftIntent("time off 2027-01-02 to 2026-12-30", true).options.length, 0)
    assert.deepEqual(marked("time off 2026-12-30 to 2027-01-02"), [
      ["intent", "time off"], ["choice", "2026-12-30 to 2027-01-02"],
    ])
    assert.equal(draftIntent(text, false).canSave, false)
    const send = (date: string, body = text) => app.change("request", "mine", date, body)
    await assert.rejects(app.change("request", "ops", "2026-12-25", text), /Unavailable space/)
    await assert.rejects(send("2026-12-22"), /Choose/)
    await assert.rejects(send("2026-12-25", text + " or next weekend"), /Choose/)
    await assert.rejects(send("2026-12-25", text + " and I paid Ahmed"), /Choose/)
    await assert.rejects(send("2026-12-25", "I can’t sign in"), /Choose/)
    await assert.rejects(send("2026-12-25", text.padEnd(751)), /Choose/)
    assert.deepEqual(app.queue("mine"), initial)
    const submitted = await app.detail(await send("2026-12-25"))
    assert.equal(submitted.source.original, text)
    assert.match(submitted.done, /25 Dec.*26 Dec.*Awaiting approval/)
    assert.ok(submitted.receipt)
    assert.equal((await app.detail(await send("2026-12-25"))).receipt, submitted.receipt)
    await assert.rejects(send("2026-12-18"), /Already submitted/)
    assert.equal(app.queue("mine").length, initial.length + 1)
    assert.equal(app.queue("ops").some((r) => r.id === submitted.ref), false)
    const ticket = await app.detail(await send("routine", "I can’t sign in"))
    assert.ok(ticket.receipt)
    assert.match(ticket.done, /Routine ticket/)
    if (process.argv.includes("--media")) {
      for (const id of ["pdf", "image"]) {
        const doc = await app.detail(id)
        assert.equal(doc.source.fields.find((f) => f.id === "amount")?.value, "EGP 5,000.00")
        assert.equal(doc.source.fields.find((f) => f.id === "amount")?.quote, "EGP 5,000.00")
        assert.deepEqual(doc.choices.items.map((item) => item.id), ["east"])
        assert.equal(doc.selected, "")
        await assert.rejects(confirm(doc, ""), /Choose/)
        await assert.rejects(confirm(doc, "west"), /Choose/)
        assert.equal((await app.detail(id)).done, "")
        assert.equal(doc.source.boxes.length, 5)
        assert.equal(doc.source.fields.find((f) => f.id === "fee")?.value, "EGP 0.00")
        assert.equal(doc.source.fields.find((f) => f.id === "reference")?.value, "FT-261217-08364")
        assert.equal(doc.source.fields.find((f) => f.id === "amount")?.dataType, "Money")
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
