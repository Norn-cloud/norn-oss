import { existsSync, readFileSync, readdirSync, realpathSync } from "node:fs"
import { join, resolve } from "node:path"
import { Schema } from "effect"
import ts from "typescript"
import { appletSpec } from "../exact/generated-model.ts"
import type { OperationsHostOptions } from "./operations-host.ts"
import { runOperationsHost, warnIcons } from "./operations-host.ts"

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,47}$/))
const Label = Schema.String.check(Schema.isPattern(/^\S(?:[^\r\n]{0,78}\S)?$/))
const Zone = Schema.String.check(Schema.makeFilter((value: string) => value === "UTC" || Intl.supportedValuesOf("timeZone").includes(value) || "Choose a time zone such as Africa/Cairo"))
const Duty = Schema.Literals(["author", "publisher", "manager"])
const Workspace = Schema.Struct({
  format: Schema.Literal("norn-workspace/1"), id: Name, name: Label,
  packs: Schema.optionalKey(Schema.Array(Schema.String)), opens: Schema.optionalKey(Name), timezone: Schema.optionalKey(Zone),
  people: Schema.Array(Schema.Struct({ id: Name, name: Label, note: Schema.optionalKey(Label), roles: Schema.Array(Schema.String), studio: Schema.optionalKey(Schema.Array(Duty)) })).check(Schema.isMinLength(1)),
})
const Project = Schema.Struct({ format: Schema.Literal("norn-project/1"), sources: Schema.Array(Schema.String).check(Schema.isMinLength(1)) })
export type WorkspaceFolder = { root: string; id: string; name: string; opens?: string; timezone: string; zoneGap: string; people: readonly { id: string; name: string; note?: string; roles: readonly string[]; studio?: readonly string[] }[]; folders: string[]; sourcePaths: Record<string, string> }

function read<S extends Schema.ConstraintDecoder<unknown>>(schema: S, file: string, excess: "error" | "ignore"): S["Type"] {
  if (!existsSync(file)) throw Error(file + " is missing")
  try { return Schema.decodeUnknownSync(schema, { onExcessProperty: excess })(JSON.parse(readFileSync(file, "utf8"))) }
  catch (error) { throw Error(file + ": " + (error instanceof Error ? error.message : "is not valid")) }
}

function declaredDomain(file: string) {
  const found: { namespace: string; timezone: string }[] = []
  const visit = (node: ts.Node) => {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && node.expression.getText() === "Norn.domain") {
      const [first] = node.arguments
      const texts = Object.fromEntries((first && ts.isObjectLiteralExpression(first) ? [...first.properties] : []).flatMap(entry =>
        ts.isPropertyAssignment(entry) && ts.isStringLiteralLike(entry.initializer) ? [[entry.name.getText(), entry.initializer.text]] : []))
      if (texts.namespace) found.push({ namespace: texts.namespace, timezone: texts.timezone ?? "UTC" })
    }
    ts.forEachChild(node, visit)
  }
  visit(ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true))
  const [domain] = found
  if (!domain || found.length !== 1) throw Error(file + " must declare one Norn.domain with a namespace")
  return domain
}

function companyZone(file: string, declared: string | undefined, zones: ReadonlyMap<string, string>) {
  const [first = "UTC", ...others] = new Set(zones.values()), zoneGap = !declared && others.length ? [...zones].map(([namespace, zone]) => namespace + " " + zone).join(", ") : ""
  const apart = [...zones].filter(([, zone]) => zone !== declared).map(([namespace, zone]) => namespace + " " + zone).join(", ")
  if (zoneGap) console.warn(`${file} needs a "timezone". Until it has one, times are shown in UTC, because its modules use different time zones: ${zoneGap}`)
  if (declared && apart) console.warn(`${file}: times are shown in ${declared}, but these modules decide what today is in another time zone: ${apart}`)
  return { timezone: declared ?? (zoneGap ? "UTC" : first), zoneGap }
}

function projectFiles(folder: string) {
  const { sources } = read(Project, join(folder, "norn.json"), "ignore")
  return [...new Set(sources.flatMap(source => readdirSync(resolve(folder, source), { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")).map(entry => join(entry.parentPath, entry.name))))].sort()
}

export function readWorkspace(path: string): WorkspaceFolder {
  const root = realpathSync(path), { id, name, people, opens, timezone, packs = [] } = read(Workspace, join(root, "workspace.json"), "error")
  if (opens && !people.some(person => person.id === opens)) throw Error(join(root, "workspace.json") + " opens as someone who is not in its people")
  const folders = [root, ...packs.map(pack => realpathSync(resolve(root, pack)))]
  const sourcePaths: Record<string, string> = {}, zones = new Map<string, string>()
  for (const file of folders.flatMap(projectFiles)) {
    const { namespace, timezone: zone } = declaredDomain(file), held = sourcePaths[namespace]
    if (held === file) continue
    if (held) throw Error(`${held} and ${file} both declare the namespace ${namespace}`)
    sourcePaths[namespace] = file
    zones.set(namespace, zone)
  }
  for (const file of folders.map(folder => join(folder, "applet.json")).filter(file => existsSync(file))) {
    try {
      const raw: unknown = JSON.parse(readFileSync(file, "utf8"))
      appletSpec(raw)
      warnIcons(file, raw)
    }
    catch (error) { throw Error(file + ": " + (error instanceof Error ? error.message : "is not valid")) }
  }
  return { root, id, name, people, folders, sourcePaths, ...companyZone(join(root, "workspace.json"), timezone, zones), ...opens ? { opens } : {} }
}

type Place = Pick<OperationsHostOptions, "home" | "port" | "origins" | "root" | "publishWaitSeconds"> & { assets: string }
export function openWorkspace({ id: workspace, name: title, people, sourcePaths, opens, timezone, zoneGap }: WorkspaceFolder, { assets, ...place }: Place) {
  const holding = (duty: string) => people.filter(person => person.studio?.includes(duty)).map(person => person.id)
  return runOperationsHost({ ...place, assets: resolve(assets), definitions: join(import.meta.dir, "../exact"), pages: () => [], revision: () => workspace,
    identity: { kind: "sample" }, users: people.map(({ id, name, note, studio }) => ({ id, name, note: note ?? (studio?.includes("author") ? "build" : ""), workspaceRoles: {}, ...id === opens ? { opens: true } : {} })),
    workspaces: [{ id: workspace, name: title, environmentId: "local", practice: true, sourcePaths, timezone, zoneGap, firstRoles: Object.fromEntries(people.map(({ id, roles }) => [id, [...roles]])),
      studio: { members: people.map(person => person.id), authors: holding("author"), publishers: holding("publisher"), managers: holding("manager") } }] })
}
