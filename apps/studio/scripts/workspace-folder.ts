import { existsSync, readFileSync, readdirSync, realpathSync } from "node:fs"
import { join, resolve } from "node:path"
import { Schema } from "effect"
import ts from "typescript"
import { appletSpec } from "../exact/generated-model.ts"
import type { OperationsHostOptions, PersonAttributes } from "./operations-host.ts"
import { runOperationsHost } from "./operations-host.ts"

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,47}$/))
const Label = Schema.String.check(Schema.isPattern(/^\S(?:[^\r\n]{0,78}\S)?$/))
const Duty = Schema.Literals(["author", "publisher", "manager"])
const Attributes = Schema.Record(Schema.String.check(Schema.isPattern(/^[A-Za-z_][A-Za-z0-9_]{0,63}$/)), Schema.Array(Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(256))).check(Schema.isMaxLength(64)))
const Workspace = Schema.Struct({
  format: Schema.Literal("norn-workspace/1"), id: Name, name: Label,
  packs: Schema.optionalKey(Schema.Array(Schema.String)),
  people: Schema.Array(Schema.Struct({ id: Name, name: Label, note: Schema.optionalKey(Label), roles: Schema.Array(Schema.String), attributes: Schema.optionalKey(Attributes), studio: Schema.optionalKey(Schema.Array(Duty)) })).check(Schema.isMinLength(1)),
})
const Project = Schema.Struct({ format: Schema.Literal("norn-project/1"), sources: Schema.Array(Schema.String).check(Schema.isMinLength(1)) })
export type WorkspaceFolder = { root: string; id: string; name: string; people: readonly { id: string; name: string; note?: string; roles: readonly string[]; attributes?: PersonAttributes; studio?: readonly string[] }[]; folders: string[]; sourcePaths: Record<string, string> }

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

function projectFiles(folder: string) {
  const { sources } = read(Project, join(folder, "norn.json"), "ignore")
  return [...new Set(sources.flatMap(source => readdirSync(resolve(folder, source), { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")).map(entry => join(entry.parentPath, entry.name))))].sort()
}

export function readWorkspace(path: string): WorkspaceFolder {
  const root = realpathSync(path), { id, name, people, packs = [] } = read(Workspace, join(root, "workspace.json"), "error")
  const folders = [root, ...packs.map(pack => realpathSync(resolve(root, pack)))]
  const sourcePaths: Record<string, string> = {}
  if (!existsSync(join(root, "norn.json")) && existsSync(join(root, "src"))) throw Error(root + " has a src folder but no norn.json, so its source would be left out")
  const projects = existsSync(join(root, "norn.json")) ? folders : folders.slice(1)
  if (!projects.length) throw Error(root + " has no source of its own and names no packs")
  for (const file of projects.flatMap(projectFiles)) {
    const namespace = declaredNamespace(file), held = sourcePaths[namespace]
    if (held === file) continue
    if (held) throw Error(`${held} and ${file} both declare the namespace ${namespace}`)
    sourcePaths[namespace] = file
  }
  for (const file of folders.map(folder => join(folder, "applet.json")).filter(file => existsSync(file))) {
    try { appletSpec(JSON.parse(readFileSync(file, "utf8"))) }
    catch (error) { throw Error(file + ": " + (error instanceof Error ? error.message : "is not valid")) }
  }
  return { root, id, name, people, folders, sourcePaths }
}

type Place = Pick<OperationsHostOptions, "home" | "port" | "origins" | "root" | "publishWaitSeconds"> & { assets: string }
export function openWorkspace({ id, name, people, sourcePaths }: WorkspaceFolder, { assets, ...place }: Place) {
  const holding = (duty: string) => people.filter(person => person.studio?.includes(duty)).map(person => person.id)
  return runOperationsHost({ ...place, assets: resolve(assets), definitions: join(import.meta.dir, "../exact"), pages: () => [], revision: () => id,
    identity: { kind: "sample" }, users: people.map(({ id, name, note, studio }) => ({ id, name, note: note ?? (studio?.includes("author") ? "build" : ""), workspaceRoles: {} })),
    workspaces: [{ id, name, environmentId: "local", practice: true, sourcePaths, firstRoles: Object.fromEntries(people.map(({ id, roles }) => [id, [...roles]])),
      attributes: Object.fromEntries(people.flatMap(({ id, attributes }) => attributes ? [[id, attributes]] : [])),
      studio: { members: people.map(person => person.id), authors: holding("author"), publishers: holding("publisher"), managers: holding("manager") } }] })
}
