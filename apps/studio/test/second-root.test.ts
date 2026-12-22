import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

const exact = join(import.meta.dir, "../exact")
const read = (file: string) => readFileSync(join(exact, file), "utf8")
const root = readFileSync(join(import.meta.dir, "fixtures/second-root/root.contract"), "utf8")
const imports = (source: string) => [...source.matchAll(/^use .* from "\.\/([\w-]+\.contract)"$/gm)].map(m => m[1]!)
const reached = (file: string) => {
  const found = new Set<string>()
  const visit = (name: string) => { for (const next of imports(read(name))) if (!found.has(next)) { found.add(next); visit(next) } }
  visit(file)
  return [...found].sort()
}
const block = (source: string, kind: string, name: string) => {
  const match = new RegExp(`^${kind} ${name}\\n((?:(?:  .*)?\\n)+?)(?=\\S|$)`, "m").exec(source + "\n")
  if (!match) throw Error(`Missing ${kind} ${name}`)
  return match[1]!
}
const shared = ["registry.contract", "shell.contract", "action.contract", "controls.contract", "app-account.contract",
  "app-ontology.contract", "app-ontology-model.contract"]

test("a second root imports only the shared shell files", () => {
  const used = imports(root)
  expect(used.length).toBeGreaterThan(0)
  for (const file of used) expect([file, shared.includes(file)]).toEqual([file, true])
  expect(root).not.toMatch(/from "\.\/(?:app|work|designer|directory|views)\.contract"/)
  expect(root).toMatch(/^component App$/m)
  expect(root.indexOf("component App")).toBeLessThan(root.indexOf("\ncomponent ", root.indexOf("component App") + 1))
})

test("the second root reaches every frame extension point", () => {
  const frame = /WorkspaceFrame\((.*)\)$/m.exec(root)![1]!
  expect(frame).toContain('composed=true')
  expect(frame).toContain('railParts=["switcher", "find", "home"]')
  expect(frame).toMatch(/brand="[^"]+"/)
  expect(frame).toContain('panels="panel-"')
  for (const part of ["FrameMain()", "FrameRail()", "RailSwitcher()", "RailFind()", "RailSection()", "FrameOverview()", 'FrameSpaces(panels="panel-")'])
    expect([part, root.includes(part)]).toEqual([part, true])
  expect(root).toContain('column role="tabpanel" id=`panel-${t.name}`')
  expect(root).not.toMatch(/role="tablist"/)
  expect(block(root, "component", "ReportFind")).toMatch(/inject\n    railQuery: string\n    railNarrow: bool\n    closeRailSearch: action/)
})

test("the second root reaches the account, records and identifier extension points", () => {
  expect(root).toMatch(/Preferences\(.*memberships=memberships, enter=enter, canSignOut=!signedOut, signOut=signOut\)/)
  expect(root).toContain("MembershipOption(id=")
  expect(root).toMatch(/ObjectSpace\(.*\)\n\s+LedgerRecords\(\)/)
  expect(block(root, "component", "LedgerRecords")).toMatch(/inject\n    recordType: string\n    retainedRecord: string/)
  expect(root).toContain("Identifier(value=")
})

test("the frame places a root's rail parts without importing them", () => {
  const registry = read("registry.contract")
  expect(reached("registry.contract")).toEqual(["controls.contract", "identity-mark.contract"])
  const rail = block(registry, "component", "FrameRail")
  for (const name of ["railQuery = query", "closeRailSearch = closeMatches", "railNarrow = narrow", "railHead = `rail-head-${space}`",
    "railFind = `rail-find-${space}`", "railHome = `rail-home-${space}`"])
    expect(rail).toContain(name)
  expect(block(registry, "component", "RailSwitcher")).toContain("row portal=railHead")
  expect(block(registry, "component", "RailFind")).toContain("column portal=railFind")
  expect(block(registry, "component", "RailSection")).toContain("column portal=(railQuery.trim() != \"\" ? railFind : railHome)")
  const spaceRail = block(registry, "component", "SpaceRail")
  expect(spaceRail).toContain('if parts.includes("switcher")\n          row id=`rail-head-${space}`')
  expect(spaceRail).toContain('if parts.includes("home")\n              column id=`rail-home-${space}`')
  expect(spaceRail).toContain('parts.includes("find")\n              column id=`rail-find-${space}`')
  expect(spaceRail).toContain('if brand != ""\n          OrgMark(initials="", logo=brand, tone="", size=28)')
  expect(spaceRail).toContain('role=(panels != "" ? "tab" : "button") aria-controls=(panels != "" ? `${panels}${destination.id}` : "")')
  expect(block(registry, "component", "FrameSpaces")).toMatch(/PillSwitch\(.*tid=`tab-\$\{o\.id\}`.* tabs=true, panel=panels, .*rail=true/)
})

test("Studio uses the same extension points with its built-in content", () => {
  const app = read("app.contract")
  expect(app).toContain('FrameRail()\n                RailFind()\n')
  expect(app).toContain('FrameOverview()\n            FrameSpaces(panels="panel-")')
  expect(app).not.toContain('role="tablist"')
  expect(app).toMatch(/keepRecord=rememberRecord\)\n\s+ObjectRecords\(\)/)
  expect(app).toMatch(/Preferences\(.*memberships=\[\], enter=chooseOrganization, canSignOut=\(orgCanSwitch and !identity\.sample\), signOut=signOutFromSettings\)/)
  for (const file of ["work.contract", "designer.contract"])
    expect([file, /WorkspaceFrame\(.*railParts=\[\], brand="", panels=""\)$/m.test(read(file))]).toEqual([file, true])
  const ontology = read("app-ontology.contract")
  expect(block(ontology, "component", "ObjectSpace")).toContain('testId="object-panel-Records"\n                children')
  expect(block(ontology, "component", "ObjectRecords")).toContain("ObjectBrowser(width=recordWidth, initial=recordType")
})

test("the account dialog does not reach into the Work app", () => {
  const account = read("app-account.contract")
  expect(imports(account)).not.toContain("work.contract")
  expect(account).toMatch(/^use EntryList, EntryItem, WorkApp, .* from "\.\/registry\.contract"$/m)
  expect(read("work.contract")).not.toMatch(/^(?:component EntryOption|shape WorkApp|style WorkLink)$/m)
  const preferences = block(account, "component", "Preferences")
  expect(preferences).toContain("if memberships.length > 0\n")
  expect(preferences).toContain("if canSignOut and leaving\n")
  expect(preferences).toContain("else if canSignOut\n")
})

test.skipIf(!process.env.EXACT_CHECKOUT)("the second root stages beside Studio and compiles without a diagnostic", () => {
  const studio = join(import.meta.dir, "..")
  const env = { ...process.env, EXACT_STUDIO_PREBUILT_ONLY: "1", EXACT_STUDIO_EXTRA_ROOT: join(import.meta.dir, "fixtures/second-root") }
  const stage = Bun.spawnSync(["bash", join(studio, "scripts/exact-studio.sh"), "stage"], { cwd: studio, env })
  expect([stage.exitCode, stage.exitCode ? stage.stderr.toString() : ""]).toEqual([0, ""])
  const dir = stage.stdout.toString().trim().split("\n").at(-1)!
  const build = Bun.spawnSync(["bun", "exact.mjs", "contract", "build", "root.contract", "--json"], { cwd: dir, env })
  expect(JSON.parse(build.stdout.toString())).toEqual([])
  expect(build.exitCode).toBe(0)
}, 240000)
