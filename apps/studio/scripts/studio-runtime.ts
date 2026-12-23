import { ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import { recordAccess } from "../exact/records.ts"
import { allowedEndpoints } from "./studio-permissions.ts"
import { installedFinance, type FinancePolicyReader } from "./studio-finance.ts"
import { projectWidgets } from "./view-access.ts"
import type { Outcome } from "../exact/studio-view.ts"
import { StudioRequestSchema } from "../exact/studio-boundary.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import { resolveApps, dutyOf } from "./studio-ontology.ts"
import { randomUUID } from "node:crypto"
import { rm } from "node:fs/promises"
import { join } from "node:path"
import { Outdated, Unmovable, type InstalledCatalog, type NativeRequest, type Target } from "./studio-compile.ts"
import { hurry, inTurn, openBench, testsWaiting, type Bench } from "./studio-trace.ts"
import { mappingPreview } from "../exact/pipeline.ts"
import { testImport } from "./studio-import.ts"
import { testDecision } from "./studio-decision-run.ts"
import { readRows, readText, record as isRecord, type Send } from "../exact/work-session.ts"
import { scopedPath } from "../exact/installed.ts"
import { captureImpact } from "./studio-impact.ts"
import { hash } from "./screen-admission.ts"
import type { Compilation } from "./studio-compile.ts"
import { studioEditor, type TestSession } from "./studio-editor.ts"
import { sourceObject } from "./studio-source-rules.ts"
import { sealedError, type Closed } from "./studio-closed.ts"
import { outcomeText, panelText, panelWords, refusalText } from "./studio-text.ts"
import { isArabic } from "../exact/area-text.ts"
import { sentAs, openStudioStore, type OpenPages, type PageProblems } from "./studio-store.ts"
import { rootOf, type FirstRoles, type SourceModule } from "./source-modules.ts"
import { asEditor, assignedApps, assignedRoles, studioMembers, type Installation, type Person, type StudioAccess } from "./studio-project.ts"
import { admittedCatalog } from "../exact/objects.ts"
import type { MemberModel } from "../exact/generated-model.ts"
import { closedTypes, isModelHome, type ModelReader, type Published } from "./studio-models.ts"
import { limitsFor } from "./value-limits.ts"
import { Stopped, Unpublished } from "./studio-form-errors.ts"
import type { ReportCatalog } from "./installed-reports.ts"
import type { StudioSession } from "./studio-session.ts"
import { told } from "./studio-told.ts"

type Runtime = {
  pageProblems:PageProblems
  openPages:OpenPages
  applets:(artifacts:unknown[]) => Published["applets"]
  reports?:ReportCatalog
  sources:readonly SourceModule[]; firstRoles:FirstRoles; seedRoles:FirstRoles; publishWaitSeconds:number; tableRules:boolean
  root:string; dir:string; target:Target; authority:StudioAccess; users:Person[]; origin:string
  launch:(home:string) => Promise<{ origin:string; close:() => Promise<void> }>
  sign:(session:StudioSession | null) => string
  signAs:(session:StudioSession,user:string,roles:string[]) => string
}

type Trial = Installation & {
  stamp:string; id:string; user:string; person:Person; origin:string; financePolicy:FinancePolicyReader
  timer: ReturnType<typeof setTimeout>; close:() => Promise<void>
}

export async function readCatalog(origin:string,target:Target,bearer:string):Promise<InstalledCatalog> {
  const data=await readVersion(origin,target,bearer)
  if (!data) throw Error("Could not read the installed cell definitions.")
  return data
}
const askAgain = 300_000

async function readVersion(origin:string,target:Target,bearer:string,version?:number):Promise<InstalledCatalog|undefined> {
  const query=new URLSearchParams({orgId:target.id,environmentId:target.environmentId,...(version===undefined ? {} : {version:String(version)})})
  const result=await fetch(origin + "/v1/definitions?" + query,{
    method:"GET",headers:{authorization:"Bearer "+bearer},cache:"no-store",redirect:"error",signal:AbortSignal.timeout(20_000),
  })
  if (version!==undefined && result.status===404) return undefined
  if (!result.ok) throw Error("Could not read the installed cell definitions.")
  const data:InstalledCatalog=await result.json()
  admittedCatalog(data,target.id,target.environmentId)
  return data
}

async function answered(url:string,init:RequestInit) {
  try {
    const response=await fetch(url,init)
    return {response,data:await response.json() as Record<string,unknown>}
  } catch (cause) { throw Error(told("The workspace did not answer in time. Your draft is saved. Try again.",{}),{cause}) }
}

export async function studioRuntime({root,dir,target,authority,users,origin,launch,sign,signAs,reports,sources,firstRoles,seedRoles,publishWaitSeconds,tableRules,pageProblems,openPages,applets}: Runtime) {
  const people = studioMembers(authority,users)
  const query = new URLSearchParams({orgId:target.id,environmentId:target.environmentId})
  const catalog=()=>readCatalog(origin,target,sign(null))
  const store = openStudioStore(join(root,"cells",target.id),dir,target,people,catalog,reports,sources,pageProblems,openPages,seedRoles,version=>readVersion(origin,target,sign(null),version),tableRules)
  let defined:{digest:string;published:Published}|undefined
  async function publishedModel() {
    const {revision,digest}=store.active(), key=revision+"-"+digest
    if (defined?.digest!==key) {
      const {artifacts}=await catalog()
      defined={digest:key,published:{artifacts,applets:applets(artifacts)}}
    }
    return defined.published
  }
  const bench = openBench(join(root,"cells",target.id)), asked = new Map<string,number>()
  const trials = new Map<string,Trial>()
  const answering = new Map<string,Promise<Outcome>>()
  const published = new Map<string,{request:string;outcome:Outcome}>()
  const publishing = new Map<string,Promise<unknown>>()
  const starting = new Set<string>()
  let closing = false

  function native(cell: string, session: StudioSession | null): NativeRequest {
    return async (op,artifacts,version,review,halted) => {
      if (op === "apply" && (!Number.isSafeInteger(version) || (cell===origin && !review?.expectedSnapshot)))
        throw Error("A checked publication is required.")
      const options=JSON.stringify({expectedVersion:version,...review})
      const {response,data} = await answered(cell + "/v1/cell/definitions:" + op + "?" + query,{
        method:"POST",redirect:"error",cache:"no-store",signal:AbortSignal.any([AbortSignal.timeout(publishWaitSeconds * 1000),...(halted ? [halted] : [])]),
        headers:{authorization:"Bearer " + sign(session),"content-type":"application/json"},
        body:'{"artifacts":' + artifacts + (options==="{}" ? "}" : ","+options.slice(1)),
      })
      if (!response.ok) {
        if (data.code === "defs.live_data_refused")
          throw Error("Stored records fail a new requirement. Review required fields and workflow stages before publishing. Your draft is saved and live records are unchanged.")
        if (data.code === "defs.migration_refused")
          throw new Unmovable()
        if (data.code === "defs.stale")
          throw new Outdated("The installed definitions, records or access changed. Review the draft again.")
        if (review)
          throw Error("The cell could not admit a snapshot-bound release. Check the installed version, access and model. Your draft is saved.")
        const cause = typeof data.message === "string" ? data.message.slice(0,480) : "Review the model and the installed data."
        const diagnostic = Array.isArray(data.diagnostics) ? data.diagnostics.find(d=>typeof d?.message==="string") : undefined
        const reason = diagnostic ? String(diagnostic.message).slice(0,320) : cause
        if (/unknown interface '(?:source[.]Synced|core[.]Process|canon[.]Catalog)'/.test(reason))
          throw Error("This workspace needs a foundation upgrade before publication. Keep the existing records and ask your operator to review the cell. " + reason)
        throw Error("The cell declined this definition change. " + reason)
      }
      const plan = (op === "apply" ? data.plan : data) as Awaited<ReturnType<NativeRequest>>
      if (!plan || !Number.isSafeInteger(plan.baseVersion) || !Number.isSafeInteger(plan.nextVersion) ||
          typeof plan.unchanged !== "boolean" || !/^[0-9a-f]{64}$/.test(plan.receiptSha256) ||
          !Array.isArray(plan.added) || !Array.isArray(plan.changed) || !Array.isArray(plan.diagnostics) ||
          (review && (!/^[0-9a-f]{64}$/.test(plan.impactSnapshot ?? "") || plan.checkedObjects!==undefined ||
            (review.expectedSnapshot!==undefined && plan.impactSnapshot!==review.expectedSnapshot))) ||
          (op === "apply" && (data.definitionsVersion !== plan.nextVersion || data.receiptSha256 !== plan.receiptSha256 ||
            plan.baseVersion !== version || !["installed","unchanged"].includes(String(data.outcome)))))
        throw Error("The cell returned an incomplete definition receipt.")
      return plan
    }
  }

  try {
    await store.recover()
    await store.install(native(origin,null),firstRoles)
  }
  catch (error) { store.close(); throw error }

  async function stop(pin: string) {
    const trial = trials.get(pin)
    if (!trial) return
    trials.delete(pin)
    clearTimeout(trial.timer)
    await trial.close()
  }
  function timer(pin: string) {
    return setTimeout(() => { void stop(pin) },30*60*1000).unref()
  }
  function testSession(session: StudioSession, current: () => Promise<boolean>, closed: Closed): TestSession {
    const {pin} = session
    const active = trials.get(pin)
    function requestAs(cell:string, person:Person, roles:string[]):Send {
      const token = signAs(session,person.id,roles)
      return async (path,init) => {
        if (init.method !== "POST" || !/^\/v2\/actions\/[a-z0-9_]+\.[a-z0-9_]+(?:\/preflight)?$/.test(path))
          throw Error("Unsupported test action.")
        if (closing) throw Error("The workspace is closing.")
        return fetch(cell + path + "?" + query,{...init,signal:AbortSignal.timeout(10_000),redirect:"error",cache:"no-store",
          headers:{"content-type":"application/json",authorization:"Bearer " + token}})
      }
    }
    async function runInDraft<T>(stamp:string,compiled:Compilation,
      run:(trial:Installation & { origin:string;close:() => Promise<void> }) => Promise<T>, expectedReceipt?:string) {
      if (closing || starting.has(pin) || trials.size + starting.size >= 8) throw Error("Close another test before starting a new one.")
      starting.add(pin)
      let home = ""
      let cell: Awaited<ReturnType<typeof launch>> | undefined
      const close = async () => {
        if (cell) await cell.close()
        if (home) await rm(home,{recursive:true,force:true})
      }
      try {
        home = ownedScratch(join(root,"cache","trial-"))
        cell = await launch(home)
        if (cell.origin===origin || !/^http:\/\/127\.0\.0\.1:\d+$/.test(cell.origin)) throw Error("An isolated test cell is required.")
        const admit = native(cell.origin,session)
        const plan = await admit("plan",compiled.artifacts)
        if (expectedReceipt!==undefined && plan.receiptSha256!==expectedReceipt) throw Error("The isolated definitions differ from the review.")
        const applied=await admit("apply",compiled.artifacts,plan.baseVersion)
        if (applied.receiptSha256!==plan.receiptSha256) throw Error("The test installation changed.")
        if (closing || !await current()) throw Error("The workspace changed. Try again.")
        const editor = asEditor(authority,session)
        if (!editor) throw Error("Access to this test changed.")
        const {project} = store.assertCurrent(editor,stamp)
        return await run({origin:cell.origin,blueprint:project,pages:compiled.pages,close})
      } finally {
        starting.delete(pin)
        if (trials.get(pin)?.close !== close) await close()
      }
    }
    const reader=async()=>{
      const editor=asEditor(authority,session)
      if (!editor || !await current()) throw Error("Access to these records changed. Reload Studio.")
      const {blueprint}=active ?? store.active()
      const person=active?.person ?? people.find(item=>item.id===session.user.id)
      if (!person) throw Error("Access to these records changed. Reload Studio.")
      const roles=assignedRoles(blueprint,person.id)
      const token=signAs(session,person.id,roles)
      const read=async (type:string)=>{
        const unreadable:Record<string,unknown>[]=[]
        const page=await readRows(async path=>{
          const response=await fetch((active?.origin ?? origin)+scopedPath(path,query.toString()),{
            method:"GET",redirect:"error",cache:"no-store",signal:AbortSignal.timeout(10_000),headers:{authorization:"Bearer "+token},
          })
          return readText(response,Error("The records could not be read. Try again."))
        },target.id+"/"+target.environmentId,type,undefined,false,unreadable)
        if (page.approximate) throw Error("The records could not be counted exactly. Try again.")
        return {rows:page.rows,unreadable}
      }
      return {blueprint,person,roles,read}
    }
    const barred=(person:Person,blueprint:Parameters<typeof assignedRoles>[0])=>{
      if (closed.opens([...assignedRoles(blueprint,person.id),...seedRoles[person.id] ?? []]))
        throw Error(told("This person can open records your roles don’t open, so you can’t test as them. Choose someone else.",{}))
    }
    return {
      closed,
      impact:{
        binding:hash([session.pin,session.accountRevision,session.amr,session.organization?.role,asEditor(authority,session)]),
        visibleCount:async (project,type)=>{
          const roles=assignedRoles(project,session.user.id)
          const domain=project.domains?.find(d=>d.objects.some(object=>d.namespace+"."+object.name===type))
          if (!domain?.readerRoles?.some(role=>roles.includes(role)) || !await current()) return
          try {
            const response=await fetch(origin+scopedPath("/v1/objects/"+type+"?limit=1",query.toString()),{
              method:"GET",redirect:"error",cache:"no-store",signal:AbortSignal.timeout(10_000),
              headers:{authorization:"Bearer "+signAs(session,session.user.id,roles)},
            })
            if (!response.ok || !await current()) return
            const page=await response.json()
            if (page.objectType===type && page.quarantineCount===0 && page.total?.approximate===false &&
                Number.isSafeInteger(page.total.count) && page.total.count>=0) return page.total.count
          } catch { return }
        },
        capture:async request=>{
          const actor=session.user.id
          const roles=assignedRoles(request.live.blueprint,actor)
          const allowed=allowedEndpoints(request.live.blueprint,roles,store.publishedFinance())
          const read=async (type:string)=>{
            if (!allowed("/v1/objects/"+type) || !await current()) throw Error("Input unavailable")
            const page=await readRows(async path=>{
              const response=await fetch(origin+scopedPath(path,query.toString()),{
                method:"GET",redirect:"error",cache:"no-store",signal:AbortSignal.timeout(10_000),
                headers:{authorization:"Bearer "+signAs(session,actor,roles)},
              })
              if (!response.ok) throw Error("Unavailable input")
              return response.text()
            },target.id+"/"+target.environmentId,type,undefined,true)
            if (page.incomplete || !await current()) throw Error("Incomplete input")
            return page.rows
          }
          return captureImpact(request,{
            actor,read,compile:store.compilation,
            trial:(compiled,receipt,duties,run)=>runInDraft(request.stamp,compiled,async trial=>{
              const send=requestAs(trial.origin,session.user,duties)
              await run((path,init)=>{
                if (!/^\/v2\/actions\/(?:app_|company_)[a-z0-9_]+\.create\/preflight$/.test(path))
                  throw Error("Only record creation preflights are available during review.")
                return send(path,init)
              })
            },receipt),
          })
        },
      },
      bench:{dir:bench,background:false},
      pastOf:async type=>{
        const {person,read}=await reader()
        const {rows,unreadable}=await read(type)
        if (!await current()) throw Error("Access to these records changed. Reload Studio.")
        return {place:active ? "test" : "published",person:person.name,rows,broken:unreadable.length,bench:{dir:bench,background:false}}
      },
      past:async source=>{
        const {blueprint,person,roles,read}=await reader()
        const object=blueprint.objects.find(item=>item.source===source && item.kind==="records")
        if (!object) throw Error("There are no past records yet. Publish this app, or open Test app and add some records.")
        if (!recordAccess(object).read.roles.some(role=>roles.includes(role)))
          throw Error("You have no role that can read these records. Give yourself one under Access, then publish.")
        const [records,events]=await Promise.all([read(source+".Record"),object.history ? read(source+".StepEvent") : undefined])
        if (!await current()) throw Error("Access to these records changed. Reload Studio.")
        return {place:active ? "test" : "published",person:person.name,rows:records.rows,broken:records.unreadable.length,events:events?.rows ?? [],
          unclear:(events?.unreadable ?? []).map(({values})=>isRecord(values) ? String(values.record_ref) : ""),model:object.model,bench:{dir:bench,background:false}}
      },
      person:active?.person.id ?? "",stamp:active?.stamp ?? "",
      stop:() => stop(pin),
      switch:(person: Person) => {
        if (!active || active !== trials.get(pin)) throw Error("Start a fresh test first.")
        barred(person,active.blueprint)
        active.person = person
        active.id = randomUUID()
        clearTimeout(active.timer)
        active.timer = timer(pin)
      },
      start:async (stamp,person,compiled) => {
        const editor = asEditor(authority,session)
        if (!editor) throw Error("Access to this test changed.")
        barred(person,store.assertCurrent(editor,stamp).project)
        await runInDraft(stamp,compiled,async trial => {
          await stop(pin)
          if (closing) throw Error("The workspace is closing.")
          trials.set(pin,{stamp,id:randomUUID(),user:session.user.id,person,...trial,financePolicy:installedFinance(trial.blueprint,JSON.parse(compiled.artifacts)),timer:timer(pin)})
        })
      },
      decision:async (stamp,appId,cases) => {
        const editor = asEditor(authority,session)
        if (!editor) throw Error("Check who can run this test.")
        const {project} = store.assertCurrent(editor,stamp)
        if (!resolveApps(project).some(app=>app.id===appId && app.kind==="records"))
          throw Error("Choose a record app in the draft.")
        return runInDraft(stamp,store.compilation(project),async trial => {
          const result = await testDecision(trial,people,appId,cases,(person,roles)=>requestAs(trial.origin,person,roles))
          store.assertCurrent(editor,stamp)
          return result
        })
      },
      import:async (stamp,appId,user,csv) => {
        const editor = asEditor(authority,session)
        const person = people.find(p => p.id === user)
        if (!editor || !person) throw Error("Check who can run this test.")
        const {project} = store.assertCurrent(editor,stamp)
        const app = resolveApps(project).find(a => a.id === appId)
        if (!app?.pipeline) throw Error("Choose an app with an import.")
        if (mappingPreview(app,csv).rows.length > 10) throw Error("Run at most 10 rows at a time in the test workspace.")
        const compiled = store.compilation(project)
        return runInDraft(stamp,compiled,async trial => {
          const page = trial.pages.find(p => p.id === appId)
          if (!page) throw Error("Check the draft app and try again.")
          const roles = assignedRoles(trial.blueprint,user)
          const result = await testImport(app,page,person,roles,csv,requestAs(trial.origin,person,roles))
          store.assertCurrent(editor,stamp)
          return result
        })
      },
    }
  }
  async function closedTo(user:string) {
    const {blueprint}=store.active()
    return closedTypes(await publishedModel().catch(error=>{ console.error(error instanceof Error ? error.message : error); return null }),assignedRoles(blueprint,user),(blueprint.modules ?? []).map(module=>module.namespace))
  }
  async function stopBarred() {
    for (const [pin,{user,person,blueprint}] of trials)
      if ((await closedTo(user)).opens([...assignedRoles(blueprint,person.id),...seedRoles[person.id] ?? []])) await stop(pin)
  }
  function context(session: StudioSession) {
    const member = people.find(p => p.id === session.user.id)
    if (!member) return null
    const editor = asEditor(authority,session)
    const test = editor ? trials.get(session.pin) : undefined
    const person = test?.person ?? member
    const live = store.active()
    const {blueprint,pages} = test ?? live
    const release = test ? "test-" + test.id : "live-" + live.revision + "-" + live.digest
    const roles = [...assignedRoles(blueprint,person.id),...seedRoles[person.id] ?? []]
    const assigned = assignedApps({blueprint,pages},person.id)
    const cashObjects=blueprint.objects.filter(object=>object.kind==="cash-count" && roles.includes(dutyOf(object,"supervisor")))
    const assignees=cashObjects.length ? people.filter(candidate=>candidate.id!==person.id &&
      cashObjects.some(object=>assignedRoles(blueprint,candidate.id).includes(dutyOf(object,"cashier")))) : []
    const policy=test?.financePolicy ?? store.publishedFinance()
    const receivables=blueprint.objects.find(object=>object.kind==="receivables")
    const timezone=receivables ? policy(receivables).timezone : "UTC"
    const allowed=allowedEndpoints(blueprint,roles,policy,assigned.pages)
    const visible=assigned.pages.map(page=>projectWidgets(page,view=>allowed("/v1/views/"+view)))
    const viewPages=test ? [] : store.reportPages(roles)
    const members=people.map(member=>({...member,roles:assignedRoles(blueprint,member.id)}))
    return { person,roles,editor,assignees,members,modules:[...(blueprint.modules ?? []).map(module=>module.namespace),...(blueprint.domains ?? []).map(domain=>rootOf(domain.namespace))],catalog:assigned.catalog,pages:visible,viewPages,allowed,timezone,
      revision:release,testing:!!test,origin:test?.origin ?? origin }
  }
  async function handle(session: StudioSession, url: URL, body: Uint8Array | undefined, current: () => Promise<boolean>) {
    const editor = asEditor(authority,session)
    if (!editor) throw Error("You do not have permission to edit this workspace.")
    const request = body && hash([session.pin,url.search,new TextDecoder().decode(body)])
    if (request) {
      const last = published.get(editor.id)
      if (last?.request === request) return last.outcome
      const running = answering.get(request)
      if (running) return running
    }
    const param = (name: string) => url.searchParams.get(name)?.slice(0,160) ?? ""
    const closed=await closedTo(session.user.id), test=testSession(session,current,closed), admitted=native(origin,session)
    let command
    if (body) {
      try { command = decodeStrict(StudioRequestSchema,JSON.parse(new TextDecoder().decode(body))) }
      catch { throw Error("Invalid Studio action.") }
    }
    const input = isRecord(command?.input) ? command.input : {}
    if (command) await store.quiet()
    const sent = command && typeof input.digest === "string" ? sentAs(editor.id,command.stamp,input.digest) : ""
    const publishes = input.command === "publish"
    if (command && sent && (publishes || input.command === "published")) {
      while (publishing.has(sent)) await publishing.get(sent)
      const {revision,outcome} = store.settled(editor,command.stamp,String(input.digest),test.impact.binding)
      if (publishes && editor.publish && outcome !== "published" && outcome !== "ready") throw new Unpublished(outcome)
      if (!publishes || outcome === "published") return {ok:true,outcome,message:"",
        app:param("app"),section:param("section"),item:revision ? String(revision) : param("item"),
        stopped:"",observed:"",checks:[],lines:[],samples:[],trace:[],restart:false} satisfies Outcome
    }
    const speak = isArabic(param("locale")), words = () => {
      const {project}=store.draft(editor.id)
      return panelWords(project,dir,store.sources(project),sourceObject(param("app")))
    }
    const attempt = async <T>(work: () => T | Promise<T>) => {
      try { return await work() }
      catch (error) {
        const {project}=store.draft(editor.id), sides=[store.active().blueprint,project,store.startOf(editor.id)]
        if (error instanceof Error) sealedError(error,sides,closed)
        if (speak && error instanceof Error) error.message = refusalText(error.message,words())
        if (speak && error instanceof Stopped && error.open) error.open.label = refusalText(error.open.label,words())
        throw error
      }
    }
    const reader:ModelReader|undefined = !body && ["ontology","model"].includes(param("section")) && isModelHome(param("item")) ? {
      published:await publishedModel().catch(()=>null),
      roles:assignedRoles(store.active().blueprint,session.user.id),locale:speak ? "ar" : "en",sources:store.sources(store.draft(editor.id).project),
    } : undefined
    const leftOut = body ? [] : await store.leftOut()
    const view = await attempt(() => studioEditor({dir,editor,people,store,current,test,install:()=>store.install(native(origin,null),firstRoles),native:admitted,financePolicy:store.financePolicy,leftOut,...(reader ? {reader} : {})},
      {app:param("app"),section:param("section"),item:param("item")}))
    if (!body && view.early && !test.person && !closing && !testsWaiting()) {
      const {revision,digest} = store.active(), key = hash([editor.id,param("app"),revision,digest])
      if (Date.now()-(asked.get(key) ?? 0) > askAgain) {
        for (const [old,at] of asked) if (Date.now()-at > askAgain) asked.delete(old)
        asked.set(key,Date.now())
        view.early().catch(() => undefined)
      }
    }
    if (!body) return speak ? panelText(view.panel,words()) : view.panel
    if (!request || !command) throw Error("Invalid Studio action.")
    const {stamp} = command
    const answer = attempt(async () => {
      if (isRecord(input) && input.command==="past") store.soon(editor.id,stamp)
      const outcome = await view.submit(stamp,input), object = sourceObject(param("app"))
      if (publishes) await stopBarred()
      if (object && (await closedTo(session.user.id)).type(object)) throw Error(told("Your access to these records changed. Reload Studio.",{}))
      const next = store.draft(editor.id)
      if (!next.saved || test.person || closing) store.halt(editor.id)
      else if (next.stamp!==stamp) {
        const later:Bench = {dir:bench,background:true}
        store.ahead(editor,next.stamp,admitted,test.impact,{
          past:async source=>({...await test.past(source),bench:later}),pastOf:async type=>({...await test.pastOf(type),bench:later}),hurry:() => hurry(later),turn:work => inTurn([later],work),closed:test.closed,
        },current)
      }
      return speak ? outcomeText(outcome,words()) : outcome
    })
    answering.set(request,answer)
    const running = Promise.allSettled([publishing.get(sent),answer])
    if (publishes) {
      publishing.set(sent,running)
      void running.then(() => { if (publishing.get(sent) === running) publishing.delete(sent) })
    }
    try {
      const outcome = await answer
      if (publishes) published.set(editor.id,{request,outcome})
      return outcome
    } finally { answering.delete(request) }
  }
  async function close() {
    closing = true
    store.halt()
    await Promise.all([...trials.keys()].map(stop))
    store.close()
  }
  return {context,handle,close,valueLimits:(model:MemberModel)=>limitsFor(model,store.valueLimits(),people),beginWrite:store.beginWrite,blocked:store.blocked}
}

export type StudioRuntime = Awaited<ReturnType<typeof studioRuntime>>
