import { existsSync, readFileSync, readdirSync, realpathSync } from "node:fs"
import { join, resolve } from "node:path"
import { Schema } from "effect"
import ts from "typescript"
import { fittedApplet, UnknownEntry } from "../exact/generated-model.ts"
import type { OperationsHostOptions } from "./operations-host.ts"
import { runOperationsHost, warnIcons } from "./operations-host.ts"
import { MembershipSchema, type Membership } from "./workspace-membership.ts"

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,47}$/))
const labelText = /^\S(?:[^\r\n]{0,78}\S)?$/
const Label = Schema.String.check(Schema.isPattern(labelText))
const spoken = (what: string) => Schema.Union([Label, Schema.Struct({ en: Label, ar: Schema.optionalKey(Schema.String.check(Schema.isPattern(labelText, { message: `Write the Arabic ${what} in up to 80 characters, with no space at either end, or leave "ar" out.` }))) })])
const CompanyName = spoken("company name"), PersonNote = spoken("note about this person")
const Duty = Schema.Literals(["author", "publisher", "manager"])
const Workspace = Schema.Struct({
  format: Schema.Literal("norn-workspace/1"), id: Name, name: CompanyName,
  packs: Schema.optionalKey(Schema.Array(Schema.String)), opens: Schema.optionalKey(Name), membership: Schema.optionalKey(MembershipSchema),
  people: Schema.Array(Schema.Struct({ id: Name, name: Label, note: Schema.optionalKey(PersonNote), roles: Schema.Array(Schema.String), studio: Schema.optionalKey(Schema.Array(Duty)), listed: Schema.optionalKey(Schema.Boolean) })).check(Schema.isMinLength(1)),
})
const Project = Schema.Struct({ format: Schema.Literal("norn-project/1"), sources: Schema.Array(Schema.String).check(Schema.isMinLength(1)) })
export type WorkspaceFolder = { root: string; id: string; name: string; names?: Record<string, string>; opens?: string; membership?: Membership; people: readonly { id: string; name: string; note?: typeof PersonNote.Type; roles: readonly string[]; studio?: readonly string[]; listed?: boolean }[]; folders: string[]; sourcePaths: Record<string, string> }

function read<S extends Schema.ConstraintDecoder<unknown>>(schema: S, file: string, excess: "error" | "ignore"): S["Type"] {
  if (!existsSync(file)) throw Error(file + " is missing")
  try { return Schema.decodeUnknownSync(schema, { onExcessProperty: excess })(JSON.parse(readFileSync(file, "utf8"))) }
  catch (error) { throw Error(file + ": " + (error instanceof Error ? error.message : "is not valid")) }
}

function declaredNamespace(file: string) {
  const found: string[] = []
  const visit = (node: ts.Node) => {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && node.expression.getText() === "Norn.domain") {
      const [first] = node.arguments
      if (first && ts.isObjectLiteralExpression(first)) for (const entry of first.properties)
        if (ts.isPropertyAssignment(entry) && entry.name.getText() === "namespace" && ts.isStringLiteral(entry.initializer)) found.push(entry.initializer.text)
    }
    ts.forEachChild(node, visit)
  }
  visit(ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true))
  const [namespace] = found
  if (!namespace || found.length !== 1) throw Error(file + " must declare one Norn.domain with a namespace")
  return namespace
}

const written = (node: ts.Node | undefined, key: string) => node && ts.isObjectLiteralExpression(node)
  ? node.properties.find((entry): entry is ts.PropertyAssignment => ts.isPropertyAssignment(entry) && entry.name.getText() === key)?.initializer : undefined

export function roleRecords({ sourcePaths }: Pick<WorkspaceFolder, "sourcePaths">) {
  return Object.entries(sourcePaths).flatMap(([namespace, file]) => {
    const found: string[] = []
    const visit = (node: ts.Node) => {
      if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && node.expression.getText() === "Norn.object") {
        const type = node.arguments[1], name = written(type, "name"), properties = written(type, "properties")
        const keys = properties && ts.isObjectLiteralExpression(properties) ? properties.properties.map(entry => entry.name?.getText() ?? "") : []
        if (name && ts.isStringLiteral(name) && written(type, "lifecycle") && keys.includes("role") && keys.some(key => key.startsWith("principal"))) found.push(namespace + "." + name.text)
      }
      ts.forEachChild(node, visit)
    }
    visit(ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true))
    return found
  })
}

function projectFiles(folder: string) {
  const { sources } = read(Project, join(folder, "norn.json"), "ignore")
  return [...new Set(sources.flatMap(source => readdirSync(resolve(folder, source), { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")).map(entry => join(entry.parentPath, entry.name))))].sort()
}

export function readWorkspace(path: string): WorkspaceFolder {
  const root = realpathSync(path), { id, name: given, people, opens, membership, packs = [] } = read(Workspace, join(root, "workspace.json"), "error")
  if (opens && !people.some(person => person.id === opens)) throw Error(join(root, "workspace.json") + " opens as someone who is not in its people")
  const name = typeof given === "string" ? given : given.en
  const folders = [root, ...packs.map(pack => realpathSync(resolve(root, pack)))]
  const sourcePaths: Record<string, string> = {}
  for (const file of folders.flatMap(projectFiles)) {
    const namespace = declaredNamespace(file), held = sourcePaths[namespace]
    if (held === file) continue
    if (held) throw Error(`${held} and ${file} both declare the namespace ${namespace}`)
    sourcePaths[namespace] = file
  }
  for (const file of folders.map(folder => join(folder, "applet.json")).filter(file => existsSync(file))) {
    try {
      const raw: unknown = JSON.parse(readFileSync(file, "utf8"))
      for (const problem of fittedApplet(raw).problems) {
        if (!(problem instanceof UnknownEntry)) throw problem
        console.warn(file + ": " + problem.message + ". It is left out.")
      }
      warnIcons(file, raw)
    }
    catch (error) { throw Error(file + ": " + (error instanceof Error ? error.message : "is not valid")) }
  }
  return { root, id, name, people, folders, sourcePaths, ...typeof given === "string" ? {} : { names: { ...given } }, ...opens ? { opens } : {}, ...membership ? { membership } : {} }
}

type Place = Pick<OperationsHostOptions, "home" | "port" | "origins" | "signOut" | "root" | "publishWaitSeconds"> & { assets: string; seedRoles?: Record<string, string[]> }
export function openWorkspace({ id: workspace, name: title, names, people, sourcePaths, opens, membership }: WorkspaceFolder, { assets, seedRoles, ...place }: Place) {
  const holding = (duty: string) => people.filter(person => person.studio?.includes(duty)).map(person => person.id)
  return runOperationsHost({ ...place, assets: resolve(assets), definitions: join(import.meta.dir, "../exact"), pages: () => [], revision: () => workspace,
    identity: { kind: "sample" }, users: people.map(({ id, name, note, studio, listed = true }) => ({ id, name, listed, ...typeof note === "object" ? { note: note.en, ...note.ar ? { noteArabic: note.ar } : {} } : { note: note ?? (studio?.includes("author") ? "build" : "") }, workspaceRoles: {}, ...id === opens ? { opens: true } : {} })),
    workspaces: [{ id: workspace, name: title, ...names ? { names } : {}, environmentId: "local", practice: true, sourcePaths, firstRoles: Object.fromEntries(people.map(({ id, roles }) => [id, [...roles]])), ...seedRoles ? { seedRoles } : {}, ...membership ? { membership } : {},
      studio: { members: people.map(person => person.id), authors: holding("author"), publishers: holding("publisher"), managers: holding("manager") } }] })
}
