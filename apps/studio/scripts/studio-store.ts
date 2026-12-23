import { enforcedRules } from "../exact/record-model.ts"
import { Database } from "bun:sqlite"
import { chmodSync, existsSync, lstatSync, realpathSync } from "node:fs"
import { join } from "node:path"
import { randomUUID } from "node:crypto"
import { describeSources, installer, installModules, type FirstRoles, type SourceModule } from "./source-modules.ts"
import { domainImpact } from "./studio-domain-impact.ts"
import { accessText, releaseChanges, type ReleaseChanges, type Sides } from "./studio-release-changes.ts"
import { impactGroups, releaseGroup } from "./studio-impact-view.ts"
import { dutyChanges, type ImpactSession } from "./studio-impact.ts"
import type { ReleaseGroup } from "../exact/studio-view.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { isDeepStrictEqual } from "node:util"
import { StoredReleaseSchema } from "../exact/studio-boundary.ts"
import { decodeBlueprint, decodeStrict } from "../exact/studio-schema.ts"
import { readBlueprint } from "./studio-ontology.ts"
import { objectGrants } from "./studio-permissions.ts"
import { createFinancePolicyReader, installedFinance } from "./studio-finance.ts"
import { rebaseDraft } from "./studio-rebase.ts"
import { accessChanges, accessObjects } from "./studio-access-map.ts"
import { advisorySummary, findings, isWriteGapLine, writeGaps, type WriteGap } from "./studio-findings.ts"
import { differences, listedChanges, personChanges, releaseStory, ruleEffects, type CheckedEffect, type StoryReaders } from "./studio-release-story.ts"
import { nothingOpen, sealedGroups, sealedPages, sealedStory, unseenIn, type Closed, type Unseen } from "./studio-closed.ts"
import type { AccessGap, PageChange, ReleaseDifference, ReleaseStory } from "../exact/release-review.ts"
import type { OpenPage } from "./applet-files.ts"
import { readSourceRules } from "./source-rules.ts"
import { Stopped, Unpublished } from "./studio-form-errors.ts"
import { limitHistory } from "./value-limits.ts"
import { hash } from "./screen-admission.ts"
import type { ReportCatalog,ReportIndex } from "./installed-reports.ts"
import { Outdated, Unmovable, type RecordMatch, type DefinitionsPlan, type NativeRequest, type Target, type InstalledCatalog, type Compilation, compileBeside, compileProject, impact, installedPages, matchingRecords, scoped } from "./studio-compile.ts"
import { labelChanges } from "./record-labels.ts"
import { fieldNames, fieldPlace, fieldShapes, fieldStops, lastingText, newFields, stopText, repeatedText, storedText, type FieldShapes } from "./studio-field-stops.ts"
import { assignedDuties, checkAccessChange, checkBlueprint, assignedRoles, rolesOf, initial, blank, type Editor, type LiveVersion, type Person } from "./studio-project.ts"
import { told } from "./studio-told.ts"

const rightKinds = {act:"",read:"View records",show:"See protected",share:"Share protected"} as const
export type PageProblems = (artifacts: readonly unknown[], people: readonly (readonly string[])[]) => string[]
export type OpenPages = (artifacts: readonly unknown[], roles: readonly string[]) => OpenPage[]
export type Draft = { base: number; stamp: string; project: Blueprint; saved: boolean }
export type Review = { digest: string; groups: ReleaseGroup[]; plan: DefinitionsPlan; coverage: string[]; gaps: WriteGap[]; effects: CheckedEffect[] }

type Applied = { digest:string; snapshot:string; at:string; groups:ReleaseGroup[]; unseen?:Unseen[] }
type Sent = { request:string; applied?:Applied }
type Ready = Pick<Review,"plan" | "effects"> & { recordsAt:number; impactContext:string; artifacts:string; inputs:string; compiled:Compilation }
type Preview = Review & Ready & { pages:PageChange[]; unseen:Unseen[]; unsure:AccessGap[]; answers?:string; differs?:ReleaseDifference[]; binding:string }
type Row = { revision: number; content: string; digest: string }
type DraftRow = { base: number; stamp: string; content: string }

function keepPublishedObjects(before:Blueprint,next:Blueprint) {
  const sources=new Set(next.objects.map(object=>object.source))
  for (const object of before.objects) if (!sources.has(object.source))
    throw Error("Keep the published company object "+object.name+" even when no app uses it.")
}

const modelGroups = {removed:"Removed declarations",changed:"Model changes"}
const attempts = 3, writeWait = 2000, releaseWait = 30_000, earlyPause = 1500, earlyLife = 300_000
export const sentAs = (actor:string,stamp:string,digest:string) => hash([actor,stamp,digest])

function checkKept(installed:InstalledCatalog["artifacts"],next:InstalledCatalog["artifacts"]) {
  const names=new Set(next.map(item=>item.artifactId))
  const lost=installed.find(item=>!names.has(item.artifactId))
  if (lost) throw Error("“"+lost.artifactId.split(".").slice(1,-1).join(" ").replaceAll("_"," ")+"” is already published and cannot be removed. Put it back, or discard this draft.")
}

export function openStudioStore(home: string, dir: string, target: Target, people: Person[], catalog: () => Promise<InstalledCatalog>,reports?:ReportCatalog,incoming:readonly SourceModule[]=[],pageProblems:PageProblems=()=>[],openPages:OpenPages=()=>[],seedRoles:Record<string,readonly string[]>={},
  versionAt:(version:number) => Promise<InstalledCatalog|undefined>=async()=>undefined,tableRules=false) {
  const path = join(home,"studio.sqlite")
  if (existsSync(path) && (!lstatSync(path).isFile() || realpathSync(path) !== path))
    throw Error("Use a private Studio database.")
  const db = new Database(path,{create:true})
  chmodSync(path,0o600)
  db.exec("PRAGMA busy_timeout=3000; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL")
  db.exec("CREATE TABLE IF NOT EXISTS draft (actor TEXT PRIMARY KEY, base INTEGER NOT NULL, stamp TEXT NOT NULL, content TEXT NOT NULL)")
  db.exec("CREATE TABLE IF NOT EXISTS release (revision INTEGER PRIMARY KEY, content TEXT NOT NULL, digest TEXT NOT NULL, active INTEGER NOT NULL CHECK (active IN (0,1)))")
  db.exec("CREATE TABLE IF NOT EXISTS source (digest TEXT PRIMARY KEY, content TEXT NOT NULL)")
  db.exec("CREATE TABLE IF NOT EXISTS sent (revision INTEGER PRIMARY KEY, request TEXT NOT NULL)")
  db.exec("CREATE TABLE IF NOT EXISTS applied (revision INTEGER PRIMARY KEY, content TEXT NOT NULL)")
  const kept = db.query<{content:string},[string]>("SELECT content FROM source WHERE digest=?")
  const offered = new Map(incoming.map(module=>[hash(module.source),module.source]))
  const read = db.query<Row,[]>("SELECT revision,content,digest FROM release WHERE active=1 ORDER BY revision DESC LIMIT 1")
  const pending = db.query<Row,[]>("SELECT revision,content,digest FROM release WHERE active=0 ORDER BY revision DESC LIMIT 1")
  const saved = db.query<DraftRow,[string]>("SELECT base,stamp,content FROM draft WHERE actor=?")
  const previews = new Map<string,Preview>()
  const comparisons = new Map<string,{stamp:string;matches:RecordMatch[]}>()
  function recordMatches(actor:string,stamp:string) {
    const checked=comparisons.get(actor)
    return checked?.stamp===stamp ? checked.matches : []
  }
  const results = new Map<string,Map<string,"matched"|"changed"|"unavailable">>()
  const accessHistory = new Map<string,{stamp:string;project:Blueprint}[]>()
  const directory = hash(people)
  const financePolicy=createFinancePolicyReader(dir)
  let publishedFinance=installedFinance(blank(),[])
  let publishedReports:ReportIndex|undefined
  const decode = (row: Row): LiveVersion => {
    const raw = JSON.parse(row.content)
    if (hash(raw) !== row.digest || raw?.revision !== row.revision || raw.digest !== hash([raw.blueprint,raw.pages]))
      throw Error("The Studio release has changed on disk.")
    const value = decodeStrict(StoredReleaseSchema,raw)
    return {...value,blueprint:readBlueprint(value.blueprint)}
  }
  let live = read.get() ? decode(read.get()!) : initial()
  let busy = false
  let writes = 0
  let recordsAt = 0
  async function recordsSettled() {
    for (const limit=Date.now()+writeWait; writes;) {
      if (Date.now()>limit) throw new Outdated("Records are being changed. Try again in a moment.")
      await Bun.sleep(25)
    }
    return recordsAt
  }

  let refused = ""
  function sources(project:Blueprint):SourceModule[] {
    return (project.modules ?? []).map(({namespace,digest})=>{
      const source=offered.get(digest) ?? kept.get(digest)?.content
      if (source===undefined || hash(source)!==digest) throw Error("The source of the installed module "+namespace+" is missing from this workspace.")
      return {path:namespace+".norn.ts",source}
    })
  }
  function active() {
    return live
  }
  const untold:ReleaseStory={access:[],unknown:[],failed:true,released:false,checked:false,rules:[],changes:[],effects:[],gains:[],losses:[],findings:[],pages:[],unsure:[],concerns:[],differs:[],closed:[]}
  function original(revision:number) {
    if (!revision) return initial().blueprint
    if (revision===live.revision) return live.blueprint
    const row=db.query<Row,[number]>("SELECT revision,content,digest FROM release WHERE active=1 AND revision=?").get(revision)
    if (!row) throw Error("The original release could not be found.")
    return decode(row).blueprint
  }
  function draft(actor: string): Draft {
    const row = saved.get(actor)
    return row ? { base:row.base, stamp:hash([row.stamp,live.revision,live.digest,directory]), project:readBlueprint(JSON.parse(row.content),()=>original(row.base)), saved:true }
      : { base:live.revision, stamp:hash([actor,live.revision,live.digest,directory]), project:structuredClone(live.blueprint), saved:false }
  }
  const addresses = new Map<string,{owner:string;revision:number}>()
  let indexed = 0
  function releasedAddresses() {
    if (indexed < live.revision) {
      const after = db.query<Row,[number]>("SELECT revision,content,digest FROM release WHERE active=1 AND revision>? ORDER BY revision")
      for (const row of after.iterate(indexed)) {
        const {revision,blueprint} = decode(row)
        for (const app of blueprint.apps) {
          addresses.set(app.id,{owner:app.id,revision})
          for (const page of app.surfaces ?? []) addresses.set(page.id,{owner:app.id,revision})
        }
        indexed = revision
      }
    }
    return addresses
  }
  const limits = limitHistory(sources)
  let limited = 0
  function valueLimits() {
    if (limited < live.revision) {
      const after = db.query<Row,[number]>("SELECT revision,content,digest FROM release WHERE active=1 AND revision>? ORDER BY revision")
      for (const row of after.iterate(limited)) {
        limits.add(decode(row))
        limited = row.revision
      }
    }
    return limits.all()
  }
  function checkAddresses(before: Blueprint, next: Blueprint) {
    keepPublishedObjects(live.blueprint,next)
    for (const app of next.apps) {
      const current = before.apps.find(a => a.id === app.id)
      if (current && current.source!==app.source) throw Error("Keep the original company object at this app address.")
      if (!current) {
        const prior = releasedAddresses().get(app.id)
        if (prior) throw Error("The address " + app.id + " is reserved by release " + prior.revision +
          ". Choose another address or restore the original release to work with its retained records.")
      }
      for (const page of app.surfaces ?? []) if (!current?.surfaces?.some(p => p.id === page.id)) {
        const prior = releasedAddresses().get(page.id)
        if (prior && prior.owner !== app.id)
          throw Error("The address " + page.id + " belongs to a different app in release " + prior.revision + ". Choose another page address.")
      }
    }
  }
  function history(item = "") {
    const rows = db.query<Row,[]>("SELECT revision,content,digest FROM release WHERE active=1 ORDER BY revision DESC LIMIT 32").all()
    const requested = Number(item)
    if (Number.isSafeInteger(requested) && requested > 0 && requested < (rows.at(-1)?.revision ?? 0)) {
      const row = db.query<Row,[number]>("SELECT revision,content,digest FROM release WHERE active=1 AND revision=?").get(requested)
      if (row) rows.push(row)
    }
    return rows.map(row => {
      const {revision,author,at,blueprint,receipt} = decode(row)
      return {revision,author,at,receipt,titles:[...(blueprint.modules ?? []).map(m=>m.namespace),...(blueprint.domains ?? []).map(d=>d.namespace),...blueprint.apps.map(a => a.title)]}
    })
  }
  function previous(revision: number) {
    const row = db.query<Row,[number]>("SELECT revision,content,digest FROM release WHERE active=1 AND revision=?").get(revision)
    if (!row || row.revision >= live.revision) throw Error("Choose a previous release.")
    const prior = decode(row).blueprint
    const current = live.blueprint
    const objects = prior.objects.map(object=>{
      const existing=current.objects.find(item=>item.source===object.source)
      if (!existing) return object
      for (const key of Object.keys(object.bindings))
        if (Object.hasOwn(existing.bindings,key)) object.bindings[key]=existing.bindings[key]!
      return object
    })
    for (const object of current.objects) if (!objects.some(item=>item.source===object.source)) objects.push(object)
    const duties = [...current.duties,...prior.duties.filter(duty=>!current.duties.some(item=>item.id===duty.id))]
    const {sourceRules:_,...rest}=current
    return {...rest,...prior.sourceRules ? {sourceRules:prior.sourceRules} : {},domains:prior.domains ?? [],apps:prior.apps,objects,duties}
  }
  function assertCurrent(editor: Editor, stamp: string, discard = false) {
    const current = draft(editor.id)
    if (current.stamp !== stamp || (!discard && current.base !== live.revision))
      throw Error("This draft or the published workspace changed. Reload and compare before continuing.")
    if (busy || pending.get()) throw Error("Studio is finishing a release. Refresh before continuing.")
    return current
  }
  async function quiet() {
    for (const limit=Date.now()+releaseWait; busy && Date.now()<limit;) await Bun.sleep(50)
  }
  const save = db.transaction((editor: Editor, stamp: string, input: Blueprint | number | null) => {
    const current = assertCurrent(editor,stamp,input === null)
    if (typeof input === "number" && current.saved) throw Error("Discard or publish your draft before restoring a release.")
    const project = typeof input === "number" ? previous(input) : input
    if (project === null) db.query("DELETE FROM draft WHERE actor=?").run(editor.id)
    else {
      checkAccessChange(current.project,project,editor)
      if (!isDeepStrictEqual(project.modules,live.blueprint.modules)) throw Error("Installed modules change through an installation.")
      checkBlueprint(project,people)
      if (typeof input !== "number") checkAddresses(current.project,project)
      const content = JSON.stringify(decodeBlueprint(project))
      if (Buffer.byteLength(content) > 400_000) throw Error("This draft is too large to save.")
      const unchanged = typeof input !== "number" && live.revision > 0 && isDeepStrictEqual(JSON.parse(content),JSON.parse(JSON.stringify(decodeBlueprint(live.blueprint))))
      if (unchanged) db.query("DELETE FROM draft WHERE actor=?").run(editor.id)
      else db.query("INSERT OR REPLACE INTO draft VALUES (?,?,?,?)").run(editor.id,current.base,randomUUID(),content)
    }
    previews.delete(editor.id)
    results.delete(editor.id)
    return draft(editor.id)
  })
  function previousAccess(actor:string,stamp:string) {
    const last = accessHistory.get(actor)?.at(-1)
    return last?.stamp===stamp ? last.project : undefined
  }
  function saveAccess(editor:Editor,stamp:string,before:Blueprint,project:Blueprint,undo:boolean) {
    const steps = previousAccess(editor.id,stamp) ? accessHistory.get(editor.id)! : []
    const next = save.immediate(editor,stamp,isDeepStrictEqual(project,live.blueprint) ? null : project)
    if (undo) {
      steps.pop()
      const last = steps.at(-1)
      if (last) last.stamp = next.stamp
    } else steps.push({stamp:next.stamp,project:before})
    accessHistory.set(editor.id,steps.slice(-20))
    return next
  }
  function compareDraft(editor: Editor, stamp: string) {
    const current = assertCurrent(editor,stamp,true)
    if (!current.saved || current.base >= live.revision) throw Error("There is no newer release to compare.")
    const result = rebaseDraft(original(current.base),live.blueprint,current.project,financePolicy,
      current.project.sourceRules?.length || live.blueprint.sourceRules?.length ? readSourceRules(sources(live.blueprint)) : [])
    if (!result.conflicts.length) {
      try {
        checkAccessChange(live.blueprint,result.project,editor)
        checkBlueprint(result.project,people)
        checkAddresses(live.blueprint,result.project)
      } catch (error) {
        result.conflicts.push(error instanceof Error ? error.message : "The combined changes cannot be saved.")
      }
    }
    return result
  }
  const rebase = db.transaction((editor: Editor, stamp: string) => {
    const result = compareDraft(editor,stamp)
    if (result.conflicts.length) throw Error("Review the overlapping changes before continuing.")
    db.query("DELETE FROM draft WHERE actor=?").run(editor.id)
    const next = hash(result.project) === hash(live.blueprint) ? null : result.project
    return save(editor,draft(editor.id).stamp,next)
  })
  const stage = db.transaction((value:LiveVersion, sent:Sent) => {
    db.query("INSERT INTO release VALUES (?,?,?,0)").run(value.revision,JSON.stringify(value),hash(value))
    db.query("INSERT OR REPLACE INTO sent VALUES (?,?)").run(value.revision,sent.request)
    if (sent.applied) db.query("INSERT OR REPLACE INTO applied VALUES (?,?)").run(value.revision,JSON.stringify(sent.applied))
  })
  function settled(editor:Editor,stamp:string,digest:string,binding:string) {
    const row = db.query<{revision:number},[string]>("SELECT revision FROM sent JOIN release USING (revision) WHERE request=? AND active=1").get(sentAs(editor.id,stamp,digest))
    const review = activeReview(editor.id,binding)
    const outcome = row ? "published" as const : !editor.publish ? "changed" as const : draft(editor.id).base!==live.revision ? "overtaken" as const : draft(editor.id).stamp!==stamp ? "changed" as const :
      review?.digest===digest ? "ready" as const : review?.answers===digest ? "differs" as const : "recheck" as const
    return {revision:row?.revision ?? 0,outcome}
  }
  function applied(revision:number) {
    const row = db.query<{content:string},[number]>("SELECT content FROM applied WHERE revision=?").get(revision)
    return row ? JSON.parse(row.content) as Applied : undefined
  }
  function commit(value: LiveVersion, unchanged=false, sent:Sent={request:""}) {
    db.transaction(() => {
      if (unchanged) stage(value,sent)
      const row = pending.get()
      if (!row || row.revision !== live.revision+1 || !isDeepStrictEqual(decode(row),value)) throw Error("Release changed during publication.")
      db.query("UPDATE release SET active=1 WHERE revision=?").run(row.revision)
      db.query("DELETE FROM draft WHERE actor=?").run(value.author)
    }).immediate()
    live = value
    previews.clear()
    results.clear()
  }
  const installedAs = (installed: InstalledCatalog,value: LiveVersion) => installed.version === value.nativeVersion && (!value.revision || installed.receiptSha256 === value.receipt)
  async function currentCatalog() {
    const installed = await catalog()
    if (installedAs(installed,live)) return installed
    await quiet()
    const at = live.revision, again = await catalog()
    if (at!==live.revision || busy || pending.get()) throw new Outdated("The installed definitions, records or access changed. Review the draft again.")
    if (!installedAs(again,live)) throw new Unpublished("elsewhere")
    return again
  }
  const shapes = new Map<number,FieldShapes>()
  async function checkFields(installed:InstalledCatalog["artifacts"],next:readonly unknown[],project:Blueprint) {
    const old = fieldShapes(installed), now = fieldShapes(next), past:FieldShapes[] = []
    if (!tableRules && newFields(old,now)) for (let version=live.nativeVersion-1; version>0; version--) {
      const known = shapes.get(version) ?? fieldShapes(scoped(target,(await versionAt(version))?.artifacts ?? []))
      shapes.set(version,known)
      past.push(known)
    }
    const [stop] = fieldStops(old,now,past,tableRules)
    const names = fieldNames([project,live.blueprint],[...next,...installed])
    if (stop) throw new Stopped(stopText(stop,names),fieldPlace(project,stop.type,stop.fields,names))
    return fieldStops(now,old,[old],tableRules).map(change => lastingText(change,names,project.objects.some(object => change.type.startsWith(object.source+".") && object.model.fields.some(field => change.fields.includes(field.key) && !field.required))))
  }
  async function planned(native:NativeRequest,installed:InstalledCatalog["artifacts"],compiled:Compilation,project:Blueprint,impactContext:string,count?:ImpactSession["visibleCount"],signal?:AbortSignal) {
    try { return await native("plan",compiled.artifacts,live.nativeVersion,{impactContext},signal) }
    catch (error) {
      if (!(error instanceof Unmovable)) throw error
      const next = JSON.parse(compiled.artifacts), names = fieldNames([project,live.blueprint],[...next,...installed])
      const found = await storedText(fieldShapes(installed),fieldShapes(next),names,async type => { const rows = await count?.(live.blueprint,type); return rows===undefined ? undefined : rows>0 })
      throw found ? new Stopped(found.text,fieldPlace(project,found.type,found.fields,names),error) : error
    }
  }
  async function recover() {
    const row = pending.get()
    if (!row && !live.revision) return
    const installed = await catalog()
    const matches = (value: LiveVersion) => installed.version === value.nativeVersion && installed.receiptSha256 === value.receipt
    const validate = (value: LiveVersion) => {
      if (!matches(value) || !isDeepStrictEqual(installedPages(dir,target,value,installed),value.pages))
        throw Error("Studio and the cell disagree about the active definitions. Check the installed release.")
      const reportsAtRelease=reports?.(target,installed.artifacts,value.receipt,value.pages)
      publishedFinance=installedFinance(value.blueprint,scoped(target,installed.artifacts))
      publishedReports=reportsAtRelease
    }
    if (row) {
      const candidate = decode(row)
      if (candidate.nativeVersion!==live.nativeVersion && matches(candidate)) {
        validate(candidate)
        commit(candidate)
        return
      }
      if (live.revision) validate(live)
      else if (installed.version !== live.nativeVersion) throw Error("Check the installed cell before opening the interrupted release.")
      db.query("DELETE FROM release WHERE active=0 AND revision=?").run(row.revision)
    } else validate(live)
  }
  function compilation(project: Blueprint) {
    return compileProject(dir,target,project,people,sources(project))
  }
  function recordCase(editor:Editor,stamp:string,app:string,key:string,state:"matched"|"changed"|"unavailable") {
    const {project}=assertCurrent(editor,stamp)
    if (!project.apps.find(item=>item.id===app)?.examples?.some(test=>test.key===key))
      throw Error("Choose a saved test in this draft.")
    const tests=results.get(editor.id) ?? new Map<string,"matched"|"changed"|"unavailable">()
    if (tests.get(app+"/"+key)!==state) previews.delete(editor.id)
    tests.set(app+"/"+key,state)
    results.set(editor.id,tests)
  }
  function caseSummary(actor:string,project:Blueprint) {
    let caution=false
    const rows=project.apps.flatMap(app=>{
      if (!app.examples?.length) return []
      const states=app.examples.map(test=>results.get(actor)?.get(app.id+"/"+test.key))
      if (states.some(state=>state!=="matched")) caution=true
      const counts=([["matched","matched"],["changed","changed"],["unavailable","could not run"],[undefined,"untested"]] as const)
        .flatMap(([state,label])=>{
          const count=states.filter(item=>item===state).length
          return count ? [count+" "+label] : []
        })
      return [[app.title,...counts].join(" · ")]
    })
    return releaseGroup("Saved tests",rows,caution ? "caution" : "normal")
  }
  function caseConcerns(actor:string,project:Blueprint) {
    return project.apps.flatMap(app=>{
      const states=(app.examples ?? []).map(test=>results.get(actor)?.get(app.id+"/"+test.key))
      const told=(state:string|undefined,text:string)=>{ const count=states.filter(item=>item===state).length; return count ? [text+" "+count+"."] : [] }
      return [...told("changed","Saved tests of "+app.title+" that give a different result now:"),
        ...told("unavailable","Saved tests of "+app.title+" that could not run:"),
        ...told(undefined,"Saved tests of "+app.title+" that have not been run on this draft:")]
    })
  }
  const changeText=(sides:Sides)=>listedChanges(sides,sources(sides.project))
  let compared:{key:string;changes:ReleaseChanges}|undefined
  function draftChanges(actor:string,project:Blueprint) {
    const key=hash([actor,live.revision,live.digest,project])
    if (compared?.key!==key) compared={key,changes:releaseChanges({live:live.blueprint,project},people,actor,{before:publishedFinance,after:financePolicy},changeText)}
    return compared.changes
  }
  const changeGroups=({access,unknown}:ReleaseChanges)=>[releaseGroup("Access",accessText(access)),
    releaseGroup("Other changes",unknown.map(name=>"Other change: "+name))].filter(group=>group.rows.length)
  function releasedChanges(revision:number,closed:Closed) {
    const row=db.query<{revision:number},[number]>("SELECT revision FROM release WHERE active=1 AND revision<? ORDER BY revision DESC LIMIT 1").get(revision)
    const sides={live:original(row?.revision ?? 0),project:original(revision)}
    const changes=releaseChanges(sides,people,"",{before:financePolicy,after:financePolicy},changeText), model=domainImpact(sides.live,sides.project), modules=sources(sides.project)
    return {
      story:sealedStory(releaseStory(sides.live,sides.project,modules,{...changes,released:true,gains:[],losses:[],concerns:[]}),closed),
      groups:sealedGroups([...changeGroups(changes),releaseGroup("Changes",[...model.removals,...model.changes,...impact(sides.live,sides.project,modules,Infinity)])].filter(group=>group.rows.length),sides,modules,closed),
    }
  }
  function released(revision:number,closed:Closed):{story:ReleaseStory;groups:ReleaseGroup[]} {
    try { return releasedChanges(revision,closed) }
    catch { return {story:{...untold,released:true},groups:[]} }
  }
  function draftGroups(actor:string,project:Blueprint,pages?:PageChange[]) {
    const model=domainImpact(live.blueprint,project)
    const access=accessChanges(live.blueprint,project,people,publishedFinance,financePolicy)
    const listed=(change:"gains"|"loses")=>pages ? pages.flatMap(({person,rights,...seen}) => {
      const moved=change==="gains" ? rights.gains : rights.losses, titles=change==="gains" ? seen.gains : seen.losses
      const all=[...titles.map(title=>title+" (page)"),...moved.map(({kind,limit,name,object})=>[rightKinds[kind],name,limit && "["+limit+"]"].filter(Boolean).join(" ")+(object && " ("+object+")"))]
      return all.length ? [person+" · "+all.join(", ")] : []
    }) : access.flatMap(item=>item[change].length ? [item.person+" · "+item[change].map(gain=>gain.action+" ("+gain.object+")").join(", ")] : [])
    return [
      ...changeGroups(draftChanges(actor,project)),
      releaseGroup("People who gain access",listed("gains"),"grant"),
      releaseGroup("People who lose access",listed("loses"),"remove"),
      releaseGroup(modelGroups.removed,model.removals,"remove"),
      releaseGroup(modelGroups.changed,model.changes),
      releaseGroup("Changes",impact(live.blueprint,project,sources(project),Infinity)),caseSummary(actor,project),
    ].filter(group=>group.rows.length)
  }
  let left:{digest:string;parts:string[]}|undefined
  async function leftOut() {
    const digest=live.revision+"-"+live.digest
    if (left?.digest!==digest) left={digest,parts:pageProblems((await catalog()).artifacts,people.map(person=>assignedRoles(live.blueprint,person.id)))}
    return left.parts
  }
  async function checkPages(project:Blueprint,artifacts:unknown[]) {
    const found=pageProblems(artifacts,people.map(person=>assignedRoles(project,person.id)))
    if (!found.length) return
    const known=await leftOut()
    const [problem]=found.filter(item=>!known.includes(item))
    if (problem) throw Error("This change would leave part of a page without what it shows. "+problem+". Undo your last change, or ask the person who maintains the model.")
  }
  const gapKey=(gap:WriteGap)=>gap.type+" "+gap.action
  let earlier:{digest:string;keys:Set<string>}|undefined
  function earlierGaps() {
    const digest=live.revision+"-"+live.digest
    if (earlier?.digest!==digest) {
      const compiled=live.revision ? compilation(live.blueprint) : undefined
      earlier={digest,keys:new Set(compiled ? writeGaps(compiled.report,JSON.parse(compiled.artifacts)).own.map(gapKey) : [])}
    }
    return earlier.keys
  }
  function coverageOf(project:Blueprint) {
    const assignments = objectGrants(project), held = new Set(assignedDuties(project))
    return accessObjects(project,financePolicy).flatMap(({source,actions}) => {
      const object = project.objects.find(item => item.source === source)
      if (!object) return []
      const grants = assignments.filter(a => a.source === source)
      const warn = rolesOf(object).filter(role => !grants.some(grant => grant.role === role.key)).map(role => {
        const duty = object.bindings[role.key]!, idle = actions.filter(action => action.holders.has(duty) && ![...action.holders.keys()].some(id => held.has(id)))
        return "Nobody has the " + role.label + " role in " + object.name + " yet" + (idle.length ? ", so nobody can do this: " + idle.map(action => action.label).join(", ") : "") + "."
      })
      const independent = object.kind !== "records" || object.model.steps.some(s => s.independent) ||
        enforcedRules(object.model).some(rule => rule.kind && rule.kind !== "condition")
      if (independent && new Set(grants.map(g => g.user)).size < 2)
        warn.push(object.name + " needs a second person with a role. Nobody can review their own work.")
      return warn
    })
  }
  const steps = new Map<string,string>()
  const step = (actor:string) => steps.get(actor) ?? ""
  let early: {actor:string;stamp:string;binding:string;at:number;begun:boolean;stop:AbortController;ready:Promise<Ready | undefined>;hurry:(() => void) | undefined;soon:() => void} | undefined
  function halt(actor=early?.actor) {
    if (early?.actor!==actor) return
    early?.stop.abort()
    early = undefined
  }
  function ahead(editor:Editor,stamp:string,native:NativeRequest,session:ImpactSession,readers:StoryReaders,current:() => Promise<boolean>) {
    const last = early?.ready
    halt()
    const stop = new AbortController(), {signal} = stop, asked = Promise.withResolvers<void>()
    const mine = {actor:editor.id,stamp,binding:session.binding,at:Date.now(),begun:false,stop,ready:Promise.resolve<Ready | undefined>(undefined),hurry:readers.hurry,soon:asked.resolve}
    mine.ready = (async () => {
      await Promise.race([Bun.sleep(earlyPause),asked.promise])
      await last
      if (signal.aborted || steps.size || !await current()) return
      mine.begun = true
      const {effects,...found} = await prepare(editor,stamp,native,session,undefined,readers,signal)
      const checked = await effects
      return checked.some(effect => effect.problem) ? undefined : {...found,effects:checked}
    })().catch(() => undefined)
    early = mine
  }
  function soon(actor:string,stamp:string) {
    if (early?.actor===actor && early.stamp===stamp) early.soon()
  }
  async function prepared(editor:Editor,stamp:string,binding:string) {
    const found = early
    if (!found?.begun || found.actor!==editor.id || found.stamp!==stamp || found.binding!==binding || Date.now()-found.at>earlyLife) { halt(); return }
    steps.set(editor.id,"Checking the draft and access")
    found.hurry?.()
    const ready = await found.ready
    if (early===found) early = undefined
    return found.stop.signal.aborted ? undefined : ready
  }
  async function prepare(editor:Editor,stamp:string,native:NativeRequest,session:ImpactSession,prior?:Ready,readers?:StoryReaders,signal?:AbortSignal) {
    const {project} = assertCurrent(editor,stamp)
    if (hash(live.blueprint) === hash(project)) throw Error("Make a change before reviewing a release.")
    checkAccessChange(live.blueprint,project,editor)
    keepPublishedObjects(live.blueprint,project)
    const note = (text:string) => { if (!signal) steps.set(editor.id,text) }
    if (!signal) comparisons.delete(editor.id)
    note("Checking the draft and access")
    const from = await recordsSettled()
    const installed = scoped(target,(await currentCatalog()).artifacts)
    const inputs = hash([project,people,sources(project),installed.map(item=>item.artifactId)])
    const compiled = prior?.inputs===inputs ? prior.compiled : await compileBeside(signal,readers?.turn ?? (work => work()),dir,target,project,people,sources(project),signal ? () => {} : matches=>comparisons.set(editor.id,{stamp,matches}),
      new Set(installed.map(item=>item.artifactId)))
    for (const {type,name,field,removed} of labelChanges(installed,JSON.parse(compiled.artifacts))) {
      const place=(field ? "“"+field.replaceAll("_"," ")+"” on " : "")+"“"+name+"”"
      if (removed) throw Error("The information label of "+place+" is published and cannot be removed. Put it back, or discard this draft.")
      if (await session.visibleCount?.(live.blueprint,type)!==0) throw Error("Choose who may see "+place+" before its first record is saved. "+
        (field ? "Add a new optional field instead." : "Create a new object instead."))
    }
    if (live.revision) checkKept(installed,JSON.parse(compiled.artifacts))
    await checkPages(project,JSON.parse(compiled.artifacts))
    signal?.throwIfAborted()
    const nextReports=reports?.(target,JSON.parse(compiled.artifacts),compiled.receipt,compiled.pages)
    const impactContext=hash([target.id,target.environmentId,editor,session.binding,stamp,live.revision,live.digest,
      live.receipt,live.nativeVersion,live.at,hash(project),hash(compiled.artifacts),compiled.pages,
      ...(nextReports ? [nextReports.pages] : [])])
    const same = prior?.recordsAt===from && prior.impactContext===impactContext && prior.artifacts===compiled.artifacts ? prior : undefined
    const pinned = same?.plan
    const side = (blueprint:Blueprint,artifacts:readonly unknown[]) => {
      const opened = new Map<string,OpenPage[]>()
      return {blueprint,artifacts,roles:(person:string) => [...new Set([...assignedRoles(blueprint,person),...seedRoles[person] ?? []])].sort(),pages:(roles:readonly string[]) => {
        const key = roles.join(), pages = opened.get(key) ?? openPages(artifacts,roles)
        opened.set(key,pages)
        return pages
      }}
    }
    const current = side(live.blueprint,installed), mine = current.pages(current.roles(editor.id))
    const pageOf = (type:string) => {
      const [source] = type.split("."), own = live.blueprint.objects.some(object => object.source===source)
      if (!own) return !mine.some(page => page.type===type) ? "" : live.pages.find(page => page.source===type)?.id ?? mine.find(page => page.type===type)!.id
      return objectGrants(live.blueprint).some(grant => grant.user===editor.id && grant.source===source) ? live.blueprint.apps.find(app => app.source===source)?.id ?? "" : ""
    }
    const reads = [[project,financePolicy],[live.blueprint,publishedFinance]] as const, named = reads.map(([blueprint,read]) => accessObjects(blueprint,read))
    const {pages:moved,unsure} = personChanges(current,side(project,JSON.parse(compiled.artifacts)),sources(project),people,editor.id,(type,action) => {
      const object = named.flatMap(objects => objects.filter(item => item.source===type.split(".")[0]))[0]
      return object && {object:object.label,name:object.actions.find(item => item.id===action)?.label ?? ""}
    })
    const closed = readers?.closed ?? nothingOpen((live.blueprint.modules ?? []).map(module=>module.namespace))
    const pages = sealedPages(moved,closed), unseen = unseenIn(moved,{live:live.blueprint,project},sources(project),closed)
    const effects = same ? Promise.resolve(same.effects) : readers ? ruleEffects(live.blueprint,project,sources(project),compiled.artifacts,people,readers,pageOf) : Promise.resolve<CheckedEffect[]>([])
    effects.catch(()=>undefined)
    note("Checking what the engine will change")
    const plan = pinned ?? await planned(native,installed,compiled,project,impactContext,session.visibleCount,signal)
    const lasting = await checkFields(installed,JSON.parse(compiled.artifacts),project)
    if (plan.receiptSha256!==compiled.receipt) throw Error("The installed definitions differ from the checked project.")
    if (plan.baseVersion !== live.nativeVersion || !plan.impactSnapshot)
      throw Error("The cell cannot pin this release. Check the installed version and review it again.")
    assertCurrent(editor,stamp)
    return {project,nextReports,pages,unseen,unsure,lasting,plan,effects,impactContext,recordsAt:from,artifacts:compiled.artifacts,inputs,compiled}
  }
  async function inspect(editor: Editor, stamp: string, native: NativeRequest, session:ImpactSession, prior?:Ready, readers?:StoryReaders) {
    const {project,nextReports,pages,unseen,unsure,lasting,plan,effects,impactContext,recordsAt:from,inputs,compiled} = await prepare(editor,stamp,native,session,prior,readers)
    const evidence=await session.capture({live,project,compiled,plan,stamp})
    const affected=domainImpact(live.blueprint,project).affected
    const records:string[]=[]
    for (const id of affected) {
      const count=await session.visibleCount?.(live.blueprint,id)
      records.push(id+" · "+(count===undefined ? "Record count unavailable for this account." :
        count+" visible record"+(count===1?"":"s")+" in the current workspace."))
    }
    assertCurrent(editor,stamp)
    const capabilities=dutyChanges(live.blueprint,project,publishedFinance,compiled,live.pages,{before:publishedReports,after:nextReports})
    const coverage = coverageOf(project), covered = coverageOf(live.blueprint)
    const candidate = JSON.parse(compiled.artifacts), gaps = writeGaps(compiled.report, candidate), before = earlierGaps()
    const fresh = gaps.own.filter(gap => !before.has(gapKey(gap))), known = gaps.own.filter(gap => before.has(gapKey(gap)))
    const lines = plan.diagnostics.filter(line => !isWriteGapLine(line, gaps.count))
    const details = findings(compiled.report, candidate, lines)
    const groups = [
      ...draftGroups(editor.id,project,pages),
      releaseGroup("Existing records in affected types",records,"caution"),
      ...impactGroups(target,live,editor.id,plan,capabilities,evidence),
      releaseGroup("Advisories",[...coverage,...lines.map(advisorySummary)],"warning"),
      releaseGroup("Already there before",known.map(gap => "No access rule: " + gap.action + " (" + gap.object + ")")),
      releaseGroup("Built-in packs · Not usable yet: no access rule",gaps.packs),
      releaseGroup("Access and object lineage",details),
    ].filter(group=>group.rows.length)
    const digest = hash([impactContext,plan,evidence,groups,gaps])
    steps.set(editor.id,"Checking past records")
    const checked = await effects
    if (recordsAt!==from) throw new Outdated("Records kept changing during the check. Review the release again.")
    return { reviewed:{ digest,groups,plan,gaps:fresh,pages,unseen,unsure,coverage:[...lasting,...coverage.filter(line=>!covered.includes(line))],effects:checked,impactContext,recordsAt:from,binding:session.binding,artifacts:compiled.artifacts,inputs,compiled }, compiled, project, nextReports }
  }
  function activeReview(actor:string,binding:string) {
    const preview=previews.get(actor)
    return preview?.binding===binding ? preview : undefined
  }
  function story(actor:string,project:Blueprint,binding:string):ReleaseStory {
    try { return toldStory(actor,project,binding) }
    catch { return untold }
  }
  const startOf=(actor:string)=>original(draft(actor).base)
  function storyBefore(actor:string):ReleaseStory {
    const {base,project}=draft(actor), live=original(base)
    try { return releaseStory(live,project,sources(project),{...releaseChanges({live,project},people,actor,{before:financePolicy,after:financePolicy},changeText),gains:[],losses:[],concerns:[]}) }
    catch { return untold }
  }
  function toldStory(actor:string,project:Blueprint,binding:string) {
    const review=activeReview(actor,binding), groups=draftGroups(actor,project)
    const lines=(label:string,tone?:string)=>groups.filter(group=>group.label===label && (!tone || group.tone===tone)).flatMap(group=>group.rows.map(row=>row.label))
    return releaseStory(live.blueprint,project,sources(project),{...draftChanges(actor,project),
      gains:review ? [] : lines("People who gain access"),losses:review ? [] : lines("People who lose access"),
      concerns:[...review?.coverage ?? [],...review ? caseConcerns(actor,project) : []],...review ? {pages:review.pages,unsure:review.unsure,effects:review.effects.map(({hits:_,...effect})=>effect),gaps:review.gaps,...review.differs ? {differs:review.differs} : {}} : {},
    })
  }
  async function review(editor: Editor, stamp: string, native: NativeRequest, session:ImpactSession,readers?:StoryReaders) {
    previews.delete(editor.id)
    let ready = await prepared(editor,stamp,session.binding)
    for (let left=attempts;;) try {
      const start = ready
      ready = undefined
      const {reviewed} = await inspect(editor,stamp,native,session,start,readers)
      assertCurrent(editor,stamp)
      previews.set(editor.id,reviewed)
      return reviewed
    } catch (error) {
      if (!(error instanceof Outdated) || !--left) throw error
    } finally { steps.delete(editor.id) }
  }
  const steady=(groups:ReleaseGroup[])=>groups.filter(group=>!["Existing records in affected types","Review scope"].includes(group.label))
  async function publish(editor: Editor, stamp: string, digest: string, native: NativeRequest, current: () => Promise<boolean>, session:ImpactSession, readers:StoryReaders) {
    const moved = (error?:unknown) => {
      const now=draft(editor.id)
      if (now.base!==live.revision) throw new Unpublished("overtaken")
      if (now.stamp!==stamp && !(error instanceof Unpublished)) throw new Unpublished("changed")
    }
    await quiet()
    moved()
    const prior = activeReview(editor.id,session.binding)
    if (!editor.publish) throw new Unpublished("changed")
    if (!digest || prior?.digest !== digest) throw new Unpublished("recheck")
    for (let attempt=0; attempt<attempts; attempt++) try {
      const { reviewed, compiled, project, nextReports } = await inspect(editor,stamp,native,session,attempt ? undefined : prior,readers)
      moved()
      if (reviewed.impactContext!==prior.impactContext || !await current()) throw new Unpublished("changed")
      assertCurrent(editor,stamp)
      if (previews.get(editor.id)?.digest !== digest) throw new Unpublished("recheck")
      const differs = differences(prior.effects,reviewed.effects,!isDeepStrictEqual(steady(prior.groups),steady(reviewed.groups)))
      if (differs.length) {
        previews.set(editor.id,{...reviewed,answers:digest,differs})
        throw new Unpublished("differs")
      }
      if (writes || recordsAt!==reviewed.recordsAt) continue
      steps.set(editor.id,"Publishing the release")
      const published=await release(project,compiled,reviewed.plan,reviewed.impactContext,editor.id,native,nextReports,{request:sentAs(editor.id,stamp,digest),
        applied:{digest:reviewed.digest,snapshot:reviewed.plan.impactSnapshot ?? "",at:new Date().toISOString(),groups:reviewed.groups,unseen:reviewed.unseen}})
      if (refused) refused="Your release is published. Try the update again."
      return published
    } catch (error) {
      await quiet()
      moved(error)
      if (!(error instanceof Outdated)) throw error
    } finally { steps.delete(editor.id) }
    throw new Unpublished("moving")
  }
  async function release(project:Blueprint,compiled:Compilation,plan:DefinitionsPlan,impactContext:string,author:string,native:NativeRequest,nextReports?:ReportIndex,sent:Sent={request:""}) {
    halt()
    busy = true
    try {
      const value: LiveVersion = { blueprint:project, pages:compiled.pages, revision:live.revision+1,
        author, at:new Date().toISOString(), nativeVersion:plan.nextVersion, receipt:plan.receiptSha256,
        digest:hash([project,compiled.pages]) }
      const policies=installedFinance(project,JSON.parse(compiled.artifacts))
      if (!plan.impactSnapshot) throw Error("Review this release with a snapshot before publishing.")
      if (!plan.unchanged) stage(value,sent)
      try {
        const applied = await native("apply",compiled.artifacts,plan.baseVersion,
          {impactContext,expectedSnapshot:plan.impactSnapshot})
        if (applied.nextVersion !== value.nativeVersion || applied.receiptSha256 !== value.receipt ||
            applied.impactSnapshot!==plan.impactSnapshot || applied.unchanged!==plan.unchanged)
          throw Error("The installed definitions differ from the review.")
        commit(value,plan.unchanged,sent)
        publishedFinance=policies
        publishedReports=nextReports
        earlier={digest:live.revision+"-"+live.digest,keys:new Set(writeGaps(compiled.report,JSON.parse(compiled.artifacts)).own.map(gapKey))}
      } catch (error) {
        if (!(error instanceof Outdated)) previews.delete(author)
        await recover()
        if (live.revision !== value.revision && error instanceof Unmovable) {
          const next = JSON.parse(compiled.artifacts), installed = (await catalog()).artifacts, names = fieldNames([project,live.blueprint],[...next,...installed])
          const found = repeatedText(fieldShapes(installed),fieldShapes(next),names)
          throw new Stopped(found?.text ?? told("Existing records don’t fit this change.",{}),found && fieldPlace(project,found.type,found.fields,names),error)
        }
        if (live.revision !== value.revision) throw error instanceof Outdated ? error : Error("Publication failed. Your saved draft is still available.",{cause:error})
      }
      return live
    } finally { busy = false }
  }
  async function install(native:NativeRequest,firstRoles:FirstRoles) {
    refused = ""
    try { await installSources(native,firstRoles) }
    catch (error) {
      if (!live.blueprint.modules?.length) throw error
      refused = error instanceof Error ? error.message : "The updated source could not be installed."
    }
  }
  async function installSources(native:NativeRequest,firstRoles:FirstRoles) {
    const project=installModules(live.blueprint,describeSources(target,incoming),firstRoles,people)
    if (!project) return
    for (const module of incoming) db.query("INSERT OR IGNORE INTO source VALUES (?,?)").run(hash(module.source),module.source)
    const compiled=compilation(project)
    const impactContext=hash([target.id,target.environmentId,installer,live.revision,live.digest,live.receipt,live.nativeVersion,hash(project),hash(compiled.artifacts)])
    const installed=scoped(target,(await catalog()).artifacts)
    const plan=await planned(native,installed,compiled,project,impactContext)
    await checkFields(installed,JSON.parse(compiled.artifacts),project)
    if (plan.receiptSha256!==compiled.receipt || plan.baseVersion!==live.nativeVersion)
      throw Error("The cell cannot install this source on its current definitions.")
    await release(project,compiled,plan,impactContext,installer,native,reports?.(target,JSON.parse(compiled.artifacts),compiled.receipt,compiled.pages))
  }
  function beginWrite(changes:boolean) {
    if (busy || pending.get()) throw Error(told("Publication in progress",{}))
    if (!changes) return () => undefined
    writes++
    recordsAt++
    return () => { writes-- }
  }
  const reportPages=(roles:string[])=>publishedReports?.select(roles) ?? []
  return { recordMatches, matchingRecords:matchingRecords.bind(null,target),
    active, valueLimits, financePolicy, publishedFinance:()=>publishedFinance, reportPages, draft, history, checkAddresses, compareDraft, startOf, storyBefore, quiet, halt, ahead, soon, recordCase, draftGroups, released, step, story,
    restore:(editor:Editor,stamp:string,revision:number) => save.immediate(editor,stamp,revision),
    rebase:(editor:Editor,stamp:string) => rebase.immediate(editor,stamp), assertCurrent, compilation, review, publish, settled, install, sources, waiting:()=>refused ? incoming : [], refusedInstall:()=>refused, recover, beginWrite, leftOut,
    previousAccess,saveAccess,reviewed:activeReview,applied,
    blocked:() => busy || !!pending.get(), save:(actor: Editor,stamp:string,project:Blueprint|null) => save.immediate(actor,stamp,project),
    close:() => db.close() }
}

export type StudioStore = ReturnType<typeof openStudioStore>
