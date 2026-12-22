import ts from "typescript"
import { Norn } from "@norn/authoring/v2"
import { projectFile, workModule, type WorkModule } from "./work-sources.ts"
import { isDeepStrictEqual } from "node:util"
import { memberCall } from "./page-source.ts"
import { admitWidgetLayout, boundPage, literal } from "./view-admission.ts"
import { widgetCall } from "./view-page-source.ts"
import type { ViewWidget } from "../exact/view-widgets.ts"
import { admitDefinition, hash, load } from "./screen-admission.ts"
import { interaction, validatePage, workQueue, type WorkBinding } from "../exact/work-pages.ts"
import type { WorkAdapter } from "../exact/work-items.ts"

function parsePage(code: string, module: WorkModule, adapter: WorkAdapter) {
  const {id,title,accent,blocks:[queue,...steps],imports} = boundPage(
    code,projectFile(module.domainPath),adapter.namespace,module.source,"src/" + module.file + ".norn.ts",true)
  if (!queue) throw Error("Missing work queue")
  const call = memberCall(queue, "UI")
  if (call.name !== "workQueue" || call.args.length !== 1 || !ts.isNumericLiteral(call.args[0]!))
    throw Error("Expected a bounded work queue")
  const list = workQueue(Number(call.args[0].text))
  const widgets: ViewWidget[] = []
  let commandsStarted=false
  const actions = steps.flatMap(step => {
    const { name, args } = memberCall(step, "UI")
    if (name !== "interaction") {
      if (commandsStarted) throw Error("Place view blocks before interactions")
      widgets.push(widgetCall(step,imports))
      return []
    }
    commandsStarted=true
    if (args.length !== 3) throw Error("Invalid action binding")
    const action = literal(args[0])
    const short = action.split(".")[1]!
    const expected = module.imports.includes(short) ? "import" : module.setup.includes(short) ? "setup" : "record"
    if (literal(args[1]) !== expected) throw Error("Mismatched action origin")
    return interaction(action, expected, literal(args[2]) as WorkBinding["after"])
  })
  const objectType = `${adapter.namespace}.${module.source}` as const
  const page = Norn.page({ id,title,source: {kind:"object",objectType},
    accent, view: [list, ...widgets, ...actions] })
  return { id: page.id, title: page.title, accent: page.accent, source: page.source, size: list.size, actions,
    ...(widgets.length ? {widgets} : {}) }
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
    ({ name, kind: (schema.kind === "option" ? (schema as { inner?: { kind: string } }).inner?.kind : schema.kind) as WorkBinding["inputs"][number]["kind"], ...(schema.kind === "option" ? { optional: true } : {}) }))
  return { action: plan.action, scope: plan.scope, after: plan.after, ids, inputs, roles }
}

export function admitWorkPage(dir: string, adapter: WorkAdapter, code?: string) {
  const module = workModule(dir, adapter.id, adapter)
  const contents = code ?? projectFile(module.screenPath)
  const { actions, ...page } = parsePage(contents, module, adapter)
  const { artifacts, receipt } = load(dir, module.file)
  return admitPage(dir, adapter, { ...page, actions }, artifacts, receipt)
}

export function declaredPage(dir: string, adapter: WorkAdapter) {
  const module = workModule(dir, adapter.id, adapter)
  return parsePage(projectFile(module.screenPath), module, adapter)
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
  const layout = projection.widgets ? admitWidgetLayout(dir,adapter,projection,artifacts) : undefined
  const result = admitDefinition(dir,"work-page","studio","admit_work_page","WorkPage", {
    page: page.id, title: page.title, source: page.source, size: page.size, definition: receipt, content: hash(projection),
    bindings: bindings.map(b => ({action: b.action, origin: b.scope, destination: b.after, targets: b.ids.length, schema: hash(b)})),
  })
  return { projection, receipt: result.receipt, policy: result.policy, laws: result.laws,
    ...(layout ? {widgetReceipt:layout.receipt} : {}) }
}
