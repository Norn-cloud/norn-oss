import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import "./native-compile.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { studioEditor, type StudioHost, type TestSession } from "../scripts/studio-editor.ts"
import { openStudioStore } from "../scripts/studio-store.ts"
import type { Person } from "../scripts/studio-project.ts"

export const exactDir = join(import.meta.dir, "../exact")
const refuse = () => { throw Error("This harness has no cell.") }

export function studioHarness(people: Person[] = [{ id: "alex", name: "Alex" }, { id: "kim", name: "Kim" }, { id: "pat", name: "Pat" }, { id: "sam", name: "Sam" }]) {
  const home = mkdtempSync(join(tmpdir(), "studio-harness-"))
  const store = openStudioStore(home, exactDir, { id: "company", environmentId: "dev" }, people, async () => refuse())
  const test = { impact: { binding: "harness", capture: async () => refuse() }, person: "", stamp: "", import: async () => refuse(), decision: async () => refuse(),
    start: async () => refuse(), switch: () => refuse(), stop: async () => {} } as unknown as TestSession
  const host: StudioHost = { dir: exactDir, people, editor: { id: "alex", publish: true, assign: true } as StudioHost["editor"], store,
    native: async () => refuse(), financePolicy: store.financePolicy, current: async () => true, test }
  const view = (section: string, item = "", app = ""): StudioPanel => studioEditor(host, { app, section, item }).panel
  async function run(section: string, item: string, command: string, changes: Record<string, string> = {}, app = "") {
    const { panel, submit } = studioEditor(host, { app, section, item })
    for (const key of Object.keys(changes)) if (!panel.fields.some(field => field.key === key))
      throw Error("Missing form field " + key + " on " + [app, section, item].join("/") + ": " + panel.fields.map(field => field.key).join(","))
    if (!panel.controls.some(control => control.id === command))
      throw Error("Missing control " + command + " on " + [app, section, item].join("/") + ": " + panel.controls.map(control => control.id).join(","))
    return submit(panel.stamp, { command, digest: panel.review, values: panel.fields.map(field => changes[field.key] ?? field.value) })
  }
  async function refused(section: string, item: string, command: string, changes: Record<string, string> = {}, app = "") {
    try { await run(section, item, command, changes, app) }
    catch (error) { return error instanceof Error ? error.message : String(error) }
    throw Error("Expected " + [app, section, item, command].join("/") + " to be refused.")
  }
  return { home, host, store, view, run, refused, project: () => store.draft("alex").project,
    close: () => { store.close(); rmSync(home, { recursive: true, force: true }) } }
}
