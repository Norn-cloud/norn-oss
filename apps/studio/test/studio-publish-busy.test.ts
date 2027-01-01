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
