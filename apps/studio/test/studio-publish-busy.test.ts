import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { Effect, checkProperty, literals } from "../../../tools/norn-ts/test/property.ts"
import type { InstalledCatalog, NativeRequest } from "../scripts/studio-compile.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign, type Editor } from "../scripts/studio-project.ts"
import { DefinitionsBusy, cellRefusal } from "../scripts/studio-release-refusal.ts"
import type { ChangeRequest, ChangeState } from "../scripts/studio-approval.ts"
import { moveFork, type ForkRequest } from "../scripts/studio-fork.ts"
import { standing } from "../scripts/studio-personal.ts"
import { studioEditor } from "../scripts/studio-editor.ts"
import { openStudioStore } from "../scripts/studio-store.ts"

const dir = resolve(import.meta.dir, "../exact")
const target = { id: "company", environmentId: "dev" }
const people = [{ id: "sam", name: "Sam" }, { id: "kim", name: "Kim" }]
const editor: Editor = { id: "sam", publish: true, assign: true }
const session = { binding: "session", capture: async () => [] }

async function publishesAfterBusyAnswers(title: string, busy: number, refused: "plan" | "apply") {
  const home = mkdtempSync(join(tmpdir(), "studio-publish-"))
  let installed: InstalledCatalog = { version: 0, receiptSha256: "", artifacts: [] }
  const store = openStudioStore(home, dir, target, people, async () => installed)
  try {
    installed.version = store.active().nativeVersion
    const design = makeDesign("records", title, "People", "leave-requests")
    const project = projectOf([design])
    const draft = store.save(editor, store.draft("sam").stamp, project)
    const receipt = store.compilation(project).receipt
    let answersBusy: "plan" | "apply" | undefined
    const native: NativeRequest = async (operation, artifacts, version = 0) => {
      if (operation === answersBusy) throw cellRefusal({ code: "defs.busy" }, true)
      if (operation === "apply") installed = { version: version + 1, receiptSha256: receipt, artifacts: JSON.parse(artifacts) }
      return { baseVersion: version, nextVersion: version + 1, unchanged: false, added: [], changed: [], newObjectTypes: [],
        receiptSha256: receipt, impactSnapshot: "snapshot", diagnostics: [] }
    }
    const review = await store.review(editor, draft.stamp, native, session)
    const publish = () => store.publish(editor, draft.stamp, review.digest, native, async () => true, session)
    for (let attempt = 0; attempt < busy; attempt++) {
      answersBusy = "plan"
      await store.revalidate("sam", session.binding, native)
      assert.equal(store.reviewed("sam", session.binding)?.digest, review.digest)
      answersBusy = refused
      await assert.rejects(publish, error => error instanceof DefinitionsBusy)
      assert.equal(store.reviewed("sam", session.binding)?.digest, review.digest)
      assert.equal(store.blocked(), false)
      assert.equal(store.active().revision, 0)
      assert.equal(store.draft("sam").stamp, draft.stamp)
    }
    answersBusy = undefined
    await store.revalidate("sam", session.binding, native)
    assert.equal((await publish()).revision, 1)
    assert.equal(store.active().receipt, receipt)
    assert.equal(store.blocked(), false)
  } finally {
    store.close()
    rmSync(home, { recursive: true, force: true })
  }
}

test("a busy cell keeps the review, leaves no unfinished release and the same change can be published again", () => Effect.runPromise(
  checkProperty("publishing after busy answers", literals(["Leave requests", "Travel requests", "Tool loans"]), title => Effect.promise(async () => {
    for (const busy of [1, 2]) for (const refused of ["plan", "apply"] as const) await publishesAfterBusyAnswers(title, busy, refused)
  }), { runs: 1, seed: "publishing after busy answers" }),
), 120_000)

const fail = () => { throw Error("No test runs here.") }

type Ending = "approved" | "withdrawn" | "reviewed again" | "published elsewhere"

async function waitsForSomeoneElse(title: string, ending: Ending) {
  const home = mkdtempSync(join(tmpdir(), "studio-approval-"))
  let installed: InstalledCatalog = { version: 1, receiptSha256: "", artifacts: [] }
  const open = () => openStudioStore(home, dir, target, people, async () => installed)
  let store = open()
  try {
    const draft = store.save(editor, store.draft("sam").stamp, projectOf([makeDesign("records", title, "People", "leave-requests")]))
    const receipt = store.compilation(draft.project).receipt
    const native: NativeRequest = async (operation, _artifacts, version = 0) => {
      if (operation === "apply") throw cellRefusal({ code: "defs.needs_approval" }, true)
      return { baseVersion: version, nextVersion: version + 1, unchanged: false, added: [], changed: [], newObjectTypes: [],
        receiptSha256: receipt, impactSnapshot: "snapshot", diagnostics: [] }
    }
    let change: ChangeState | undefined
    let submitted: InstalledCatalog["artifacts"] = []
    let round = 0
    const request: ChangeRequest = async (step, body) => {
      if (step === "propose") {
        if (Array.isArray(body.artifacts)) submitted = body.artifacts
        change = { decision: "pending", rule: "second", terms: { round: ++round }, plan: { receiptSha256: receipt, nextVersion: 2 } }
      }
      if (!change) throw cellRefusal({ code: "defs.change_unknown" }, false)
      if (step === "abort") change = { ...change, decision: "aborted" }
      if (step === "approve") {
        assert.deepEqual(body.terms, change.terms)
        change = { ...change, approvedBy: "user:kim" }
      }
      if (step === "apply") {
        assert.equal(change.approvedBy, "user:kim")
        change = { ...change, decision: "committed" }
        installed = { version: 2, receiptSha256: receipt, artifacts: submitted }
      }
      return change
    }
    const review = await store.review(editor, draft.stamp, native, session)
    assert.equal((await store.publish(editor, draft.stamp, review.digest, native, async () => true, session, request)).revision, 0)
    assert.equal(store.blocked(), false)
    assert.equal(store.approvals.waiting()?.author, "sam")
    assert.throws(() => store.save(editor, store.draft("sam").stamp, null), /waiting for approval/)
    const seen = store.approvals.shown()?.terms
    if (ending === "reviewed again") {
      await store.approvals.renew(request)
      await assert.rejects(store.approvals.approve(seen, request), /different from the one you read/)
      assert.equal(store.active().revision, 0)
    }
    if (ending === "withdrawn") {
      await store.approvals.withdraw(request)
      assert.equal(store.approvals.waiting(), undefined)
      assert.equal(store.draft("sam").stamp, draft.stamp)
      store.save(editor, draft.stamp, null)
      return
    }
    if (ending === "approved") {
      const page = (id: string) => studioEditor({ dir, people, editor: { ...editor, id }, store, native, request, financePolicy: store.financePolicy,
        current: async () => true, test: { impact: session, person: "", stamp: "", start: fail, stop: fail, switch: fail, import: fail, decision: fail } },
        { app: "", section: "releases", item: "waiting" })
      assert.deepEqual(page("sam").panel.controls.map(control => control.id), ["withdraw"])
      const { panel, submit } = page("kim")
      assert.deepEqual(panel.controls.map(control => control.id), ["approve", "withdraw"])
      assert(panel.releaseGroups?.length)
      await assert.rejects(submit(panel.stamp, { command: "approve", values: [], digest: "" }), /different from the one you read/)
      assert.equal((await submit(panel.stamp, { command: "approve", values: [], digest: panel.review })).message, "Release 1 is live.")
    } else await store.approvals.approve(store.approvals.shown()?.terms, request)
    if (ending === "approved") assert.equal(change?.approvedBy, "user:kim")
    else if (ending === "published elsewhere") {
      await request("apply", {})
      store.close()
      store = open()
      await store.recover()
    } else await store.publishApproved(request)
    assert.equal(store.active().revision, 1)
    assert.equal(store.active().author, "sam")
    assert.equal(store.active().receipt, receipt)
    assert.equal(store.approvals.waiting(), undefined)
    assert.equal(store.draft("sam").saved, false)
    assert.equal(store.blocked(), false)
  } finally {
    store.close()
    rmSync(home, { recursive: true, force: true })
  }
}

test("a release that needs a second person waits, and goes live only with the approval of what that person read", () => Effect.runPromise(
  checkProperty("release waits for approval", literals(["Leave requests", "Travel requests", "Tool loans"]), title => Effect.promise(async () => {
    for (const ending of ["approved", "withdrawn", "reviewed again", "published elsewhere"] as const) await waitsForSomeoneElse(title, ending)
  }), { runs: 1, seed: "release waits for approval" }),
), 120_000)

test("moving a fork's time goes on until the fork is done and tells why each timer did not run", () => Effect.runPromise(
  checkProperty("fork time", literals([1, 2, 5]), rounds => Effect.promise(async () => {
    const world = "0123456789abcdef0123456789abcdef"
    const whys = ["notPermitted", "postsToLedger", "refused"]
    let asked = 0
    const request: ForkRequest = async (fork, step, body) => {
      assert.deepEqual([fork, step, body], [world, "clock:advance", { toMs: 60_000 }])
      asked++
      return { nowMs: 60_000, done: asked === rounds, ran: 2, notRun: 1, timersNotRun: [{ action: "a", dueMs: 1, why: whys[asked % 3] }] }
    }
    const lines = await moveFork(request, world, 60_000)
    assert.equal(asked, rounds)
    assert.deepEqual(lines.slice(0, 2), ["Its time is 1970-01-01 00:01 UTC.", `${rounds * 2} timers ran.`])
    assert.equal(lines.length, 2 + rounds)
    assert.equal(new Set(lines.slice(2)).size, Math.min(rounds, 3))
  }), { runs: 3, seed: "fork time" }),
))

test("every state of a person's text is told in its own words, with the dates the cell gives", () => Effect.runPromise(
  checkProperty("personal text", literals([0, 86_400_000]), at => Effect.promise(async () => {
    const states = ["empty", "kept", "suspended", "destroying", "destroyed", "erased"]
    assert.equal(new Set(states.map(state => standing({ state })[0])).size, states.length)
    const day = at ? "1970-01-02" : "1970-01-01"
    assert.match(standing({ state: "suspended", destroysAtMs: at }).join(), new RegExp(day))
    assert.match(standing({ state: "destroyed", recoverableUntilMs: at }).join(), new RegExp(day))
    assert.throws(() => standing({ state: "gone" }), /incomplete/)
  }), { runs: 2, seed: "personal text" }),
))
