import ts from "typescript"
import { Norn } from "@norn/authoring/v2"
import { readFileSync } from "node:fs"
import { screenPath } from "./work-sources.ts"
import { isDeepStrictEqual } from "node:util"
import { memberCall, pageInput } from "./page-source.ts"
import { admitDefinition, hash, load } from "./screen-admission.ts"
import { interaction, validatePage, workQueue, type WorkBinding } from "../exact/work-pages.ts"
import type { WorkAdapter } from "../exact/work-items.ts"

type Module = {
  source: Capitalize<string>
  file: string
  imports: string[]
  setup: string[]
}

export const modules: Record<string, Module> = {
  receivables: {
    source: "Receivable", file: "receivables",
    imports: ["open_receivable","record_report","record_credit","correct_credit"], setup: [],
  },
  "cash-count": { source: "CashAccount", file: "cash-desk", imports: [], setup: ["register_account"] },
}

function parsePage(code: string, module: Module, adapter: WorkAdapter) {
  if (Buffer.byteLength(code) > 16384 || ts.transpileModule(code, { reportDiagnostics: true }).diagnostics?.length)
    throw Error("Invalid page source")
  const source = ts.createSourceFile("work.screen.ts", code, ts.ScriptTarget.Latest)
  const packaged = source.statements.some(statement => ts.isImportDeclaration(statement) &&
    ts.isStringLiteral(statement.moduleSpecifier) && statement.moduleSpecifier.text === "@norn/exact-studio/screens")
  const [id,title,accent,queue,...steps] = pageInput(source,
    [module.source,(packaged ? "../src/" : "./") + module.file + ".norn.ts"],packaged ? "@norn/exact-studio/screens" : "./screens.ts")
  const literal = (v?: ts.Expression) => {
    if (!v || !ts.isStringLiteral(v)) throw Error("Expected a literal binding")
    return v.text
  }
  if (!queue) throw Error("Missing work queue")
  const call = memberCall(queue, "UI")
  if (call.name !== "workQueue" || call.args.length !== 1 || !ts.isNumericLiteral(call.args[0]!))
    throw Error("Expected a bounded work queue")
  const list = workQueue(Number(call.args[0].text))
  const actions = steps.map(step => {
    const { name, args } = memberCall(step, "UI")
    if (name !== "interaction" || args.length !== 3) throw Error("Only declared interactions may follow a queue")
    const action = literal(args[0])
    const short = action.split(".")[1]!
    const expected = module.imports.includes(short) ? "import" : module.setup.includes(short) ? "setup" : "record"
    if (literal(args[1]) !== expected) throw Error("Mismatched action origin")
    return interaction(action, expected, literal(args[2]) as WorkBinding["after"])
  })
  const objectType = `${adapter.namespace}.${module.source}` as const
  const page = Norn.page({ id: literal(id), title: literal(title), source: {kind:"object",objectType},
    accent: literal(accent), view: [list, ...actions] })
  return { id: page.id, title: page.title, accent: page.accent, source: page.source, size: list.size, actions }
}

function signature(artifacts: ReturnType<typeof load>["artifacts"], adapter: WorkAdapter,
  plan: ReturnType<typeof parsePage>["actions"][number]): WorkBinding {
  function one(id: string) {
    const matches = artifacts.filter(a => a.artifactId === id)
    const result = matches[0]?.payload.extensions?.["norn.v2/1.0.0"]
    if (matches.length !== 1 || !result) throw Error("Missing or ambiguous definition " + id)
    return result
  }
  const action = one(plan.action + ".action").action
  if (!action || action.contract.actionId !== plan.action || !isDeepStrictEqual(action.scope,["org","environment"]) ||
      !adapter.actions.includes(plan.action)) throw Error("Action outside installed domain")
  const access = one(action.access + ".policy").access
  if (!access || action.access !== access.policyId) throw Error("Missing access policy")
  const roles = Object.entries(access.grants ?? {}).filter(([, grants]) => grants.includes(plan.action)).map(([role]) => role)
  const ids = action.contract.bindings.map(raw => {
    const target = raw as { name?:string; objectType?:string; mode?:string }
    if (!target.name || !target.objectType?.startsWith(adapter.namespace + ".") ||
        !["pin","produce"].includes(target.mode ?? "") ||
        one(target.objectType + ".entity").object?.name !== target.objectType) throw Error("Invalid action target")
    return target.name
  })
  const inputs = Object.entries(action.inputSchema ?? {}).map(([name, schema]) =>
    ({ name, kind: schema.kind as WorkBinding["inputs"][number]["kind"] }))
  return { action: plan.action, scope: plan.scope, after: plan.after, ids, inputs, roles }
}

export function admitWorkPage(dir: string, adapter: WorkAdapter, code?: string) {
  const module = modules[adapter.id]
  if (!module) throw Error("Unregistered application")
  const contents = code ?? readFileSync(screenPath(dir,adapter.id),"utf8")
  const { actions, ...page } = parsePage(contents, module, adapter)
  const { artifacts, receipt } = load(dir, module.file)
  return admitPage(dir, adapter, { ...page, actions }, artifacts, receipt)
}

export function declaredPage(dir: string, adapter: WorkAdapter) {
  const module = modules[adapter.id]
  if (!module) throw Error("Unregistered application")
  return parsePage(readFileSync(screenPath(dir,adapter.id),"utf8"),module,adapter)
}

export function admitPage(dir: string, adapter: WorkAdapter, plan: ReturnType<typeof parsePage>,
  artifacts: ReturnType<typeof load>["artifacts"], receipt: string) {
  const { actions, ...page } = plan
  const sources = artifacts.filter(a => a.artifactId === page.source + ".entity")
  const object = sources[0]?.payload.extensions?.["norn.v2/1.0.0"]?.object
  if (sources.length !== 1 || object?.name !== page.source || !isDeepStrictEqual(object.scope, ["org","environment"]))
    throw Error("Missing page source")
  const bindings = actions.map(action => signature(artifacts, adapter, action))
  const projection = validatePage({ ...page, bindings, definition: receipt }, adapter)
  if (bindings.length !== adapter.actions.length) throw Error("Missing required action binding")
  const result = admitDefinition(dir,"work-page","studio","admit_work_page","WorkPage", {
    page: page.id, title: page.title, source: page.source, size: page.size, definition: receipt, content: hash(projection),
    bindings: bindings.map(b => ({action: b.action, origin: b.scope, destination: b.after, targets: b.ids.length, schema: hash(b)})),
  })
  return { projection, receipt: result.receipt, policy: result.policy, laws: result.laws }
}
