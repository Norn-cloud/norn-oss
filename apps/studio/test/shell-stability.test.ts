import { expect, test } from "bun:test"
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { recordInitials } from "../exact/work-items.ts"
import { landing, workNavigation } from "../exact/workspace-navigation.ts"

const dir = join(import.meta.dir, "../exact")
const read = (file: string) => readFileSync(join(dir, file), "utf8")
const contracts = readdirSync(dir).filter(file => file.endsWith(".contract"))
const declared = (file: string, kind: string) => [...read(file).matchAll(new RegExp(`^${kind} (\\w+)`, "gm"))].map(m => m[1])

test("the shell exports the names other apps compose", () => {
  expect(declared("shell.contract", "component")).toEqual(["Skeleton", "SkeletonLine", "SkeletonBlock", "SkeletonHeader", "SkeletonRows",
    "SkeletonTiles", "SkeletonTable", "SkeletonChart", "SkeletonPage", "PageHeader", "PageNotice", "ShellState", "ShellBoot", "Identifier"])
  expect(declared("shell.contract", "style")).toEqual(["NoticeCard", "PageCanvas"])
  expect(declared("action.contract", "component")).toEqual(["ActionStatus", "ActionConfirm", "ReceiptLine", "ActionToast", "ActionReceipt", "ActionRefusal"])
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

test("an address opened by one person never opens for the next", () => {
  const app = read("app.contract")
  expect(app).toContain('state routeOwner = "" persist window')
  expect(app).toContain('derive foreignRoute = ownerKnown and routeOwner != "" and routeOwner != identity.owner')
  expect(app).toContain("derive painted = mounted and !foreignRoute and !clearing")
  const claim = /^  action claimRoute\n([\s\S]*?)^  task /m.exec(app)![1]!
  expect(claim).toContain('if routeOwner != ""\n      clearLostWorkspace()\n      resetSessionView()')
  expect(/^  action clearLostWorkspace\n([\s\S]*?)^  task /m.exec(app)![1]).toContain('nav = open(nav, "/")')
})

test("signing out or losing access in one tab clears every other tab", () => {
  const app = read("app.contract")
  expect(app).toContain("state sessionNotice = 0 persist\n")
  expect(app).toContain("derive signOutHeard = noticePending and sessionNotice % 2 == 1 and !identity.signedOut")
  expect(app).toContain("derive clearing = signOutHeard or (rechecking and pending(identity))")
  const body = (name: string) => new RegExp(`^  action ${name}(?:\\(.*\\))?\\n((?:    .*\\n)+)`, "m").exec(app)![1]!
  expect(body("leaveSession")).toStartWith("    announce(leaving)\n")
  expect(body("switchAccount")).toContain('leaving = target == ""')
  expect(body("loseAccess")).toContain("announce(presence.signedOut)")
  expect(body("hearNotice")).toContain("refresh identity")
  expect(app).toContain("task watchAccount when awake and guarded\n    every(15000, askAccount)")
  expect(app).toContain("task wake when awake and slept")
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
  expect(work).toContain('text (compact ? t("My work") : t("Waiting for you"))')
  expect(work).toContain('text (group.id == "inbox" ? navTerm(group.title, "") : group.title)')
  for (const file of ["shell.contract", "app-frame.contract", "app-data.contract"])
    expect([file, read(file).includes("letter-spacing")]).toEqual([file, false])
})

test("the boot frame and the rail share their width tokens", () => {
  const widths = 'width=(narrow ? "rail.slim" : "rail.wide")'
  expect(read("registry.contract")).toContain(widths)
  expect(read("shell.contract")).toContain(widths)
  expect(read("app.forma")).toMatch(/rail\.slim: length = 60px\n\s+rail\.wide: length = 256px/)
})

test("the sidebar opens wide everywhere and one saved choice collapses it", () => {
  const app = read("app.contract")
  expect(app).toContain("state railCollapsed = false persist")
  expect(app).toContain("derive slim = floating ? !peeking : railCollapsed")
  expect(app).not.toMatch(/state (?:narrow|sidebarOpen) /)
  expect(app.match(/narrow=slim/g)?.length).toBe(5)
})

test("the top switcher shows only while the sidebar hides the same pages", () => {
  expect(read("work.contract")).toContain('if !compact and (narrow or floating) and group.id != "inbox"')
  expect(read("designer.contract")).toContain("if panel.apps.length > 0 and !tabsBelow and !compact and (narrow or floating)")
  expect(read("designer.contract")).toContain("derive tabsBelow = panel.apps.length > 0 and (narrow or floating)")
})

test("the sidebar names its own pages in the reader's language and leaves authored apps alone", () => {
  const registry = read("registry.contract")
  const term = registry.match(/^fn navTerm\(raw: string, owner: string\): string = (.*)$/m)![1]!
  expect(term.startsWith('owner.startsWith("work-") ? raw : ')).toBe(true)
  const labels = [...term.matchAll(/raw == "([^"]+)" \? t\("([^"]+)"\)/g)]
  expect(labels.every(([, raw, shown]) => raw === shown)).toBe(true)
  const named = new Set(labels.map(([, raw]) => raw))
  const editor = readFileSync(join(import.meta.dir, "../scripts/studio-editor.ts"), "utf8")
  const tools = [...editor.matchAll(/\btool\("\w+","([^"]+)"/g)].map(([, label]) => label!)
  expect(tools.length).toBeGreaterThan(15)
  expect(tools.filter(label => !named.has(label))).toEqual([])
})

test("every build keeps one app id, so saved choices survive a release", () => {
  const script = readFileSync(join(import.meta.dir, "../scripts/exact-studio.sh"), "utf8")
  expect(script).toMatch(/^bundle_id=\$\{EXACT_STUDIO_ID:-org\.example\.norn\.studio\}$/m)
  expect(script).toContain('createApp(path,{title:"Norn Studio",id})')
  expect(script).toContain('--name "Norn Studio" --bundle-id "$bundle_id"')
})

test("adjacent spaces never share an icon", () => {
  const page = (id: string, space: string) => ({ id, title: id, accent: "indigo", space, icon: "list" })
  const { spaces } = workNavigation([page("a", "One"), page("b", "Two"), page("c", "Three")], true)
  expect(new Set(spaces.map(space => space.icon)).size).toBe(spaces.length)
})

test("an app passes its pages to workNavigation and lands on the attention queue", () => {
  const page = (id: string, space: string) => ({ id, title: id, accent: "indigo", space, icon: "list" })
  const model = workNavigation([page("claims", "Finance"), page("refunds", "Finance"), page("visits", "Field")], true)
  expect(model.spaces.map(space => space.id)).toEqual(["inbox", "group-claims", "group-visits", "studio"])
  expect(model.workspaces.map(space => [space.id, space.home])).toEqual([["inbox", "@inbox"], ["group-claims", "claims"], ["group-visits", "visits"]])
  expect(model.workspaces[0]!.pages.map(item => item.id)).toEqual(["@inbox", "claims", "refunds", "visits"])
  expect(landing(model.workspaces, 3)).toBe("@inbox")
  expect(landing([{ home: "till" }, ...model.workspaces.slice(1)], 1)).toBe("till")
  expect(landing(workNavigation([], false).workspaces, 0)).toBe("")
})

test("bottom tabs wrap long page names instead of cutting them", () => {
  const tabs = /^component MobilePages$[\s\S]*?(?=^shape )/m.exec(read("registry.contract"))![0]
  expect(tabs).toContain('overflow-wrap="anywhere"')
  expect(tabs).not.toContain("ellipsis")
  expect(tabs).not.toContain("nowrap")
})

test("shell controls name their target through the translation table", () => {
  expect(read("registry.contract")).not.toMatch(/aria-label=`(?:Open|Go to|Return to) /)
})

test("initials skip the Arabic article", () => {
  expect(recordInitials("المطالبات المستحقة")).toBe("مم")
  expect(recordInitials("الأوامر")).toBe("أ")
  expect(recordInitials("ألوان الشرق")).toBe("أش")
  expect(recordInitials("Northwind Trading")).toBe("NT")
})

test("a space never borrows the icon of an app inside it", () => {
  const { spaces } = workNavigation([{ id: "receivables", title: "Receivables", accent: "indigo", space: "Finance", icon: "spaces" }], true)
  expect(spaces.map(space => space.icon)).not.toContain("spaces")
  const plain = workNavigation([{ id: "receivables", title: "Receivables", accent: "indigo", space: "Finance", icon: "chart" }], true)
  expect(plain.spaces.map(space => space.icon)).not.toContain("chart")
})

test("every Studio page has its own address and unsaved edits hold their place", () => {
  const app = read("app.contract"), designer = read("designer.contract")
  for (const route of ["/studio/company/:section", "/studio/company/:section/:item", "/studio/apps/:app/:section", "/studio/apps/:app/:section/:item"])
    expect(app).toContain(`"${route}"`)
  for (const place of ["app", "section", "item"]) expect(designer).not.toMatch(new RegExp(`^  state ${place} =`, "m"))
  expect(designer).toContain("derive holding = sending or edited.length > 0")
  expect(designer).toContain("derive strayed = holding and")
  expect(designer).toContain('testId="studio-elsewhere"')
})

test("built-in workspace names are translated and company names are not", () => {
  const app = read("app.contract")
  expect(app).toContain('id == "inbox" and label == "My work" ? t("My work") : id == "studio" and label == "Studio" ? t("Studio") : label')
  expect(app).not.toContain("spaces=identity.spaces")
})

test("diagram controls take their own row", () => {
  const flow = read("flow.contract")
  const controls = flow.slice(0, flow.indexOf('aria-label="Canvas controls"')).split("\n").slice(-2).join("\n")
  expect(controls).not.toContain("absolute")
})

test("the sidebar names a group only when none of its pages does, and never lists a one-page app twice", () => {
  const registry = read("registry.contract")
  expect(registry).toContain("pin.pageIds.length > 1 and !namesItself(pin, items))")
  expect(registry).toContain("(item.owner == owner and !single.includes(owner))")
  expect(registry).toContain("for item in items.filter(item => !single.includes(item.owner))")
})

test("on a phone, tabs that do not fit scroll on one track and hold the chosen one in view", () => {
  const pills = /^component PillSwitch\n([\s\S]*?)^style /m.exec(read("registry.contract"))![1]!
  expect(pills).toContain("derive strip = tabs and tall and items.length <= 6")
  expect(pills).toContain('overflow-x=(strip ? "auto" : "hidden")')
  expect(pills).toContain('scroll-snap-type=(held ? "x mandatory" : "none")')
  expect(pills).toContain('scroll-snap-align=(held and selected == o.id ? "center" : "none")')
  expect(pills).not.toContain("flex-wrap")
})

test("a sidebar tile shows its name, in two lines at most, three across unless a word is too long", () => {
  const registry = read("registry.contract")
  expect(registry).toContain("derive tile = tileWidth(pins.map(pin => navTerm(pin.label, pin.id)))")
  expect(registry).toMatch(/PinMark\(pin=pin\)\n\s+if !narrow\n\s+text navTerm\(pin\.label, pin\.id\).* line-clamp=2 /)
})
