import { describe, expect, test } from "bun:test"
import { chmodSync, cpSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { cashCount } from "../exact/cash-count.ts"
import { receivables } from "../exact/receivables.ts"
import { declaredPage } from "../scripts/work-admission.ts"
import { checkPackPages } from "../scripts/studio-compile.ts"
import { addPack, studioPacks } from "../scripts/studio-packs.ts"
import { blank, makeDesign } from "../scripts/studio-project.ts"
import { exportStudioApp, importStudioApp } from "../scripts/studio-transfer.ts"
import { domainPath, packIds, screenPath, workModule, workModules } from "../scripts/work-sources.ts"

const studioRoot = resolve(import.meta.dir, "..")
const studioExact = join(studioRoot, "exact")

function withWorkspace<T>(run: (ctx: { root: string; dir: string; outside: string }) => T): T {
  const base = mkdtempSync(join(tmpdir(), "work-sources-test-"))
  const root = join(base, "project")
  const dir = join(root, "definitions")
  const outside = join(base, "outside")
  mkdirSync(dir, { recursive: true })
  mkdirSync(outside, { recursive: true })
  cpSync(join(studioRoot, "norn.json"), join(root, "norn.json"))
  cpSync(join(studioRoot, "packs"), join(root, "packs"), { recursive: true })
  try {
    return run({ root, dir, outside })
  } finally {
    rmSync(base, { recursive: true, force: true })
  }
}

function readJson(path: string) {
  return JSON.parse(readFileSync(path, "utf8"))
}

function writeJson(path: string, value: unknown) {
  writeFileSync(path, JSON.stringify(value, null, 2) + "\n")
}

describe("Studio manifest-driven module discovery", () => {
  test("discovers declared app pack modules and resolves domain and screen paths", () => {
    const discovered = workModules(studioExact)
    expect(discovered.map(item => item.id)).toEqual(["receivables", "cash-count"])
    const rec = workModule(studioExact, "receivables", receivables)
    expect(rec.packId).toBe("app-receivables")
    expect(rec.namespace).toBe("receivables")
    expect(rec.source).toBe("Receivable")
    expect(rec.file).toBe("receivables")
    expect(rec.screen).toBe("receivables")
    expect(rec.imports).toEqual(["open_receivable", "record_report", "record_credit", "correct_credit"])
    expect(rec.setup).toEqual([])
    expect(domainPath(studioExact, "receivables")).toBe(rec.domainPath)
    expect(screenPath(studioExact, "receivables")).toBe(rec.screenPath)

    const cash = workModule(studioExact, "cash-count", cashCount)
    expect(cash.packId).toBe("app-cash-count")
    expect(cash.namespace).toBe("treasury")
    expect(cash.source).toBe("CashAccount")
    expect(cash.file).toBe("cash-desk")
    expect(cash.screen).toBe("cash-count")
    expect(cash.imports).toEqual([])
    expect(cash.setup).toEqual(["register_account"])
    expect(domainPath(studioExact, "cash-desk")).toBe(cash.domainPath)
    expect(screenPath(studioExact, "cash-count")).toBe(cash.screenPath)
    expect(domainPath(studioExact, "purchasing")).toBe(join(studioExact, "purchasing.norn.ts"))
    expect(domainPath(studioExact, "drawer")).toBe(join(studioExact, "drawer.norn.ts"))

    expect(declaredPage(studioExact, receivables).source).toBe("receivables.Receivable")
    expect(declaredPage(studioExact, cashCount).source).toBe("treasury.CashAccount")
    expect(studioPacks(studioExact).map(pack => pack.id).sort()).toEqual(["app-cash-count", "app-leave", "app-receivables"])
  })

  test("preserves admission of older app-receivables and app-cash-count copies without module metadata", () => {
    withWorkspace(({ root, dir }) => {
      for (const packId of ["app-receivables", "app-cash-count"]) {
        const manifestPath = join(root, "packs", packId, "studio.json")
        const manifest = readJson(manifestPath)
        delete manifest.module
        writeJson(manifestPath, manifest)
      }
      const rec = workModule(dir, "receivables", receivables)
      const cash = workModule(dir, "cash-count", cashCount)
      expect(rec.source).toBe("Receivable")
      expect(rec.file).toBe("receivables")
      expect(rec.imports).toEqual(["open_receivable", "record_report", "record_credit", "correct_credit"])
      expect(rec.setup).toEqual([])
      expect(cash.source).toBe("CashAccount")
      expect(cash.file).toBe("cash-desk")
      expect(cash.imports).toEqual([])
      expect(cash.setup).toEqual(["register_account"])
      expect(domainPath(dir, "cash-desk")).toBe(cash.domainPath)
      expect(domainPath(dir, "receivables")).toBe(rec.domainPath)
      expect(declaredPage(dir, receivables).actions.length).toBe(10)
      expect(declaredPage(dir, cashCount).actions.length).toBe(5)
      const packs = studioPacks(dir)
      expect(packs.length).toBe(3)
      const blueprint = blank()
      for (const pack of packs) addPack(blueprint, pack)
      const pages = [
        { id: "receivables", source: "receivables.Receivable" },
        { id: "cash-count", source: "treasury.CashAccount" },
        { id: "time-off", source: "company_leave.Record" },
        { id: "leave-decisions", source: "company_leave.Record" },
      ]
      expect(() => checkPackPages(dir, blueprint, pages)).not.toThrow()
      const cashExport = exportStudioApp(makeDesign("cash-count", "Cash count", "Finance", ""))
      expect(importStudioApp(cashExport, { id: "cash-count", title: "Till", space: "Finance", existingIds: [], existingSources: [] }, [], dir).kind).toBe("cash-count")

      const cashScreen = join(root, "packs/app-cash-count/exact/cash-count.screen.ts")
      const originalScreen = readFileSync(cashScreen, "utf8")
      writeFileSync(
        cashScreen,
        originalScreen.replace(
          'UI.interaction("treasury.register_account", "setup", "queue")',
          'UI.interaction("treasury.register_account", "record", "record")',
        ),
      )
      expect(() => declaredPage(dir, cashCount)).toThrow(/Mismatched action origin/)
    })
  })

  test("discovers source-v2 app packs from norn-packs.lock.json and honors basePacks and screen overrides", () => {
    withWorkspace(({ root, dir }) => {
      const manifest = readJson(join(root, "norn.json"))
      writeJson(join(root, "norn.json"), { ...manifest, sources: [] })
      writeJson(join(root, "norn-packs.lock.json"), {
        format: "norn-pack-lock/2",
        packs: {
          "app-cash-count": { target: "packs/app-cash-count", packKind: "source-v2" },
          "app-receivables": { target: "packs/app-receivables" },
        },
      })
      expect(packIds(dir)).toEqual(["app-cash-count"])
      expect(workModules(dir).map(item => item.id)).toEqual(["cash-count"])
      expect(() => workModule(dir, "receivables", receivables)).toThrow(/Unregistered application/)
      expect(() => domainPath(dir, "receivables")).toThrow(/Unknown domain source/)

      const screenFrom = join(root, "packs/app-cash-count/exact/cash-count.screen.ts")
      const screenTo = join(root, "packs/app-cash-count/exact/till.screen.ts")
      renameSync(screenFrom, screenTo)
      const cashStudioPath = join(root, "packs/app-cash-count/studio.json")
      const cashStudio = readJson(cashStudioPath)
      cashStudio.module.screen = "till"
      writeJson(cashStudioPath, cashStudio)
      expect(screenPath(dir, "cash-count")).toBe(screenTo)
      expect(declaredPage(dir, cashCount).id).toBe("cash-count")

      writeJson(join(root, "norn.json"), { ...manifest, sources: [], basePacks: ["packs/app-cash-count"] })
      expect(packIds(dir)).toEqual([])
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/Unregistered application/)
    })
  })

  test("rejects undeclared packs, forged adapters, excess module fields and records module metadata", () => {
    withWorkspace(({ root, dir }) => {
      const manifest = readJson(join(root, "norn.json"))
      writeJson(join(root, "norn.json"), { ...manifest, sources: ["packs/app-leave/src"] })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/Unregistered application/)
      expect(() => domainPath(dir, "cash-desk")).toThrow(/Unknown domain source/)
      expect(() => domainPath(dir, "leave")).toThrow(/Unknown domain source/)

      writeJson(join(root, "norn.json"), manifest)
      expect(() => workModule(dir, "cash-count", { ...cashCount, actions: [...cashCount.actions, "treasury.extra"] }))
        .toThrow(/Unregistered application/)
      expect(() => workModule(dir, "cash-count", { ...cashCount, roles: [...cashCount.roles, "admin"] }))
        .toThrow(/Unregistered application/)
      expect(() => workModule(dir, "cash-count", { ...cashCount, namespace: "other" }))
        .toThrow(/Unregistered application/)
      expect(() => declaredPage(dir, { ...cashCount, id: "custom" }))
        .toThrow(/Unregistered application/)

      const customDir = join(root, "packs/app-custom")
      mkdirSync(join(customDir, "src"), { recursive: true })
      mkdirSync(join(customDir, "exact"), { recursive: true })
      writeJson(join(customDir, "norn.json"), { format: "norn-project/1", name: "app-custom", sources: ["src"] })
      writeJson(join(customDir, "studio.json"), {
        format: "norn-studio-pack/1",
        summary: "Custom",
        object: { source: "custom", name: "Custom", kind: "custom", model: { fields: [], roles: [], rules: [], steps: [], initial: "" }, bindings: {} },
        apps: [{ source: "custom", id: "custom", title: "Custom", space: "Work", size: 8, accent: "indigo", destinations: {}, pipeline: null }],
        module: { source: "Item", file: "custom", imports: [], setup: [] },
      })
      writeFileSync(join(customDir, "src/custom.norn.ts"), 'import { Norn } from "@norn/authoring/v2"\nexport const custom = Norn.domain({ namespace: "custom", version: "1.0.0", scope: ["org", "environment"] })\n')
      writeJson(join(root, "norn.json"), { ...manifest, sources: [...manifest.sources, "packs/app-custom/src"] })
      expect(() => workModules(dir)).toThrow()
      expect(() => workModule(dir, "custom")).toThrow(/Unregistered application/)
      writeJson(join(root, "norn.json"), manifest)
      rmSync(customDir, { recursive: true, force: true })

      const leaveStudioPath = join(root, "packs/app-leave/studio.json")
      const leaveStudio = readJson(leaveStudioPath)
      writeJson(leaveStudioPath, {
        ...leaveStudio,
        module: { source: "Record", file: "leave", imports: [], setup: [] },
      })
      expect(() => workModules(dir)).toThrow(/cannot declare a native module/)
      expect(() => studioPacks(dir)).toThrow(/cannot declare a native module/)
      writeJson(leaveStudioPath, leaveStudio)

      const cashStudioPath = join(root, "packs/app-cash-count/studio.json")
      const cashStudio = readJson(cashStudioPath)
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, extra: true } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow()
    })
  })

  test("rejects path traversal, symlink escapes, executables and interpreter headers", () => {
    withWorkspace(({ root, dir, outside }) => {
      const cashStudioPath = join(root, "packs/app-cash-count/studio.json")
      const cashStudio = readJson(cashStudioPath)

      expect(() => domainPath(dir, "../packs/app-cash-count/src/cash-desk")).toThrow(/Unknown domain source/)
      expect(() => workModule(dir, "../cash-count")).toThrow(/Unregistered application/)
      expect(() => screenPath(dir, "../cash-count")).toThrow(/Unregistered application/)

      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, file: "../app-receivables/src/receivables" } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow()
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, screen: "../screen" } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow()
      writeJson(cashStudioPath, cashStudio)

      const domainFile = join(root, "packs/app-cash-count/src/cash-desk.norn.ts")
      const originalDomain = readFileSync(domainFile, "utf8")
      chmodSync(domainFile, 0o755)
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/regular files/)
      chmodSync(domainFile, 0o644)

      writeFileSync(domainFile, "#!/usr/bin/env bun\n" + originalDomain)
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/interpreter launcher/)
      writeFileSync(domainFile, originalDomain)

      const outsideDomain = join(outside, "cash-desk.norn.ts")
      writeFileSync(outsideDomain, originalDomain)
      rmSync(domainFile)
      symlinkSync(outsideDomain, domainFile)
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/symbolic links/)
      rmSync(domainFile)
      writeFileSync(domainFile, originalDomain)

      const screenFile = join(root, "packs/app-cash-count/exact/cash-count.screen.ts")
      const originalScreen = readFileSync(screenFile, "utf8")
      const outsideScreen = join(outside, "cash-count.screen.ts")
      writeFileSync(outsideScreen, originalScreen)
      rmSync(screenFile)
      symlinkSync(outsideScreen, screenFile)
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/symbolic links/)
      rmSync(screenFile)
      writeFileSync(screenFile, originalScreen)

      const outsideLock = join(outside, "lock.json")
      writeJson(outsideLock, { format: "norn-pack-lock/2", packs: {} })
      const lockPath = join(root, "norn-packs.lock.json")
      symlinkSync(outsideLock, lockPath)
      expect(() => workModules(dir)).toThrow(/regular files/)
      rmSync(lockPath)

      writeJson(lockPath, {
        format: "norn-pack-lock/2",
        packs: { "app-cash-count": { target: "../elsewhere", packKind: "source-v2" } },
      })
      expect(() => workModules(dir)).toThrow(/packs\/<id>/)
      rmSync(lockPath)

      const outsidePack = join(outside, "app-cash-count")
      cpSync(join(root, "packs/app-cash-count"), outsidePack, { recursive: true })
      rmSync(join(root, "packs/app-cash-count"), { recursive: true, force: true })
      symlinkSync(outsidePack, join(root, "packs/app-cash-count"))
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/symbolic links/)
    })
  })

  test("rejects namespace, scope, entity, action origin and file collision tampering", () => {
    withWorkspace(({ root, dir }) => {
      const cashStudioPath = join(root, "packs/app-cash-count/studio.json")
      const cashStudio = readJson(cashStudioPath)
      const cashDomainPath = join(root, "packs/app-cash-count/src/cash-desk.norn.ts")
      const cashDomain = readFileSync(cashDomainPath, "utf8")

      writeJson(cashStudioPath, {
        ...cashStudio,
        object: { ...cashStudio.object, source: "other" },
        apps: cashStudio.apps.map((app: Record<string, unknown>) => ({ ...app, source: "other" })),
      })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/namespace/)
      writeJson(cashStudioPath, cashStudio)

      writeFileSync(cashDomainPath, cashDomain.replace('namespace: "treasury"', 'namespace: "other"'))
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/namespace/)
      writeFileSync(cashDomainPath, cashDomain)

      writeFileSync(cashDomainPath, cashDomain.replace('scope: ["org", "environment"]', 'scope: ["org"]'))
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/scope/)
      writeFileSync(cashDomainPath, cashDomain)

      writeFileSync(cashDomainPath, cashDomain.replace('id: "register_account",', 'id: "register_account", scope: ["org"],'))
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/Action scope/)
      writeFileSync(cashDomainPath, cashDomain)

      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, source: "MissingAccount" } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/source object/)
      writeJson(cashStudioPath, cashStudio)

      writeFileSync(cashDomainPath, cashDomain.replace("export const CashAccount =", "const CashAccount ="))
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/source object/)
      writeFileSync(cashDomainPath, cashDomain)

      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, setup: [] } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/action origins/)
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, setup: ["register_account", "open_shift"] } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/action origins/)
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, imports: ["register_account"], setup: [] } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/import adapter/)
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, setup: ["register_account", "register_account"] } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/unique and disjoint/)
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, setup: ["unknown_action"] } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/registered adapter/)
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, file: "missing" } })
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/source file is missing/)
      writeJson(cashStudioPath, cashStudio)

      const recStudioPath = join(root, "packs/app-receivables/studio.json")
      const recStudio = readJson(recStudioPath)
      writeJson(recStudioPath, {
        ...recStudio,
        module: { ...recStudio.module, setup: ["open_receivable"] },
      })
      expect(() => workModule(dir, "receivables", receivables)).toThrow(/unique and disjoint/)
      writeJson(recStudioPath, recStudio)

      writeFileSync(
        cashDomainPath,
        cashDomain + '\nexport const smuggled = Norn.action(treasury, { id: "smuggled_action", produces: { account: CashAccount } })\n',
      )
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/actions do not match registered adapter/)
      writeFileSync(cashDomainPath, cashDomain)

      const noModule = { ...cashStudio }
      delete noModule.module
      writeJson(cashStudioPath, noModule)
      const extraSource = join(root, "packs/app-cash-count/src/extra.norn.ts")
      writeFileSync(extraSource, "export const helper = 1\n")
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/Declare module\.file/)
      writeJson(cashStudioPath, cashStudio)
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow(/unbound typed source/)
      rmSync(extraSource)
      writeJson(cashStudioPath,{...cashStudio,module:{...cashStudio.module,source:"CashCount"}})
      expect(() => workModule(dir,"cash-count",cashCount)).toThrow(/source object does not match/)
      const preview=join(root,"packs/app-cash-count/src/drawer.norn.ts")
      renameSync(cashDomainPath,preview)
      writeJson(cashStudioPath,{...cashStudio,module:{...cashStudio.module,file:"drawer"}})
      expect(() => workModule(dir,"cash-count",cashCount)).toThrow(/reserved by Studio/)
      renameSync(preview,cashDomainPath)
      writeJson(cashStudioPath, cashStudio)

      const renamed = join(root, "packs/app-cash-count/src/receivables.norn.ts")
      renameSync(cashDomainPath, renamed)
      writeJson(cashStudioPath, { ...cashStudio, module: { ...cashStudio.module, file: "receivables" } })
      expect(() => workModules(dir)).toThrow(/Duplicate app pack module identity/)
      expect(() => domainPath(dir, "receivables")).toThrow(/Duplicate app pack module identity/)
      renameSync(renamed, cashDomainPath)
      writeJson(cashStudioPath, cashStudio)

      rmSync(join(root, "packs/app-cash-count/exact/cash-count.screen.ts"))
      expect(() => workModule(dir, "cash-count", cashCount)).toThrow()
    })
  })
})
