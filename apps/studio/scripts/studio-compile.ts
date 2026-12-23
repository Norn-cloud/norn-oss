import * as Schema from "effect/Schema"
import { draftRefusal } from "./studio-refusal.ts"
import { projectFile, workModule } from "./work-sources.ts"
import { resolveApps } from "./studio-ontology.ts"
import { names, quantity } from "./studio-form.ts"
import { markLabels } from "./studio-places.ts"
import { nativeCli } from "./native-cli.ts"
import { plainName } from "../exact/model-graph.ts"
import { formulaWords, parseFormula } from "../exact/formula.ts"
import { applySourceRules, readSourceRules, sourceRuleChanges } from "./source-rules.ts"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Norn } from "@norn/authoring/v2"
import { appIcon, appMark, type AppDesign, type CompanyObject, type Blueprint, type SharedPage } from "../exact/blueprint.ts"
import { recordPage, recordsAdapter } from "../exact/records.ts"
import { interaction, workQueue, type WorkPage } from "../exact/work-pages.ts"
import { applyTemplateRules, templateCondition } from "./studio-template-limits.ts"
import { bindFinanceAccess } from "./studio-finance.ts"
import { boundFinanceAdapter } from "../exact/finance-adapter.ts"
import { domainProgram, modelProgram, modelSource } from "./model-source.ts"
import { hash, type load } from "./screen-admission.ts"
import { checkBlueprint, pack, rolesOf, type Person, type LiveVersion } from "./studio-project.ts"
import { admitPage, declaredPage } from "./work-admission.ts"
import { checkSources, namespaceOf, stagedSource, type SourceModule } from "./source-modules.ts"
import { ours, told } from "./studio-told.ts"

export type DefinitionsPlan = {
  baseVersion: number; nextVersion: number; unchanged: boolean
  added: { artifactId:string }[]; changed: { artifactId:string }[]
  newObjectTypes: string[]; checkedObjects?: number; receiptSha256: string; impactSnapshot?:string
  diagnostics: { code:string; message:string }[]
}
export class Outdated extends Error {}
export class Unmovable extends Error {
  constructor() { super("Stored records cannot move to this model. Review field types and required values before publishing.") }
}
export type ReviewPin = { impactContext:string; expectedSnapshot?:string }
export type NativeRequest = (operation: "plan" | "apply", artifacts: string, version?: number, review?:ReviewPin, stop?:AbortSignal) => Promise<DefinitionsPlan>
export type Compilation = { report: unknown; artifacts: string; receipt: string; pages: WorkPage[] }
export type Target = { id:string; environmentId:string }

export function typedSource(dir: string, app: CompanyObject) {
  if (app.kind === "records") return modelSource(app)
  const source=applyTemplateRules(app,projectFile(workModule(dir,app.kind).domainPath))
  return bindFinanceAccess(source,app)
}

function pagePlan(dir:string,app:AppDesign) {
  const page = app.kind === "records" ? recordPage(app,"0".repeat(64)) : declaredPage(dir,pack(app.kind))
  const bindings = "actions" in page ? page.actions : page.bindings
  const actions = bindings.map(({action,scope,after}) => interaction(action,scope,
    Object.hasOwn(app.destinations,action) ? app.destinations[action]! : after))
  return {actions,...(page.widgets ? {widgets:page.widgets} : {})}
}

export function pageActions(dir:string,app:AppDesign) {
  return pagePlan(dir,app).actions
}

export function checkPackPages(dir:string,project:Blueprint,pages:readonly Pick<WorkPage,"id"|"source">[]) {
  const sources = new Map(pages.map(page => [page.id,page.source]))
  if (sources.size !== pages.length) throw Error("Duplicate admitted page in the app packs")
  for (const app of resolveApps(project)) {
    const name = app.kind === "records" ? "Record" : workModule(dir,app.kind).source
    for (const {id} of [app,...(app.surfaces ?? [])]) {
      if (sources.get(id) !== app.source + "." + name) throw Error("The app pack has no admitted page for " + id)
      sources.delete(id)
    }
  }
  if (sources.size) throw Error("Unexpected admitted page in the app packs")
}

function pagesFor(dir: string, app: AppDesign, artifacts: ReturnType<typeof load>["artifacts"], receipt: string) {
  const baseAdapter = app.kind === "records" ? recordsAdapter(app) : pack(app.kind)
  const adapter = app.kind === "records" ? baseAdapter : boundFinanceAdapter(baseAdapter,app)
  const name = app.kind === "records" ? "Record" : workModule(dir,app.kind).source
  const plan = pagePlan(dir,app)
  const {actions} = plan
  if (Object.keys(app.destinations).some(key => !actions.some(a => a.action === key)))
    throw Error("Remove an action destination that no longer exists.")
  function project({id,title,accent,size}: AppDesign | SharedPage) {
    const page = Norn.page({ id,title,accent,source:{kind:"object",objectType:`${adapter.namespace}.${name}` as const},
      view:[workQueue(size),...(plan.widgets ?? []),...actions] })
    return admitPage(dir,{...adapter,id},{ id:page.id, title:page.title, accent:page.accent, size, source:page.source, ...plan },
      artifacts,receipt).projection
  }
  return [project(app),...(app.surfaces ?? []).map(project)]
}

export type InstalledCatalog = {
  receiptSha256: string
  version: number
  artifacts: ReturnType<typeof load>["artifacts"]
}

export function scoped(target:Target,artifacts:InstalledCatalog["artifacts"]) {
  return artifacts.filter(({scope})=>{
    if (scope===undefined) return false
    if (!scope || typeof scope!=="object" || Array.isArray(scope) ||
      (scope.orgId!==undefined && scope.orgId!==target.id) ||
      (scope.environmentId!==undefined && scope.environmentId!==target.environmentId))
      throw Error("The catalog contains definitions outside the workspace.")
    return scope.orgId===target.id && scope.environmentId===target.environmentId
  })
}

export function installedPages(dir:string,target:Target,release:LiveVersion,catalog:InstalledCatalog) {
  const local=scoped(target,catalog.artifacts)
  return resolveApps(release.blueprint).flatMap(app => {
    const page = release.pages.find(p => p.id === app.id)
    if (!page) throw Error("Installed app missing its checked page.")
    return pagesFor(dir,app,local,catalog.receiptSha256)
  })
}

const inheritedInterface=Schema.is(Schema.Struct({
  kind:Schema.Literal("entity"),
  payload:Schema.Struct({
    interface:Schema.Struct({name:Schema.String}),
    extensions:Schema.Struct({"norn.v2/1.0.0":Schema.Struct({synthesizedStub:Schema.Literal(true)})}),
  }),
}))

const duplicateReport = Schema.is(Schema.Struct({
  admitted:Schema.Literal(false),
  diagnostics:Schema.Struct({diagnostics:Schema.Array(Schema.Struct({severity:Schema.String,code:Schema.String}))}),
  structural:Schema.Struct({
    format:Schema.Literal("norn-checker/structural@1"),status:Schema.Literal("complete"),
    nonTrivialDuplicates:Schema.Array(Schema.Struct({
      kind:Schema.Literals(["candidate_exact","candidate_near","base_duplicate"]),
      leftId:Schema.String,rightId:Schema.String,waived:Schema.Boolean,
    })),
  }),
}))

export type RecordMatch = { kind:"candidate_exact"|"candidate_near"; leftId:string; rightId:string }

function recordMatches(stdout:string):RecordMatch[] | undefined {
  let report:unknown
  try { report=JSON.parse(stdout) } catch { return }
  if (!duplicateReport(report) || report.diagnostics.diagnostics.some(row=>
    row.severity==="error" && row.code!=="NORN-STRUCTURAL-DUPLICATE")) return
  return report.structural.nonTrivialDuplicates.flatMap(({kind,leftId,rightId,waived})=>
    waived || kind==="base_duplicate" ? [] : [{kind,leftId,rightId}])
}

export function matchingPeers(matches:RecordMatch[],records:CompanyObject[],object:CompanyObject) {
  const id=object.source+".Record",peers=new Set<string>()
  for (const {leftId,rightId} of matches) {
    if (leftId===id) peers.add(rightId)
    if (rightId===id) peers.add(leftId)
  }
  return records.filter(other=>other.kind==="records" && other.source!==object.source && peers.has(other.source+".Record"))
}

export function matchingRecords(target:Target,records:CompanyObject[],object:CompanyObject) {
  const others=records.filter(other=>other.kind==="records" && other.source!==object.source)
  if (object.kind!=="records" || !others.length) return []
  const staging=mkdtempSync(join(tmpdir(),"norn-records-"))
  try {
    writeFileSync(join(staging,"records.norn.ts"),modelProgram([...others,object]),{flag:"wx",mode:0o600})
    const result=Bun.spawnSync([nativeCli(),"check","--source",".","--org",target.id,"--env",target.environmentId,
      "--foundation","--strict-anchoring","--forbid-structural-duplicates","--json"],{cwd:staging,timeout:20_000})
    if (result.exitCode===0) return []
    const matches=result.exitCode===1 && recordMatches(result.stdout.toString())
    if (!matches) throw Error("The native checker could not compare these record types. Review the draft definitions.")
    return matchingPeers(matches,others,object)
  } finally {
    rmSync(staging,{recursive:true,force:true})
  }
}

type Ran = { exitCode: number | null; stdout: string; stderr: string }
type Compiling = [dir: string, target: Target, project: Blueprint, people: Person[], sources?: readonly SourceModule[], onDuplicates?: (matches: RecordMatch[]) => void, installed?: ReadonlySet<string>]

export function compileProject(...given: Compiling) {
  const work = compiling(...given)
  let step = work.next()
  while (!step.done) {
    const { command, cwd } = step.value, result = Bun.spawnSync(command,{timeout:20_000,cwd})
    step = work.next({ exitCode:result.exitCode,stdout:result.stdout.toString(),stderr:result.stderr.toString() })
  }
  return step.value
}

export async function compileBeside(signal: AbortSignal | undefined, ...given: Compiling) {
  const work = compiling(...given)
  try {
    let step = work.next()
    while (!step.done) {
      signal?.throwIfAborted()
      const { command, cwd } = step.value, run = Bun.spawn(command,{timeout:20_000,cwd,stdout:"pipe",stderr:"pipe",...(signal ? {signal} : {})})
      const [stdout,stderr,exitCode] = await Promise.all([new Response(run.stdout).text(),new Response(run.stderr).text(),run.exited])
      signal?.throwIfAborted()
      step = work.next({ exitCode,stdout,stderr })
    }
    return step.value
  } finally { work.return(undefined as never) }
}

function* compiling(dir: string, target: Target, project: Blueprint, people: Person[],sources:readonly SourceModule[]=[],
  onDuplicates?:(matches:RecordMatch[])=>void,installed:ReadonlySet<string>=new Set()): Generator<{ command: string[]; cwd: string }, Compilation & { report: any }, Ran> {
  checkBlueprint(project,people,true)
  checkSources(project,sources)
  const binary = nativeCli()
  const staging = mkdtempSync(join(tmpdir(),"norn-draft-"))
  try {
    const records = project.objects.filter(app => app.kind === "records")
    const write = (name:string,body:string) => writeFileSync(join(staging,name + ".norn.ts"),body,{flag:"wx",mode:0o600})
    const imports: string[] = []
    function module(file:string,name:string,source:string) {
      write(file,source)
      imports.push(`import { ${name} } from "./${file}.norn.ts"`)
    }
    if (project.domains?.length) module("domains","domain0",domainProgram(project.domains,project.modules))
    if (records.length) module("records",records[0]!.source+"__domain",modelProgram(records))
    for (const app of project.objects) if (app.kind !== "records") module(app.source,app.source,typedSource(dir,app))
    for (const module of applySourceRules(sources,project.sourceRules ?? [],installed)) writeFileSync(join(staging,stagedSource(namespaceOf(module))),module.source,{flag:"wx",mode:0o600})
    if (imports.length>1) write("workspace",['import { Norn } from "@norn/authoring/v2"',...imports,""].join("\n"))
    function* run(...args: string[]): Generator<{ command: string[]; cwd: string }, string, Ran> {
      const result = yield { command:[binary,...args,"--org",target.id,"--env",target.environmentId],cwd:staging }
      if (result.exitCode !== 0) {
        if (args[0]==="check" && result.exitCode===1) {
          const ids=new Set(records.map(object=>object.source+".Record"))
          const matches=recordMatches(result.stdout)?.filter(row=>ids.has(row.leftId) && ids.has(row.rightId))
          const first=matches?.[0]
          if (matches && first) {
            onDuplicates?.(matches)
            const help=onDuplicates ? "In Pages, choose either company object to explain why its records must be separate." :
              "Review the release to see matching company objects."
            throw Error("These records have matching fields. Use the same company object to share records. "+help+
              " NORN-STRUCTURAL-DUPLICATE ("+first.kind+") "+first.leftId+" and "+first.rightId+".")
          }
        }
        const cause = (result.stderr || result.stdout).replaceAll(staging,"draft")
        throw draftRefusal(cause,project)
      }
      return result.stdout.trim()
    }
    const compiled = yield* run("compile",staging)
    const all: ReturnType<typeof load>["artifacts"] = JSON.parse(compiled)
    if (!Array.isArray(all) || !all.length) throw Error("The draft has no compiled definitions.")
    const interfaces = new Set((project.domains ?? []).flatMap(domain=>domain.interfaces.map(item=>domain.namespace+"."+item.name+".entity")))
    const definitions = all.filter(definition=>!inheritedInterface(definition) || interfaces.has(definition.artifactId))
    if (definitions.length!==all.length && JSON.stringify(all)!==compiled)
      throw Error("The compiled definitions cannot be submitted without changing values.")
    const artifacts = definitions.length===all.length ? compiled : JSON.stringify(definitions)
    const file = join(staging,"admitted.json")
    writeFileSync(file,artifacts,{mode:0o600,flag:"wx"})
    const check = JSON.parse(yield* run("check","--artifacts",file,"--foundation","--strict-anchoring","--forbid-structural-duplicates","--json"))
    if (check.admitted !== true || !/^[a-f0-9]{64}$/.test(check.receiptSha256))
      throw Error("The native checker refused this definition set.")
    if (project.domains?.length) {
      const targets = new Set(definitions.flatMap(def=>def.payload.objectType ? [def.payload.objectType.name] : []))
      for (const {artifactId} of check.receipt.artifactSet.base)
        if (artifactId.endsWith(".entity")) targets.add(artifactId.slice(0,-7))
      for (const domain of project.domains) for (const object of domain.objects)
        for (const link of object.links) if (!targets.has(link.target))
          throw Error(told("“{link}” on “{object}” links to “{target}”, which is not in this draft. Choose another object for the link, or remove it.",{link:plainName(link.name),object:plainName(object.name),target:plainName(link.target)}))
    }
    const receipt = String(check.receiptSha256)
    const local=scoped(target,definitions)
    if (local.length!==definitions.length) throw Error("The definitions must belong to this workspace.")
    const pages = resolveApps(project).flatMap(app => pagesFor(dir,app,local,receipt))
    return { artifacts, receipt, pages, report:check }
  } finally { rmSync(staging,{recursive:true,force:true}) }
}

export function impact(live: Blueprint, draft: Blueprint, modules: readonly SourceModule[] = [], limit = 100): string[] {
  const items = (value: Blueprint) => new Map(resolveApps(value).map(a => [a.id,a]))
  const old = items(live), next = items(draft)
  const changes: string[] = []
  const text = (value: string, limit = 64) => value.replace(/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/g, "").slice(0,limit) || "Unnamed"
  const fieldLabel = (app: CompanyObject, key: string) => text(app.model.fields.find(field => field.key === key)?.label ?? key,48)
  const typeName = (kind: string) => ({text:"Text",int:"Whole number",bool:"Yes/no",date:"Date"}[kind] ?? "Unknown type")
  const opName = (operator: string) => ({eq:"equals",ne:"does not equal",gt:"greater than",ge:"at least",lt:"less than",le:"at most",present:"is present"}[operator] ?? "matches")
  const comparison = (app: CompanyObject, condition: {field:string;operator:string;value:string;other?:boolean | undefined}) => {
    const words = (formula: string) => text(formulaWords(parseFormula(formula),key => fieldLabel(app,key)),80)
    if (condition.other) return words(condition.field) + " " + opName(condition.operator) + " " + words(condition.value)
    if (typeof parseFormula(condition.field) !== "string") return words(condition.field) + " " + opName(condition.operator) + " " + condition.value
    const field=app.model.fields.find(candidate => candidate.key === condition.field)
    if (field?.kind === "date") return fieldLabel(app,condition.field) + " " + opName(condition.operator) + " " + condition.value
    const limit=(field?.kind === "int" || ["gt","ge","lt","le"].includes(condition.operator)) && condition.operator !== "present" && /^-?\d{1,10}$/.test(condition.value)
      ? " " + condition.value : ""
    return fieldLabel(app,condition.field) + " " + opName(condition.operator) + limit
  }
  const comparisonSet = (app: CompanyObject, values: {field:string;operator:string;value:string;other?:boolean | undefined}[] = [], combine = "all") =>
    values.length ? values.map(value => comparison(app,value)).slice(0,4).join(combine === "any" ? " or " : " and ") + (values.length > 4 ? " …" : "") : "none"
  const mappingSource = (value: {column:string;transform:string}) =>
    value.transform === "constant" ? "constant (literal hidden)" : "column “" + text(value.column,40) + "”"
  const moved = (before: {key:string}[], after: {key:string}[]) => {
    const ids = new Set(before.map(item => item.key))
    const retained = new Set(after.map(item => item.key))
    return before.filter(item => retained.has(item.key)).map(item => item.key).join("/") !==
      after.filter(item => ids.has(item.key)).map(item => item.key).join("/")
  }
  const placeWords = (place?: string) => place === undefined ? "First space" : text(names(place))
  const relocated = (before: Pick<SharedPage,"space"|"place"|"app">, after: Pick<SharedPage,"title"|"space"|"place"|"app">) => {
    const title = text(after.title)
    if (before.space !== after.space) add("Move page " + title + " from app " + text(before.space) + " to app " + text(after.space) + ".")
    else if (before.app !== after.app) add("Page " + title + (after.app ? " joins" : " leaves") + " the company app " + text(after.space) + ".")
    if (before.place !== after.place) add("Move page " + title + " from " + (before.place === undefined ? "the first space" : "space " + placeWords(before.place)) + " to " + (after.place === undefined ? "the first space" : "space " + placeWords(after.place)) + ".")
  }
  const add = (value: string) => { if (changes.length < limit) changes.push(value); else if (changes.length === limit) changes[limit - 1] = "Additional release changes omitted." }
  const edited = draft.sourceRules?.length || live.sourceRules?.length ? readSourceRules(modules) : []
  for (const line of sourceRuleChanges(live.sourceRules ?? [],draft.sourceRules ?? [],edited)) add(line)
  if (moved(live.apps.map(app => ({key:app.id})),draft.apps.map(app => ({key:app.id})))) add("Change the order of pages in Work.")
  const named=(source:string)=>text([...draft.objects,...live.objects].find(object=>object.source===source)?.name ?? source)
  for (const object of draft.objects) {
    const before=live.objects.find(o=>o.source===object.source)
    const title=text(object.name)
    const names=draft.apps.filter(page=>page.source===object.source).map(page=>text(page.title))
    const prior=before?.independentOf, separation=object.independentOf
    if (prior && prior.source!==separation?.source)
      add(told("Remove the separation reason for {first} and {second}.",{first:title,second:named(prior.source)}))
    if (!before) add("New kind of record: " + title + ".")
    if (separation && (separation.source!==prior?.source || separation.reason!==prior.reason))
      add(told("Keep {first} separate from {second}: {reason}",{first:title,second:named(separation.source),reason:text(separation.reason,240)}))
    if (!before) {
      if (object.history) add("Record history will be saved for " + title + ".")
      for (const rule of object.model.rules) if (rule.off) add(told("Rule {name} in {object} is off and left out of this release.",{name:text(rule.label,48),object:title}))
      if (object.kind!=="records") for (const rule of object.model.rules)
        add("Add rule " + text(rule.label,48) + " (" + templateCondition(object,rule) + ").")
      continue
    }
    const app=object
    if (before.name!==app.name) add("Rename company object " + text(before.name) + " to " + title + ".")
    for (const role of rolesOf(app)) if (before.bindings[role.key]!==app.bindings[role.key]) {
      const duty=draft.duties.find(d=>d.id===app.bindings[role.key])
      const prior=live.duties.find(d=>d.id===before.bindings[role.key])
      add(title + " · " + text(role.label) + " · " + (prior?.label ?? "Unassigned") + " → " + (duty?.label ?? "Unassigned"))
    }
    if ((before.nativeLabel ?? "")!==(app.nativeLabel ?? "")) add("Change the record name of "+title+" from "+text(before.nativeLabel ?? "none")+" to "+text(app.nativeLabel ?? "none")+".")
    const start=changes.length
    for (const [label,left,right] of [
      ["fields",before.model.fields,app.model.fields],["roles",before.model.roles,app.model.roles],
      ["rules",before.model.rules,app.model.rules],["workflow steps",before.model.steps,app.model.steps],
    ] as const) if (moved(left,right)) add("Change the order of " + label + " in " + title + ".")
    const beforeFields=new Map(before.model.fields.map(field => [field.key,field]))
    const draftFields=new Map(app.model.fields.map(field => [field.key,field]))
    for (const field of app.model.fields) {
      const prior=beforeFields.get(field.key), name=text(field.label,48)
      if (!prior) add("Add field " + name + " (" + typeName(field.kind) + (field.required ? ", required" : ", optional") + ").")
      else {
        if (prior.kind !== field.kind) add("Change field " + name + " type from " + typeName(prior.kind) + " to " + typeName(field.kind) + ".")
        if (prior.required !== field.required) add("Change " + name + " from " + (prior.required ? "required" : "optional") + " to " + (field.required ? "required" : "optional") + (field.required ? ". Existing records must satisfy this requirement." : "."))
        if (!!prior.nullable !== !!field.nullable && prior.required === field.required) add(field.nullable ? "Allow saved records without " + name + "." : "Require a saved value for " + name + ".")
        if (prior.label !== field.label) add("Rename field label " + text(prior.label,48) + " to " + name + ".")
      }
    }
    for (const field of before.model.fields) if (!draftFields.has(field.key)) add("Remove field " + text(field.label,48) + " (" + typeName(field.kind) + ").")
    const rolesBefore=new Map(before.model.roles.map(role => [role.key,role]))
    const rolesNext=new Map(app.model.roles.map(role => [role.key,role]))
    for (const role of app.model.roles) {
      const prior=rolesBefore.get(role.key), label=text(role.label,48)
      const rights=(value:typeof role) => [value.create ? "create" : "",value.edit ? "edit" : ""].filter(Boolean).join(" and ") || "no create/edit access"
      if (!prior) add("Add role " + label + " (" + rights(role) + ").")
      else if (prior.create !== role.create || prior.edit !== role.edit || prior.label !== role.label)
        add("Change role " + text(prior.label,48) + " to " + label + " · " + rights(prior) + " → " + rights(role) + ".")
    }
    for (const role of before.model.roles) if (!rolesNext.has(role.key)) add("Remove role " + text(role.label,48) + ". Review assignments to this role.")
    const rulesBefore=new Map(before.model.rules.map(rule => [rule.key,rule]))
    const rulesNext=new Map(app.model.rules.map(rule => [rule.key,rule]))
    const ruleDescription=(owner:CompanyObject,rule:AppDesign["model"]["rules"][number]) => {
      if (owner.kind !== "records") return templateCondition(owner,rule)
      const actor=rule.kind && rule.kind !== "condition" ? rule.kind.replaceAll("_"," ") : "condition"
      const trigger=rule.on === "all" ? "all actions" : rule.on === "create" || rule.on === "edit" ? rule.on : "route " + text(owner.model.steps.find(step => step.key === rule.on)?.label ?? rule.on,40)
      const constraints=rule.kind && rule.kind !== "condition" ? "actor check · " + actor : comparisonSet(owner,[rule,...rule.conditions ?? []],rule.combine)
      const when=rule.when?.length ? " · when " + comparisonSet(owner,rule.when) : ""
      return trigger + " · " + constraints + when
    }
    for (const rule of app.model.rules) {
      const prior=rulesBefore.get(rule.key), label=text(rule.label,48), nextDescription=ruleDescription(app,rule)
      if (rule.off && (!prior || !prior.off)) add(prior ? told("Turn off rule {name}. It stays in the table and is left out of this release.",{name:label}) : told("Add rule {name}, turned off. It stays in the table and is left out of this release.",{name:label}))
      else if (!prior) add(told("Add rule {name} ({details}).",{name:label,details:ours(nextDescription)}))
      else if (prior.off && !rule.off) add(told("Turn on rule {name} ({details}).",{name:label,details:ours(nextDescription)}))
      else if (hash(prior) !== hash(rule)) add("Change rule " + text(prior.label,48) + " to " + label + " · " + ruleDescription(before,prior) + " → " + nextDescription + ".")
    }
    for (const rule of before.model.rules) if (!rulesNext.has(rule.key)) add(told("Remove rule {name} ({details}).",{name:text(rule.label,48),details:ours(ruleDescription(before,rule))}))
    if (before.model.initial !== app.model.initial) add("Change initial stage from " + text(before.model.initial,32) + " to " + text(app.model.initial,32) + ". Stored records remain in their current stage.")
    if (!!before.history !== !!app.history)
      add("Change completed workflow step history in " + title + " from " + (before.history ? "recorded" : "not recorded") + " to " + (app.history ? "recorded" : "not recorded") + ".")
    const stepsBefore=new Map(before.model.steps.map(step => [step.key,step]))
    const stepsNext=new Map(app.model.steps.map(step => [step.key,step]))
    const visibility = (task?:boolean) => task === false ? "on record only" : "in My work"
    const route=(owner:CompanyObject,step:AppDesign["model"]["steps"][number]) => {
      const role=owner.model.roles.find(candidate => candidate.key === step.role)?.label ?? step.role
      return text(step.from,32) + " → " + text(step.to,32) + " · " + text(step.label,40) + " · role " + text(role || "none",40) +
        " · " + visibility(step.task) + (step.independent ? " · independent review" : "") + (step.when?.length ? " · when " + comparisonSet(owner,step.when) : "")
    }
    for (const step of app.model.steps) {
      const prior=stepsBefore.get(step.key), label=text(step.label,40), nextRoute=route(app,step)
      if (!prior) add("Add workflow route " + nextRoute + ".")
      else if (hash(prior) !== hash(step)) {
        if (hash({...prior,task:undefined}) === hash({...step,task:undefined})) {
          if (visibility(prior.task) !== visibility(step.task))
            add(title + " · " + label + " · " + visibility(prior.task) + " → " + visibility(step.task) + ".")
          continue
        }
        const moved=prior.from !== step.from || prior.to !== step.to
        add((moved ? "Move workflow route " : "Change workflow route ") + text(prior.label,40) + " · " + route(before,prior) + " → " + nextRoute + (moved ? ". Stored records remain in their current stage." : "."))
      }
    }
    for (const step of before.model.steps) if (!stepsNext.has(step.key)) add("Remove workflow route " + route(before,step) + ".")
    if (changes.length>start && names.length>1) add(title + " · Affects " + names.join(", ") + ".")
  }
  for (const duty of draft.duties) {
    const prior=live.duties.find(d=>d.id===duty.id)
    if (!prior || prior.label!==duty.label) add(prior ? "Rename company role "+text(prior.label)+" to "+text(duty.label)+"." : "Create company role "+text(duty.label)+".")
  }
  for (const duty of live.duties) if (!draft.duties.some(d=>d.id===duty.id)) add("Remove company role "+text(duty.label)+".")
  for (const app of next.values()) {
    const before = old.get(app.id)
    if (hash(before?.outbound ?? null)!==hash(app.outbound ?? null)) {
      if (!app.outbound) add("Remove the outbound preview for " + text(app.title) + ".")
      else add("Preview patches for " + text(app.title) + " at " + app.outbound.destination + " · " +
        app.outbound.fields.map(({field,property})=>fieldLabel(app,field) + " → " + property).join(", ") + ". No delivery.")
    }
    if (app.feed && (!before?.feed || hash(before.feed)!==hash(app.feed))) {
      const source=next.get(app.feed.app)!
      const view=source.views?.find(v=>v.key===app.feed?.view)
      add(view ? told("Allow manual import from {source} · {view} into {name}. People with access to the destination will see the copies.",{source:text(source.title),view:text(view.label),name:text(app.title)})
        : told("Allow manual import from {source} · All readable records into {name}. People with access to the destination will see the copies.",{source:text(source.title),name:text(app.title)}))
      if (app.feed.inbox) add("Show new records in My work for people who can read the source and create records in " + text(app.title) + ". Review is required before importing.")
      else if (before?.feed?.inbox) add("Stop showing new source records for " + text(app.title) + " in My work.")
      for (const column of app.feed.columns) add(fieldLabel(source,column.field) + " → " + text(column.column))
    } else if (before?.feed && !app.feed) add("Disconnect the record source for " + text(app.title) + ". Keep previously imported records.")
    for (const page of app.surfaces ?? []) {
      const current = before?.surfaces?.find(p => p.id === page.id)
      if (current) relocated(current,page)
      if (!current || hash({...current,space:page.space,place:page.place,app:page.app}) !== hash({...page,place:page.place,app:page.app})) {
        const duty = page.role ? rolesOf(app).find(role => role.key === page.role)!.label : "all assigned people"
        const view = app.views?.find(v => v.key === page.view)
        add((current ? "Update " : "Add ") + "page " + text(page.title) + " in app " + text(page.space) + (page.place === undefined ? "" : ", space " + placeWords(page.place)) + " for " + text(duty) +
          " · Shares " + text(app.title) + " records and actions" + (view ? " · Opens " + text(view.label) : ""))
      }
    }
    for (const page of before?.surfaces ?? []) if (!app.surfaces?.some(p => p.id === page.id))
      add("Remove the " + text(page.title) + " page and keep " + text(app.title) + " records and access.")
    if (!before) {
      add("Add page " + text(app.title) + " to app " + text(app.space) + (app.place === undefined ? "" : " in space " + placeWords(app.place)) + ", using " + text(app.name) + ".")
      if (app.kind === "records") {
        add([quantity(app.model.fields.length,"field"),
          ...(app.model.rules.length ? [quantity(app.model.rules.length,"rule")] : []),
          app.model.steps.length ? quantity(app.model.steps.length,"workflow step") : "Records only",
          ...(app.views?.length ? [quantity(app.views.length,"saved view")] : []),
        ].join(" · "))
      }
      if (app.sampleCsv || app.scenario?.length || app.examples?.length) add("Test inputs will be retained in the release history of " + text(app.title) + ".")
    }
    else {
      const title=text(app.title)
      if (before.title !== app.title) add("Rename " + text(before.title) + " to " + title + ".")
      relocated(before,app)
      if (before.size !== app.size) add(title + " · Rows per page · " + before.size + " → " + app.size)
      if (appIcon(before) !== appIcon(app)) add(title + " · Page icon · " + text(appIcon(before)) + " → " + text(appIcon(app)))
      if (appMark(before) !== appMark(app)) add(title + " · App icon · " + markLabels[appMark(before)] + " → " + markLabels[appMark(app)])
      if (before.accent !== app.accent) add(title + " · Accent · " + text(before.accent) + " → " + text(app.accent))
      for (const [field,label] of [["titleField","Record title"],["summaryField","Summary"]] as const) {
        const from=before[field], to=app[field]
        if ((from || "") !== (to || "")) add(title + " · " + label + " · " + (from ? fieldLabel(before,from) : "Automatic") + " → " + (to ? fieldLabel(app,to) : "Automatic"))
      }
      if (hash(before.destinations) !== hash(app.destinations)) add("Change action destinations in " + title + ".")
      if (moved(before.pipeline?.steps ?? [],app.pipeline?.steps ?? [])) add("Change the order of import steps in " + title + ".")
      if (moved((before.pipeline?.fields ?? []).map(({field})=>({key:field})),(app.pipeline?.fields ?? []).map(({field})=>({key:field})))) add("Change the order of import columns in " + title + ".")
      if (hash(before.views ?? []) !== hash(app.views ?? [])) add("Change saved queue views in " + title + ".")
      if (hash(before.vocabulary ?? []) !== hash(app.vocabulary ?? [])) add("Update rule and workflow wording in " + title + ".")
      if (hash(before.blocks ?? []) !== hash(app.blocks ?? [])) add("Change page components in " + title + ".")
      if (hash(before.scenario ?? []) !== hash(app.scenario ?? [])) add("Change the scenario in " + title + ".")
      if (hash(before.examples ?? []) !== hash(app.examples ?? [])) add(told("Update saved decision tests in {name} ({count} retained in release history).",{name:title,count:String(app.examples?.length ?? 0)}))
      if (before.sampleCsv !== app.sampleCsv) add("Replace the saved import example in " + title + " (contents are not shown).")
      if (hash(before.pipeline) !== hash(app.pipeline)) {
        if (!before.pipeline && app.pipeline) add("Add import mapping “" + text(app.pipeline.name,48) + "” from column “" + text(app.pipeline.keyColumn,48) + "” as the record key.")
        else if (before.pipeline && !app.pipeline) add("Remove import mapping “" + text(before.pipeline.name,48) + "”. Future imports will use different mappings.")
        else if (before.pipeline && app.pipeline) {
          if (before.pipeline.name !== app.pipeline.name || before.pipeline.keyColumn !== app.pipeline.keyColumn)
            add("Change import mapping “" + text(before.pipeline.name,40) + "” to “" + text(app.pipeline.name,40) + "” (record key column “" + text(before.pipeline.keyColumn,32) + "” → “" + text(app.pipeline.keyColumn,32) + "”).")
          const mapBefore=new Map(before.pipeline.fields.map(mapping => [mapping.field,mapping]))
          const mapNext=new Map(app.pipeline.fields.map(mapping => [mapping.field,mapping]))
          for (const mapping of app.pipeline.fields) {
            const prior=mapBefore.get(mapping.field), destination=fieldLabel(app,mapping.field)
            const describe=(value:typeof mapping) => mappingSource(value) + " → field “" + fieldLabel(app,value.field) + "”" + (value.transform === "constant" ? "" : " (" + value.transform + ")")
            if (!prior) add("Add import mapping " + describe(mapping) + ".")
            else if (hash(prior) !== hash(mapping)) add("Change import mapping for " + destination + " · " + describe(prior) + " → " + describe(mapping) + ".")
          }
          for (const mapping of before.pipeline.fields) if (!mapNext.has(mapping.field)) add("Remove import mapping for " + fieldLabel(before,mapping.field) + " (" + mappingSource(mapping) + ").")
          const stepBefore=new Map((before.pipeline.steps ?? []).map(step => [step.key,step]))
          const stepNext=new Map((app.pipeline.steps ?? []).map(step => [step.key,step]))
          const describeStep=(owner:AppDesign,step:NonNullable<AppDesign["pipeline"]>["steps"] extends (infer S)[] | undefined ? S : never) =>
            text(step.label,40) + " · " + step.operation + " · field “" + fieldLabel(owner,step.field) + "”" + (["replace","prefix","suffix","require","reject"].includes(step.operation) ? " · configured text hidden" : "") +
            (step.when?.length ? " · only when " + comparisonSet(owner,step.when) : " · every row")
          for (const step of app.pipeline.steps ?? []) {
            const prior=stepBefore.get(step.key)
            if (!prior) add("Add import transform " + describeStep(app,step) + ".")
            else if (hash(prior) !== hash(step)) add("Change import transform " + text(prior.label,40) + " · " + describeStep(before,prior) + " → " + describeStep(app,step) + ".")
          }
          for (const step of before.pipeline.steps ?? []) if (!stepNext.has(step.key)) add("Remove import transform " + describeStep(before,step) + ".")
        }
      }
    }
  }
  for (const group of draft.groups ?? []) {
    const old = live.groups?.find(g => g.key === group.key)
    if (!old || hash(old) !== hash(group))
      add((old ? "Update" : "Create") + " group " + text(group.label) + " · Members " + group.members.length + " · Roles " + group.duties.length)
  }
  for (const group of live.groups ?? [])
    if (!draft.groups?.some(g => g.key === group.key)) add("Remove group " + text(group.label) + ".")
  for (const app of live.apps) if (!next.has(app.id)) add("Unpublish " + text(app.title) + " and keep the company object, roles and records.")
  return changes
}
