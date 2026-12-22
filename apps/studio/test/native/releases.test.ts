import { afterAll, beforeAll, test } from "bun:test"
import { deepStrictEqual, strictEqual, throws } from "node:assert/strict"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { cashCount } from "../../exact/cash-count.ts"
import { receivables } from "../../exact/receivables.ts"
import { openReleases } from "../../scripts/operations-release.ts"
import { Arbitrary, between, checkProperty, Effect, literals } from "../../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 12) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 600_000)

const studio = join(import.meta.dir, "../.."), home = mkdtempSync(join(tmpdir(), "releases-"))
const original = readFileSync(join(studio, "packs/app-receivables/exact/receivables.screen.ts"), "utf8")
const titled = (title: string) => original.replace('title: "Receivables"', `title: "${title}"`)
let store: ReturnType<typeof openReleases>
beforeAll(() => { store = openReleases(home, join(studio, "exact"), [cashCount, receivables]) }, 60_000)
afterAll(() => {
  store.close()
  rmSync(home, { recursive: true, force: true })
})
const titleNow = () => store.pages().find(page => page.id === "receivables")!.title
let made = 0

const attempt = Arbitrary.all({ rollback: literals([false, false, true]), stale: literals(["fresh", "fresh", "older", "other", "forged"]), back: between(1, 3) })

law("a page changes only with an approval of that exact change on the release now in use, once", Arbitrary.array(attempt, { minLength: 1, maxLength: 3 }), attempts => {
  for (const { rollback, stale, back } of attempts) {
    const source = titled("Queue " + ++made), preview = store.preview("receivables", source)
    const other = titled("Queue " + ++made)
    if (stale === "older") {
      const newer = store.preview("receivables", other)
      store.publish("receivables", other, newer.digest, newer.expectedRevision, newer.currentHash)
    }
    const before = [store.revision(), titleNow()]
    const digest = stale === "forged" ? "0".repeat(64) : preview.digest
    const publish = () => store.publish("receivables", stale === "other" ? other : source, digest, preview.expectedRevision, preview.currentHash)
    if (stale === "fresh") {
      strictEqual(publish().revision, String(Number(before[0]) + 1))
      strictEqual(titleNow(), preview.page.title)
    }
    const after = [store.revision(), titleNow()]
    throws(publish)
    deepStrictEqual([store.revision(), titleNow()], after)
    if (!rollback || Number(store.revision()) <= back) continue
    const target = String(Number(store.revision()) - back), undo = store.previewRollback(target)
    const restore = () => store.rollback(target, undo.digest, undo.expectedRevision, undo.currentHash)
    strictEqual(Number(restore().revision), Number(after[0]) + 1)
    strictEqual(titleNow(), undo.pages.find(page => page.id === "receivables")!.title)
    throws(restore)
  }
})
