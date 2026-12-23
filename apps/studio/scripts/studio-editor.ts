import type { CompanyPlaces } from "../exact/generated-model.ts"
import type { FinancePolicyReader } from "./studio-finance.ts"
import { companyGrants, resolveApps, objectOf, projectionOf } from "./studio-ontology.ts"
import type { Outcome, Selection, StudioPanel } from "../exact/studio-view.ts"
import type { Compilation, NativeRequest } from "./studio-compile.ts"
import type { AppDesign } from "../exact/blueprint.ts"
import { designFor, type Editor, type Person } from "./studio-project.ts"
import type { StudioStore } from "./studio-store.ts"
import { releaseGroup } from "./studio-impact-view.ts"
import { stopsWork } from "../exact/release-review.ts"
import type { ImpactSession } from "./studio-impact.ts"
import { entry, fieldValue, form, choice, quantity, type Context, type Form } from "./studio-form.ts"
import { ontologyEditor } from "./studio-domain-editor.ts"
import { formRefusal } from "./studio-form-errors.ts"
import { modelFields } from "./studio-model.ts"
import { modelWorkflow } from "./studio-flow.ts"
import { groups } from "./studio-groups.ts"
import type { TestDecision } from "./studio-decision-run.ts"
import { objectGrants } from "./studio-permissions.ts"
import { companyRoleList, modelRoles } from "./studio-access.ts"
import { access } from "./studio-access-page.ts"
import { templateRules } from "./studio-template-rules.ts"
import { templateWorkflow } from "./studio-template-flow.ts"
import { declarations } from "./studio-behavior.ts"
import type { ReadPast } from "./studio-past-records.ts"
import { ruleTable } from "./studio-rule-table.ts"
import { sourceObject, sourceRuleTable, type SourceTable } from "./studio-source-rules.ts"
import type { Bench } from "./studio-trace.ts"
import { layoutPreview } from "../exact/layout-preview.ts"
import { dataGraph } from "../exact/data-graph.ts"
import { scenarios } from "./studio-tests.ts"
import { views } from "./studio-views.ts"
import { vocabulary, pruneVocabulary } from "./studio-vocabulary.ts"
import { blocks } from "./studio-blocks.ts"
import type { TestImport } from "./studio-import.ts"
import { data } from "./studio-data.ts"
import { reuse } from "./studio-reuse.ts"
import { feeds } from "./studio-feeds.ts"
import { surfaces } from "./studio-surfaces.ts"
import { apps, definitions, page } from "./studio-pages.ts"
import { emptyData, emptyWorkflow } from "./studio-empty.ts"
import { ownSource } from "./source-access.ts"
import { installer } from "./source-modules.ts"
import { ours, told } from "./studio-told.ts"
import type { ModelReader } from "./studio-models.ts"

export type TestSession = {
  impact: ImpactSession
  person: string
  stamp: string
  import: TestImport
  decision: TestDecision
  start: (stamp:string,user:Person,compiled:Compilation) => Promise<void>
  switch: (user:Person) => void
  stop: () => Promise<void>
  past: ReadPast
  pastOf: SourceTable["readPast"]
  bench: Bench
}

export type StudioHost = {
  dir: string
  people: Person[]
  editor: Editor
  store: StudioStore
  native: NativeRequest
  financePolicy: FinancePolicyReader
  company?: CompanyPlaces
  current: () => Promise<boolean>
  install: () => Promise<void>
  test: TestSession
  leftOut?: readonly string[]
  seen?: Context["seen"]
  source?: Context["source"]
  installed?: Context["installed"]
  reader?: ModelReader
}

function preview(f: Form, ctx: Context, {store,test}: StudioHost, app: AppDesign | undefined) {
  const {editor,people,project} = ctx
  const {stamp} = f.panel
  const effective = companyGrants(project)
  const able = new Set(objectGrants(project).filter(grant => !app || grant.source === app.source).map(grant => grant.user))
  const id = f.list("Test as","Try the draft in a separate workspace with fresh data. Switch people to test a handoff without changing live records.","Workspace members",
    people.map(p => {
      const grants = effective.filter(g => g.user === p.id)
      return entry(p.id,p.name,quantity(grants.length,"company role","company roles"),p.id === test.person ? "In test" : "")
    }),test.person || people.find(p => able.has(p.id))?.id)
  const person = people.find(p => p.id === id)!
  const grants = effective.filter(g => g.user === id)
  f.heading(person.name,"Uses this person’s draft assignments. Your signed-in account stays the same.")
  f.note(...grants.map(({duty})=>{
    const label=project.duties.find(item=>item.id===duty)?.label ?? duty
    const objects=project.objects.filter(object=>Object.values(object.bindings).includes(duty))
    return [label,duty,objects.map(object=>object.name).join(", ") || "No linked objects"].join(" · ")
  }))
  if (app && !able.has(id)) {
    f.note(person.name + " has no role in " + app.title + " yet, so they can’t open it. " + (editor.assign ? "Assign a role, then come back to test." : "Ask someone who manages access to assign one."))
    if (editor.assign) f.action("assign","Assign a role",() => ({readOnly:true,section:"access",item:"person:" + id}))
  } else if (test.person && test.stamp === stamp) f.action("switch","Continue as " + person.name,() => {
    test.switch(person)
    return {readOnly:true,restart:true}
  })
  if (!app || able.has(id)) f.action("test",test.person ? "Start fresh test" : "Test as " + person.name,async () => {
    const compiled = store.compilation(project)
    store.assertCurrent(editor,stamp)
    await test.start(stamp,person,compiled)
    return {readOnly:true,restart:true}
  },test.person ? "quiet" : "primary")
  if (test.person) f.action("stop","End test",async () => {
    await test.stop()
    return {readOnly:true,restart:true,section:"page"}
  },"quiet")
}

function releases(f: Form, {project,people,editor}: Context, {store,native,current,test,install}: StudioHost) {
  if (f.panel.item === "+step") return f.heading(store.step(editor.id))
  const live = store.active()
  const history = store.history(f.panel.item)
  const review = store.reviewed(editor.id,test.impact.binding)
  const {stamp,stale,saved} = f.panel
  const id = f.list("Releases","Review the effect on definitions, stored records and people. Every release has its own receipt.","Version history",[
    entry("@","Current draft",saved ? "Private to you" : "Matches live release",stale ? "Outdated" : ""),
    ...(live.revision ? [entry("find","Find a release","Look up any published revision")] : []),
    ...history.map(h => entry(String(h.revision),"Release " + h.revision,
      h.author === installer ? "Installed from source" : people.find(p => p.id === h.author)?.name ?? "Former member",h.revision === live.revision ? "Live" : "",h.at)),
  ])
  if (id === "find") {
    f.heading("Find a release","Open any release from 1 to " + live.revision + ". The list shows the latest 32 by default.")
    f.field("revision","Release number","")
    f.action("find","Open release",values => {
      const revision=fieldValue(values,"revision")
      const value = Number(revision)
      if (!/^[1-9][0-9]*$/.test(revision) || !Number.isSafeInteger(value) || value > live.revision)
        throw Error("Enter a published release number from 1 to " + live.revision + ".")
      return {readOnly:true,item:revision}
    })
    return
  }
  const previous = history.find(h => String(h.revision) === id)
  if (previous) {
    f.heading("Release " + id,"")
    f.panel.releaseGroups = [releaseGroup("Published",[previous.at]),releaseGroup("Definition receipt",[previous.receipt],"receipt")]
    const check = store.applied(previous.revision), told = store.released(previous.revision)
    f.panel.story = told.story
    f.panel.releaseGroups.push(...(check ? [releaseGroup("Checked",[check.at]),releaseGroup("Records checked",[check.snapshot],"receipt")] : []),releaseGroup("Contents",previous.titles),...told.groups)
    if (previous.revision < live.revision) {
      f.note("Restoring copies the earlier pages to your draft. Current assignments are retained where compatible. Stored records stay in place.")
      f.action("restore","Restore to draft",() => {
        store.restore(editor,stamp,previous.revision)
        return {readOnly:true,item:"@",message:"Restored to a draft. Review access and compatibility before publishing."}
      })
    }
    return
  }
  if (stale) {
    const {conflicts} = store.compareDraft(editor,stamp)
    f.heading("A newer release is live","Your draft started from an earlier release. Below is what your draft changes.")
    f.panel.story = store.storyBefore(editor.id)
    if (conflicts.length) {
      f.note("Your edits overlap published changes. Your original draft is still available.",...conflicts.slice(0,20))
    } else {
      f.note("Update the draft to include the new release and keep your edits. You can review it again before publishing.")
      f.action("rebase","Update draft",() => {
        store.rebase(editor,stamp)
        return {readOnly:true,section:"releases",item:"@",message:"Draft updated to release " + live.revision + "."}
      })
    }
  }
  else if (!saved) f.heading("Up to date","Make a change to a page to prepare another release.")
  else if (review) {
    f.heading("Review release " + (live.revision+1))
    f.panel.review = review.digest
    f.panel.releaseGroups = [...review.groups,releaseGroup("Definition receipt",[review.plan.receiptSha256],"receipt")]
  } else f.heading("Draft changes","Review the release to see what this does before you publish.")
  const refused = store.refusedInstall()
  if (refused) {
    f.panel.update = told("An updated source is waiting. This workspace keeps running release {release}. {reason}",{release:String(live.revision),reason:ours(refused)})
    if (editor.publish) f.action("install","Try the update again",async () => {
      await install()
      const reason = store.refusedInstall()
      if (reason) throw Error(reason)
      return {readOnly:true,restart:true,message:"The updated source is installed."}
    },"quiet")
  }
  const story = saved && !stale ? store.story(editor.id,project,test.impact.binding) : undefined
  if (story) f.panel.story = story
  if (story && !story.failed && !review) f.panel.releaseGroups = store.draftGroups(editor.id,project)
  if (saved && !stale) for (const app of project.apps) if (app.examples?.length)
    f.action("cases/"+app.id,"Inspect tests · "+app.title,()=>({app:app.id,section:"scenarios",item:"saved",readOnly:true,message:""}),"quiet")
  if (test.person) f.note("End your test before publishing.")
  const stops = review ? stopsWork("en",review) : []
  if (review && editor.publish && !test.person && story && !story.failed) {
    if (stops.length) f.select("anyway","Publish anyway",[choice("no","Keep the draft"),choice("confirm","Publish anyway")])
    f.action("publish","Publish release",async v => {
      if (stops.length && fieldValue(v,"anyway") !== "confirm") throw Error(stops.join(" ") + " Confirm that you want to publish it.")
      const result = await store.publish(editor,stamp,review.digest,native,current,test.impact,test)
      const waited = !!store.refusedInstall()
      if (waited) await install()
      const installed = waited && !store.refusedInstall()
      return {readOnly:true,restart:installed,message:"Release " + result.revision + " is live." + (installed ? " The updated source is installed." : ""),item:String(result.revision)}
    })
  }
  if (saved) {
    f.action("review",review ? "Check again" : "Review release",async () => {
      await store.review(editor,stamp,native,test.impact,test)
      return {readOnly:true,message:""}
    },review ? "quiet" : "primary")
    f.select("discard","Discard draft",[choice("keep","Keep changes"),choice("confirm","Discard all changes")])
    f.action("discard","Discard draft",v => {
      if (fieldValue(v,"discard") !== "confirm") throw Error("Select Discard all changes to clear this draft.")
      store.save(editor,stamp,null)
      return {readOnly:true,message:"Draft discarded.",section:"apps",item:"",app:""}
    },"danger")
  }
}

export function studioEditor(host: StudioHost, selection: Selection) {
  const {editor,dir,store,people:members,test} = host
  const draft = store.draft(editor.id)
  const {stamp,project,saved} = draft
  const active = store.active()
  const designs=resolveApps(project)
  const selectedObject=project.objects.find(object=>"object/"+object.source===selection.app)
  const imported=store.sources(project), sourceId=sourceObject(selection.app)
  const app = imported.some(module=>module.path===sourceId.split(".")[0]+".norn.ts") ? undefined : selectedObject ? designFor(selectedObject,selectedObject.name,"Company",selection.app) :
    designs.find(a => a.id === selection.app) ?? designs[0]
  const records = app?.kind === "records"
  const stale = draft.base !== active.revision
  const tools: StudioPanel["tools"] = []
  const tool = (id: string, label: string, count?: number) => tools.push({id,label,count:count === undefined ? "" : String(count)})
  tool("apps","All pages",project.apps.length)
  if (!selectedObject) tool("transfer","Copy or import")
  tool("model","Model",(project.domains ?? []).reduce((count,domain)=>count+domain.objects.length,project.objects.length))
  const fromSource = !!sourceId && !app
  if (fromSource) tool("rules","Rules")
  if (app) {
    if (!selectedObject) {
      tool("page","Page setup")
      tool("surfaces","Pages for other roles",app.surfaces?.length ?? 0)
      if (records) {
        tool("blocks","Instructions and summaries",app.blocks?.length ?? 0)
        tool("views","Saved views",app.views?.length ?? 0)
      }
    }
    if (!selectedObject && app.pipeline) tool("data","Data",app.pipeline.fields.length)
    if (!selectedObject && records && app.pipeline) tool("feeds","Record source",app.feed ? 1 : 0)
    tool("rules","Rules",app.model.rules.length)
    if (!selectedObject && records) {
      tool("vocabulary","Vocabulary",app.vocabulary?.length ?? 0)
    }
    if (records || !selectedObject) tool("workflow","Workflow",records ? app.model.steps.length : undefined)
    tool("access","Access")
    tool("roles","Roles",project.duties.length)
    tool("groups","Groups",project.groups?.length ?? 0)
    if (!selectedObject && records) tool("scenarios","Scenarios",(app.examples?.length ?? 0) + (app.scenario?.length ?? 0))
    tool("source","Definitions")
    if (!selectedObject) tool("test","Test as")
  }
  else {
    tool("access","Access")
    tool("roles","Roles",project.duties.length)
    tool("groups","Groups",project.groups?.length ?? 0)
  }
  if (!tools.some(item=>item.id==="data")) tool("data","Data")
  if (!tools.some(item=>item.id==="workflow")) tool("workflow","Workflow")
  if (project.domains?.length) tool("declarations","Actions",project.domains.reduce((count,d)=>count+d.declarations.length,0))
  tool("releases","Releases",active.revision)
  const section = selection.section==="ontology" || tools.some(t => t.id === selection.section) ? selection.section : selectedObject ? (records ? "model" : "rules") : app ? "page" : fromSource ? "rules" : "apps"
  const panel: StudioPanel = {
    stamp,saved,stale,tools,section,app:app?.id ?? (fromSource ? selection.app : ""),item:selection.item,
    release:active.revision ? "Release " + active.revision : "Unpublished",
    state:stale ? "Outdated draft" : saved ? "Private draft" : active.revision ? "Published" : "New workspace",
    apps:project.apps.map(a => entry(a.id,a.title,a.space,a.accent)),title:"",caption:"",group:"",rows:[],
    heading:"",description:"",fields:[],controls:[],notes:[],review:"",testing:test.person,
    graphs:[],layouts:[],terms:[],vocabulary:app?.vocabulary ?? [],
  }
  const f = form(panel)
  const ctx: Context = {editor,dir,people:members,project,live:active.blueprint,...host.financePolicy ? {financePolicy:host.financePolicy} : {},...host.company ? {company:host.company} : {},...host.seen ? {seen:host.seen} : {},...host.installed ? {installed:host.installed} : {},...host.source !== undefined ? {source:host.source && ownSource(host.source,project.modules)} : {}}
  if (section === "ontology" || (section === "model" && !app)) ontologyEditor(f,ctx,(draft=project)=>store.compilation(draft),host.reader)
  else if (section === "releases") releases(f,ctx,host)
  else if (section === "declarations") declarations(f,ctx,(draft=project)=>store.compilation(draft))
  else if (section === "test") preview(f,ctx,host,app)
  else if (section === "transfer") reuse(f,ctx,app,store)
  else if (fromSource && section === "rules") sourceRuleTable(f,ctx,{object:sourceId,modules:imported,waiting:store.waiting(),live:active.blueprint.sourceRules ?? [],readPast:test.pastOf,bench:test.bench})
  else if (section === "data" && (!app || selectedObject || !app.pipeline)) emptyData(f)
  else if (section === "workflow" && (!app || (selectedObject && !records))) emptyWorkflow(f,sourceId)
  else if (!app && section === "access") access(f,ctx,active.blueprint,sourceId,store.previousAccess(editor.id,stamp))
  else if (!app && section === "roles") companyRoleList(f,ctx)
  else if (!app && section === "groups") groups(f,ctx)
  else if (app && section !== "apps") {
    const forms = {page,surfaces,feeds,blocks,views,vocabulary,model:modelFields,roles:modelRoles,groups,source:definitions}
    const show = forms[section as keyof typeof forms]
    const selected = {...ctx,app,objectOnly:!!selectedObject}
    if (section === "access") access(f,selected,active.blueprint,app.source,store.previousAccess(editor.id,stamp))
    else if (section === "data") data(f,selected,test.import)
    else if (section === "scenarios") scenarios(f,selected,test.decision,(key,state)=>store.recordCase(editor,stamp,app.id,key,state))
    else if (!records && section === "rules") {
      templateRules(f,selected)
      panel.terms = [{id:"amount",kind:"money",flag:true}]
    } else if (section === "rules") ruleTable(f,selected,(key,state)=>store.recordCase(editor,stamp,app.id,key,state),test.past)
    else if (section === "workflow") records ? modelWorkflow(f,selected,(key,state)=>store.recordCase(editor,stamp,app.id,key,state)) : templateWorkflow(f,selected)
    else show(f,selected)
    if (["model","workflow","rules","roles","source"].includes(section)) {
      const consumers=designs.filter(d=>d.source===app.source).map(d=>d.title)
      if (section!=="workflow" && !panel.sheet && !panel.item.startsWith("company:") && consumers.length!==1) f.note(consumers.length ? "Changes apply to "+consumers.join(", ") : "No pages yet")
    }
    if (records && (section === "blocks" || section === "page"))
      panel.layouts.push(layoutPreview(app,section === "blocks" ? panel.item : ""))
    if (section === "data") panel.path = dataGraph(app,designs.find(source => source.id === app.feed?.app))
    if (records && (section === "workflow" || section === "rules" || section === "views" || section === "data")) panel.terms = [
      ...app.model.fields.map(field => ({id:field.key,kind:field.kind,flag:field.required})),
      ...app.model.steps.map(step => ({id:step.key,kind:"step",flag:step.independent})),
      ...(section === "workflow" ? [...new Set([app.model.initial,...app.model.steps.flatMap(step => [step.from,step.to])])].map(stage => ({id:stage,kind:"stage",flag:false})) : []),
      {id:panel.item,kind:"current",flag:false},
    ]
  } else apps(f,ctx,store.recordMatches(editor.id,stamp))

  if (["apps","releases","rules"].includes(section)) panel.leftOut = (host.leftOut ?? []).map(reason => reason.replace(/^The applet /,"The page file "))

  async function submit(expected: string, input: unknown): Promise<Outcome> {
    try { return await apply(expected,input) }
    catch (error) { throw formRefusal(error,panel,input) }
  }
  async function apply(expected: string, input: unknown): Promise<Outcome> {
    if (expected !== stamp || !await host.current()) throw Error("This draft or your access changed. Reload before continuing.")
    const before = section==="access" ? structuredClone(project) : undefined
    const result = await f.submit(input)
    if (!result.readOnly) {
      if (app && section!=="access" && section!=="declarations" && section!=="ontology" && section!=="apps" && section!=="transfer" && section!=="releases") {
        const owner=project.objects.findIndex(object=>object.source===app.source)
        const index=project.apps.findIndex(page=>page.id===app.id)
        if (owner<0 || (!selectedObject && index<0)) throw Error("The selected object or page changed.")
        project.objects[owner]=objectOf(app)
        if (!selectedObject) project.apps[index]=projectionOf(app)
        if (["model","roles","workflow"].includes(section)) project.apps=resolveApps(project).map(other=>{
          if (other.source===app.source) pruneVocabulary(other)
          return projectionOf(other)
        })
      }
      if (before) store.saveAccess(editor,stamp,before,project,(input as {command:string}).command==="undo")
      else store.save(editor,stamp,project)
    }
    return {ok:true,outcome:result.outcome ?? "",stopped:result.stopped ?? "",observed:result.observed ?? "",checks:result.checks ?? [],message:result.message ?? (result.readOnly ? "" : "Saved to your draft."),app:result.app ?? panel.app,
      section:result.section ?? panel.section,item:result.item ?? panel.item,lines:result.lines ?? [],samples:result.samples ?? [],trace:result.trace ?? [],...(result.past && {past:result.past}),restart:result.restart ?? false}
  }
  return {panel,submit,early:f.early}
}
