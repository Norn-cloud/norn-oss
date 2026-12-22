import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import "./native-compile.ts"
import type { Blueprint } from "../exact/studio-schema.ts"
import { hash } from "../scripts/screen-admission.ts"
import type { InstalledCatalog, NativeRequest } from "../scripts/studio-compile.ts"
import type { ImpactSession } from "../scripts/studio-impact.ts"
import { openStudioStore } from "../scripts/studio-store.ts"
import { exactDir } from "./studio-harness.ts"

type Artifacts = InstalledCatalog["artifacts"]
export const editor = { id: "alex", publish: true, assign: true }
export const members = [{ id: "alex", name: "Alex" }, { id: "kim", name: "Kim" }, { id: "sam", name: "Sam" }, { id: "pat", name: "Pat" }]

export function fakeCell(dir = exactDir) {
  const home = mkdtempSync(join(tmpdir(), "fake-cell-"))
  let installed: InstalledCatalog = { version: 0, receiptSha256: "", artifacts: [] }
  const receiptOf = new Map<string, string>()
  const native: NativeRequest = async (operation, artifacts, version = 0) => {
    const added: Artifacts = JSON.parse(artifacts)
    const ids = new Set(added.map(item => item.artifactId)), known = new Set(installed.artifacts.map(item => item.artifactId))
    const receiptSha256 = receiptOf.get(hash(artifacts))!
    const plan = { baseVersion: version, nextVersion: version + 1, unchanged: false, newObjectTypes: [], receiptSha256, impactSnapshot: "snapshot", diagnostics: [],
      added: added.filter(item => !known.has(item.artifactId)).map(({ artifactId }) => ({ artifactId })), changed: added.filter(item => known.has(item.artifactId)).map(({ artifactId }) => ({ artifactId })) }
    if (operation === "apply") installed = { version: version + 1, receiptSha256, artifacts: [...installed.artifacts.filter(item => !ids.has(item.artifactId)), ...added] }
    return plan
  }
  const store = openStudioStore(home, dir, { id: "company", environmentId: "dev" }, members, async () => installed)
  const session: ImpactSession = { binding: "fake", capture: async () => [] }
  const save = (project: Blueprint) => store.save(editor, store.draft(editor.id).stamp, project)
  const review = async () => {
    const { stamp, project } = store.draft(editor.id)
    const compiled = store.compilation(project)
    receiptOf.set(hash(compiled.artifacts), compiled.receipt)
    return { stamp, reviewed: await store.review(editor, stamp, native, session) }
  }
  const publish = async () => {
    const { stamp, reviewed } = await review()
    return store.publish(editor, stamp, reviewed.digest, native, async () => true, session)
  }
  return { store, save, review, publish, session, native, installed: () => installed, install: (artifacts: Artifacts) => { installed = { ...installed, artifacts: [...installed.artifacts, ...artifacts] } },
    restore: (revision: number) => store.restore(editor, store.draft(editor.id).stamp, revision),
    close: () => { store.close(); rmSync(home, { recursive: true, force: true }) } }
}
