import assert from "node:assert/strict"
import { rm } from "node:fs/promises"
import { login, studioFixture } from "./check-studio-authoring.ts"

type Builder = Awaited<ReturnType<typeof login>>
export async function buildQualityWorkflow(builder: Pick<Builder, "run" | "get">) {
  const model = (item: string, command: string, values: Record<string, string>) =>
    builder.run("ontology", item, command, values, "")
  const edit = (item: string, values: Record<string, string>, command = "save") =>
    builder.run("declarations", "quality/" + item, command, values, "")
  await builder.run("apps", "+records", "create", { title: "Register", workflow: "simple" }, "")
  await model("+", "save", {
    namespace: "quality",
    access: "__new__",
    accessId: "reader",
    readerRoles: "company_register_editor",
  })
  for (const [name, field] of [
    ["Inspection", "score"],
    ["Finding", "observed"],
  ] as const) {
    await model("quality/object/+", "save", { name })
    const path = "quality/object/" + name
    await model(path + "/implements/+", "create", { interface: "core.Process" })
    await model(path + "/field/+", "add", { name: field, kind: "int" })
  }
  await edit("refusal/+", { id: "low_score", label: "Score below minimum", message: "Increase the inspection score." })
  await edit("refusal/+", {
    id: "wrong_stage",
    label: "Wrong stage",
    status: "conflict",
    message: "Review the inspection stage.",
  })
  await edit("invariant/+/Inspection", { id: "within_range", expression: "item.score >= 0" })
  for (const id of ["open", "review", "close"]) {
    await edit("action/+", { id, label: id === "review" ? "Review inspection" : "" })
    await edit("action/" + id + "/bindings/+", {
      name: "inspection",
      object: "Inspection",
      mode: id === "open" ? "produce" : "pin",
    })
  }
  await edit("action/open/inputs/+", { name: "score", type: "Inspection.score" })
  const type = await edit("action/open/inputs/0", {}, "type")
  assert.equal(type.item, "quality/action/open/inputs/0/type")
  await edit("action/open/inputs/0/type", { lo: "0", hi: "100" })
  await edit("action/open/writes/+", { target: "inspection.score", value: "input.score" })
  await edit("action/review/bindings/+", { name: "finding", object: "Finding", mode: "produce" })
  await edit("action/review/writes/+", { target: "finding.observed", value: "inspection.score" })
  await edit("action/review/guards/+", { condition: "inspection.score < 60", refusal: "low_score" })
  await edit("lifecycle/+/Inspection", { id: "inspection_flow", states: "open, reviewed, closed", initial: "open" })
  for (const [from, to, action] of [
    ["open", "reviewed", "review"],
    ["reviewed", "closed", "close"],
  ] as const)
    await edit("lifecycle/inspection_flow/transition/+", { from, to, action, refusal: "wrong_stage" })
  const before = await builder.get("declarations", "quality/action/review/guards/0", "")
  await edit("action/review/guards/0", { condition: "inspection.score < 55" }, "validate")
  const checked = await builder.get("declarations", "quality/action/review/guards/0", "")
  assert.equal(checked.stamp, before.stamp)
  assert.equal(checked.fields.find((f) => f.key === "condition")?.value, "(inspection.score < 60)")
  assert.equal(checked.actionOverview?.label, "Review inspection")
  assert.deepEqual(
    checked.actionOverview?.checks.map((c) => [c.id, c.requirement.en, c.reason.en]),
    [
      ["who", "Editor", "Not allowed"],
      ["stage:inspection", "Inspection is in Open", "Wrong stage"],
      ["guard:0", "Refused when score is below 60", "Score below minimum"],
      ["law:Inspection:within_range", "Inspection: score is at least 0", "Not saved"],
    ],
  )
  assert.equal(checked.actionOverview?.checks[0]?.requirement.ar, "محرّر")
  assert.equal(checked.fields.find((f) => f.key === "refusal")?.options[0]?.label, "Score below minimum")
  assert.deepEqual(
    checked.starters?.filter((r) => r.tag === "section").map((r) => r.detail),
    ["0", "2", "1", "1", "0", "0", "0", "0", "0"],
  )
  await edit("action/review", { "refusalOrder/0": "low_score", "refusalOrder/1": "wrong_stage" })
  const updated = await builder.get("declarations", "quality/action/review", "")
  assert.deepEqual(
    updated.fields.filter((f) => f.key.startsWith("refusalOrder/")).map((f) => f.value),
    ["low_score", "wrong_stage"],
  )
  const machine = await builder.get("declarations", "quality/lifecycle/inspection_flow", "")
  assert.equal(machine.graphs[0]?.nodes.filter((n) => n.kind === "state").length, 3)
  await edit("scenario/+", { id: "review_case" })
  const run = (target: string, values: Record<string, string>) =>
    edit("scenario/review_case/+/" + target, { user: "sam", ...values })
  await run("action/open", { id_inspection: "I1", in_score: "85" })
  await run("action/review", { id_inspection: "I1", id_finding: "F1", key: "review-good" })
  await run("action/review", { id_inspection: "I1", id_finding: "F1", key: "review-good", replay: "replay" })
  await run("get_object/Finding", { record: "F1", expect_observed: "85" })
  await run("reveal/Finding", {
    record: "F1",
    property: "observed",
    purpose: "Review",
    roles: "visitor",
    status: "403",
  })
  await edit("scenario/review_case/+/advance_clock", { ms: "1000" })
  await run("action/close", { id_inspection: "I1" })
  await run("action/open", { id_inspection: "I2", in_score: "14" })
  await run("action/review", { id_inspection: "I2", id_finding: "F2", refusal: "quality.low_score" })
  await run("action/open", {
    id_inspection: "I3",
    in_score: "80",
    roles: "visitor",
    refusal: "action.permission_denied",
  })
  await edit("scenario/review_case", {}, "admit")
  const result = await edit("scenario/review_case", {}, "run")
  assert.equal(result.lines.length, 10)
  return result.lines
}

export async function checkStudioActions() {
  const fixture = await studioFixture(false)
  const host = await fixture.start()
  try {
    const builder = await login(host, "alex")
    const lines = await buildQualityWorkflow(builder)
    const guard = await builder.get("declarations", "quality/action/review/guards/0", "")
    await assert.rejects(
      builder.submit(guard, "validate", { condition: 'inspection.status == "unknown"' }),
      /Refuse when \[19–20\] == .*NORN-V2-TYPE/,
    )
    assert.equal((await builder.get("declarations", guard.item, "")).stamp, guard.stamp)
    await builder.run(
      "declarations",
      "quality/refusal/low_score/payload/+",
      "save",
      {
        name: "actual",
        type: "Inspection.score",
      },
      "",
    )
    await builder.run("declarations", guard.item, "save", { "low_score.actual": "inspection.score" }, "")
    const updated = await builder.get("declarations", guard.item, "")
    assert.equal(updated.fields.find((field) => field.key === "low_score.actual")?.value, "inspection.score")
    await builder.run("people", "+", "save", { user: "sam", duty: "company_register_editor" }, "register")
    const sample = "quality/scenario/review_case"
    await builder.run("declarations", sample + "/3", "save", { expect_observed: "27" }, "")
    await assert.rejects(
      builder.run("declarations", sample, "run", {}, ""),
      /Step 4 · get_object · .*expected 27, got 85/,
    )
    await builder.run("declarations", sample + "/3", "save", { expect_observed: "85" }, "")
    assert.deepEqual((await builder.run("declarations", sample, "run", {}, "")).lines, lines)
    await builder.release()
    const user = await login(host, "sam")
    const headers = { ...user.pin, "x-norn-revision": (await user.me()).revision }
    async function perform(
      action: string,
      ids: Record<string, string>,
      input: Record<string, number>,
      idempotencyKey: string,
    ) {
      const response = await user.send("/api/host/v2/actions/quality." + action + "?orgId=company&environmentId=dev", {
        method: "POST",
        headers,
        body: JSON.stringify({ ids, input, idempotencyKey }),
      })
      const data = await response.json()
      assert(response.ok || data?.refusal, response.status + " " + JSON.stringify(data))
      return data
    }
    const guest = await login(host, "kim")
    for (const [actor, workspace] of [
      [guest, "company"],
      [user, "other"],
    ] as const) {
      const response = await actor.send("/api/host/v2/actions/quality.open?orgId=" + workspace + "&environmentId=dev", {
        method: "POST",
        headers: { ...actor.pin, "x-norn-revision": (await actor.me()).revision },
        body: JSON.stringify({ ids: { inspection: "I1" }, input: { score: 85 }, idempotencyKey: "denied" }),
      })
      assert.equal(response.status, 403)
    }
    await perform("open", { inspection: "I1" }, { score: 85 }, "open-1")
    const review = () => perform("review", { inspection: "I1", finding: "F1" }, {}, "review-1")
    const receipt = (await review()).receiptHash
    assert.match(receipt, /^sha256:[0-9a-f]{64}$/)
    assert.equal((await review()).receiptHash, receipt)
    await perform("open", { inspection: "I2" }, { score: 14 }, "open-2")
    const denied = await perform("review", { inspection: "I2", finding: "F2" }, {}, "review-2")
    assert.equal(denied.refusal.code, "quality.low_score")
    assert.equal(denied.refusal.reason, null)
    return { receipt, refusal: denied.refusal.code, lines }
  } finally {
    await host.close()
    await rm(fixture.home, { recursive: true, force: true })
  }
}
if (import.meta.main) console.log(await checkStudioActions())
