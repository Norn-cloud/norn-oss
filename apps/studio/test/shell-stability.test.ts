import { expect, test } from "bun:test"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { workNavigation } from "../exact/workspace-navigation.ts"

const dir = join(import.meta.dir, "../exact")
const read = (file: string) => readFileSync(join(dir, file), "utf8")
const contracts = readdirSync(dir).filter(file => file.endsWith(".contract"))
const declared = (file: string, kind: string) => [...read(file).matchAll(new RegExp(`^${kind} (\\w+)`, "gm"))].map(m => m[1])

test("the shell exports the names other apps compose", () => {
  expect(declared("shell.contract", "component")).toEqual(["Skeleton", "SkeletonLine", "SkeletonBlock", "SkeletonHeader", "SkeletonRows",
    "SkeletonTiles", "SkeletonTable", "SkeletonChart", "SkeletonPage", "PageHeader", "PageNotice", "ShellState", "ShellBoot", "Identifier"])
  expect(declared("shell.contract", "style")).toEqual(["NoticeCard", "PageCanvas"])
  expect(declared("action.contract", "component")).toEqual(["ActionStatus", "ActionConfirm", "ActionReceipt", "ActionRefusal"])
  expect(declared("action.contract", "fn")).toEqual(["shortHash", "actionTone", "actionTitle", "actionNext", "actionRetry"])
  for (const name of ["WorkspaceFrame", "FrameMain", "FrameRail", "FrameOverview", "RailDock", "SpaceRail", "MobileBar", "MobileApplets", "OrgTrigger",
    "RailSwitcher", "RailFind", "RailSection", "FrameSpaces", "EntryOption"])
    expect(declared("registry.contract", "component")).toContain(name)
  expect(declared("registry.contract", "shape")).toContain("WorkApp")
  expect(declared("registry.contract", "style")).toContain("WorkLink")
  expect(declared("app-account.contract", "component")).toContain("Preferences")
  expect(declared("app-account.contract", "shape")).toContain("MembershipOption")
  expect(declared("app-ontology.contract", "component")).toEqual(expect.arrayContaining(["ObjectSpace", "ObjectRecords"]))
  expect(declared("work.contract", "component")).toContain("WorkInbox")
})

test("one skeleton set and one action set, with no second copy", () => {
  expect(existsSync(join(dir, "app-state.contract"))).toBe(false)
  for (const file of contracts) {
    const source = read(file)
    expect([file, /\b(?:ShellLoading|LoadingRows)\(/.test(source)]).toEqual([file, false])
    if (file !== "shell.contract") expect([file, /^component (?:Skeleton\w*|PageHeader|PageNotice|ShellState)\b/m.test(source)]).toEqual([file, false])
    if (file !== "action.contract") expect([file, /^(?:fn shortHash|component Action\w+)\b/m.test(source)]).toEqual([file, false])
  }
})

test("the shell does not swap for a loading screen when identity or access is asked again", () => {
  const app = read("app.contract")
  const derive = (name: string) => new RegExp(`^  derive ${name} = (.*)$`, "m").exec(app)![1]!
  expect(derive("identityShown")).not.toContain("pending(")
  expect(derive("bookShown")).not.toContain("pending(")
  expect(derive("agentReady")).toStartWith("identityReady and")
  expect(derive("identityReady")).toContain("!pending(identity)")
  expect(derive("scoped")).not.toContain("pending(")
  expect(app).not.toMatch(/^\s+(?:if|else if) pending\(identity\)/m)
  expect(app.match(/ShellBoot\(/g)?.length).toBe(2)
  expect(app).toContain("if !painted and !failed(identity)\n        ShellBoot(")
  expect(app).toContain("loading=!current(pages)")
})

test("every workspace renders through the one frame, and only the frame places the rail and mobile chrome", () => {
  for (const file of contracts) {
    const source = read(file)
    for (const part of ["RailDock", "SpaceRail", "MobileBar", "MobileApplets"])
      expect([file, part, source.includes(`${part}(`)]).toEqual([file, part, file === "registry.contract"])
  }
  for (const file of ["app.contract", "work.contract", "designer.contract"])
    expect([file, read(file).match(/\bWorkspaceFrame\(/g)?.length]).toEqual([file, 1])
  expect(read("app.contract")).not.toContain("letter-spacing")
})

test("the Work list loads inside its scroller and keeps the previous rows through a refetch", () => {
  const work = read("work.contract")
  expect(work).toContain('scroll flex=1 min-height=0 min-width=0 testId="work-list" aria-busy=(!current(board))\n            if !ready\n              WorkLoadingRows(')
  expect(work).toContain("derive ready = current(board) or (seen == app.id and !failed(board))")
  expect(work).toContain('scroll flex=1 min-height=0 aria-busy=(!current(inboxes))\n              if !current(inboxes)\n                WorkLoadingRows(')
  expect(work.match(/text "My work"/g)?.length).toBe(1)
  expect(work).toContain('text (group.id == "inbox" ? orgName : group.title)')
  for (const file of ["shell.contract", "app-frame.contract", "app-data.contract"])
    expect([file, read(file).includes("letter-spacing")]).toEqual([file, false])
})

test("the boot frame and the rail share their width tokens", () => {
  const widths = 'width=(narrow ? "rail.slim" : "rail.wide")'
  expect(read("registry.contract")).toContain(widths)
  expect(read("shell.contract")).toContain(widths)
  expect(read("app.forma")).toMatch(/rail\.slim: length = 48px\n\s+rail\.wide: length = 224px/)
})

test("an app passes its pages to workNavigation and lands on the attention queue", () => {
  const page = (id: string, space: string) => ({ id, title: id, accent: "indigo", space, icon: "list" })
  const model = workNavigation([page("claims", "Finance"), page("refunds", "Finance"), page("visits", "Field")], true)
  expect(model.spaces.map(space => space.id)).toEqual(["inbox", "group-claims", "group-visits", "studio"])
  expect(model.workspaces.map(space => [space.id, space.home])).toEqual([["inbox", "@inbox"], ["group-claims", "claims"], ["group-visits", "visits"]])
  expect(model.workspaces[0]!.pages.map(item => item.id)).toEqual(["@inbox", "claims", "refunds", "visits"])
  expect(readFileSync(join(dir, "operations.ts"), "utf8")).toContain('workHome: workApps.length ? "@inbox" : ""')
})
