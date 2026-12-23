import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { Blueprint } from "../exact/studio-schema.ts"
import { studioEditor, type StudioHost, type TestSession } from "../scripts/studio-editor.ts"
import { openStudioStore } from "../scripts/studio-store.ts"

const people = ["Alex", "Kim", "Pat", "Sam"].map((name) => ({ id: name.toLowerCase(), name }))
const offline = async () => {
  throw Error("Rule tests have no cell.")
}

export function ruleHarness() {
  const home = mkdtempSync(join(tmpdir(), "rule-studio-"))
  const dir = join(import.meta.dir, "../exact")
  const store = openStudioStore(home, dir, { id: "company", environmentId: "dev" }, people, offline)
  const host: StudioHost = {
    dir, people, store,
    editor: { id: "alex", publish: true, assign: true },
    native: offline,
    install: offline,
    financePolicy: store.financePolicy,
    current: async () => true,
    test: { closed: { type: () => false, action: () => false, opens: () => false }, impact: { binding: "rules" }, person: "", stamp: "" } as unknown as TestSession,
  }
  const open = (section: string, item: string, app: string) => studioEditor(host, { app, section, item })
  return {
    view: (section: string, item = "", app = "") => open(section, item, app).panel,
    async run(section: string, item: string, command: string, changes: Record<string, string> = {}, app = "") {
      const { panel, submit } = open(section, item, app)
      const unknown = Object.keys(changes).filter((key) => !panel.fields.some((field) => field.key === key))
      if (unknown.length) throw Error("No field " + unknown.join(", ") + " on " + section + "/" + item)
      const values = panel.fields.map((field) => changes[field.key] ?? field.value)
      return submit(panel.stamp, { command, digest: panel.review, values })
    },
    project: () => store.draft("alex").project,
    restore: (project: Blueprint) => store.save(host.editor, store.draft("alex").stamp, project),
    close() {
      store.close()
      rmSync(home, { recursive: true, force: true })
    },
  }
}
