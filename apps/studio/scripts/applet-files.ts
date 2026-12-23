import { existsSync, readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fittedApplet, memberModel, UnknownEntry, type AppletSpec } from "../exact/generated-model.ts"
import { generatedPages } from "../exact/work-generated.ts"

export type AppletFile = { file: string; raw: unknown }

export function appletFiles(sources: readonly string[]): AppletFile[] {
  const files = new Set(sources.flatMap(source => [join(dirname(source), "applet.json"), join(dirname(source), "..", "applet.json")]))
  return [...files].filter(file => existsSync(file)).map(file => {
    try { return { file, raw: JSON.parse(readFileSync(file, "utf8")) } }
    catch (cause) { throw Error(file + ": is not valid JSON", { cause }) }
  })
}

export function fittedApplets(files: readonly AppletFile[], artifacts: readonly unknown[]): { specs: AppletSpec[]; problems: string[]; missing: string[] } {
  const fitted = files.map(({ file, raw }) => {
    try { return fittedApplet(raw, artifacts) }
    catch (cause) { throw Error(file + ": " + (cause instanceof Error ? cause.message : "is not a valid applet"), { cause }) }
  })
  const problems = fitted.flatMap(({ problems }) => problems), said = (list: readonly Error[]) => [...new Set(list.map(problem => problem.message))]
  return { specs: fitted.map(({ spec }) => spec), problems: said(problems), missing: said(problems.filter(problem => !(problem instanceof UnknownEntry && problem.cosmetic))) }
}

export type OpenPage = { id: string; type: string; title: string }

export function openPages(files: readonly AppletFile[], artifacts: readonly unknown[], roles: readonly string[]): OpenPage[] {
  return generatedPages(memberModel(artifacts, roles, "review", fittedApplets(files, artifacts).specs)).flatMap(({ page, problem }) => problem ? [] : [{ id: page.id, type: page.source, title: page.title }])
}

export function pageProblems(files: readonly AppletFile[], artifacts: readonly unknown[], people: readonly (readonly string[])[]): string[] {
  const { specs, missing } = fittedApplets(files, artifacts)
  const held = [...new Map(people.map(roles => [[...roles].sort().join(), roles])).values()]
  return [...new Set([...missing, ...held.flatMap(roles => generatedPages(memberModel(artifacts, roles, "review", specs)).flatMap(({ page, problem }) => problem ? [page.title + ": " + problem] : []))])]
}
