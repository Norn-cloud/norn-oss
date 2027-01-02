import type { FinancePolicyReader } from "./studio-finance.ts"
import { companyGrants, resolveApps, objectOf, projectionOf } from "./studio-ontology.ts"
import type { Outcome, Selection, StudioPanel } from "../exact/studio-view.ts"
import type { Compilation, NativeRequest } from "./studio-compile.ts"
import { designFor, rolesOf, type Editor, type Person } from "./studio-project.ts"
import type { StudioStore } from "./studio-store.ts"
import { releaseGroup } from "./studio-impact-view.ts"
import { approvalRule, waitingRelease, type ChangeRequest } from "./studio-approval.ts"
import { forks, type PostCell } from "./studio-fork.ts"
import { personalText } from "./studio-personal.ts"
import { hash } from "./screen-admission.ts"
import type { ImpactSession } from "./studio-impact.ts"
import { entry, fieldValue, form, choice, quantity, type Context, type Form } from "./studio-form.ts"
import { ontologyEditor } from "./studio-domain-editor.ts"
import { modelFields, modelWorkflow } from "./studio-model.ts"
import { groups } from "./studio-groups.ts"
import { decisions } from "./studio-decisions.ts"
import type { TestDecision } from "./studio-decision-run.ts"
import { dutyGrid } from "./studio-duty-grid.ts"
import { modelRoles, people, accessMatrix, inspectPerson } from "./studio-access.ts"
import { templateRules } from "./studio-template-rules.ts"
import { templateWorkflow } from "./studio-template-flow.ts"
import { declarations } from "./studio-behavior.ts"
import { modelRules } from "./studio-rules.ts"
import { layoutPreview } from "../exact/layout-preview.ts"
import { workflowGraph } from "../exact/flow-graph.ts"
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

export type TestSession = {
  impact: ImpactSession
  person: string
  stamp: string
  import: TestImport
  decision: TestDecision
  start: (stamp:string,user:Person,compiled:Compilation) => Promise<void>
  switch: (user:Person) => void
  stop: () => Promise<void>
}

export type StudioHost = {
  dir: string
  people: Person[]
  editor: Editor
  store: StudioStore
  native: NativeRequest
  request: ChangeRequest
  post?: PostCell
  financePolicy: FinancePolicyReader
  current: () => Promise<boolean>
  test: TestSession
}

function preview(f: Form, ctx: Context, {store,test}: StudioHost) {
  const {editor,people,project} = ctx
  const {stamp} = f.panel
  const effective = companyGrants(project)
  const id = f.list("Test as","Try the draft in a separate workspace with fresh data. Switch people to test a handoff without changing live records.","Workspace members",
    people.map(p => {
      const grants = effective.filter(g => g.user === p.id)
      return entry(p.id,p.name,quantity(grants.length,"company duty","company duties"),p.id === test.person ? "In test" : "")
    }),test.person)
  const person = people.find(p => p.id === id)!
  const grants = effective.filter(g => g.user === id)
  f.heading(person.name,"Uses this person’s draft assignments. Your signed-in account stays the same.")
  f.note(...grants.map(({duty})=>{
    const label=project.duties.find(item=>item.id===duty)?.label ?? duty
    const objects=project.objects.filter(object=>Object.values(object.bindings).includes(duty))
    return [label,duty,objects.map(object=>object.name).join(", ") || "No linked objects"].join(" · ")
  }))
  if (test.person && test.stamp === stamp) f.action("switch","Continue as " + person.name,() => {
    test.switch(person)
    return {readOnly:true,restart:true}
  })
  f.action("test",test.person ? "Start fresh test" : "Test as " + person.name,async () => {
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

function releases(f: Form, {project,people,editor}: Context, {store,native,request,post,current,test}: StudioHost) {
  const held = store.approvals.waiting()
  const live = store.active()
  const history = store.history(f.panel.item)
  const review = store.reviewed(editor.id,test.impact.binding)
  const {stamp,stale,saved} = f.panel
  const id = f.list("Releases","Review the effect on definitions, stored records and people. Every release has its own receipt.","Version history",[
    entry("@","Current draft",saved ? "Private to you" : "Matches live release",stale ? "Outdated" : ""),
    ...(held ? [entry("waiting","Waiting for approval",people.find(p => p.id === held.author)?.name ?? "Former member")] : []),
    ...(!held && editor.publish && live.revision ? [entry("rule","Who approves","One person or two")] : []),
    ...(post && editor.publish && live.revision ? [entry("forks","Forks","Try changes in a private copy")] : []),
    ...(review ? [entry("details","Check details","Access, object lineage and checker findings")] : []),
    ...(live.revision ? [entry("find","Find a release","Look up any published revision")] : []),
    ...history.map(h => entry(String(h.revision),"Release " + h.revision,h.at.slice(0,10) + " · " +
      (people.find(p => p.id === h.author)?.name ?? "Former member"),h.revision === live.revision ? "Live" : "")),
  ])
  if (id === "waiting" && held) {
    waitingRelease(f,held,{editor,people,approvals:store.approvals,request,current,digest:hash,publish:()=>store.publishApproved(request),
      groups:(author,release)=>[...store.draftGroups(author,release.blueprint),...store.accessGroups(release.blueprint)]})
    return
  }
  if (id === "rule") {
    approvalRule(f,{editor,approvals:store.approvals,request,current})
    return
  }
  if (id === "forks" && post) {
    forks(f,(world,step,body)=>post(step,body,world))
    return
  }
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
  if (id === "details" && review) {
    f.heading("Check details","Static checks describe the definitions under review. Test with the assigned people to confirm who can act.")
    f.panel.releaseGroups = [releaseGroup("Findings",review.details),releaseGroup("Definition receipt",[review.plan.receiptSha256],"receipt")].filter(group=>group.rows.length)
    return
  }
  const previous = history.find(h => String(h.revision) === id)
  if (previous) {
    f.heading("Release " + id,previous.titles.join(" · "))
    f.panel.releaseGroups = [releaseGroup("Published",[previous.at]),releaseGroup("Definition receipt",[previous.receipt],"receipt")]
    if (previous.revision < live.revision) {
      f.note("Restoring copies the earlier apps to your draft. Current assignments are retained where compatible. Stored records stay in place.")
      f.action("restore","Restore to draft",() => {
        store.restore(editor,stamp,previous.revision)
        return {readOnly:true,item:"@",message:"Restored to a draft. Review access and compatibility before publishing."}
      })
    }
    return
  }
  if (stale) {
    const {changes,conflicts} = store.compareDraft(editor,stamp)
    f.heading("A newer release is live","Your private draft is based on an earlier version. Compare your changes with release " + live.revision + ".")
    f.note(...changes.slice(0,20))
    if (changes.length > 20) f.note((changes.length-20) + " more changes.")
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
  else if (!saved) f.heading("Up to date","Make a change to an app to prepare another release.")
  else if (review) {
    f.heading("Review release " + (live.revision+1),"The checked plan is tied to this draft and the current workspace.")
    f.panel.review = review.digest
    f.panel.releaseGroups = [...review.groups,releaseGroup("Definition receipt",[review.plan.receiptSha256],"receipt")]
  } else f.heading("Draft changes","Review the current definition set and access changes before publishing.")
  if (saved && !review && !stale) f.panel.releaseGroups = store.draftGroups(editor.id,project)
  if (saved && !stale) for (const app of project.apps) if (app.examples?.length)
    f.action("cases/"+app.id,"Inspect tests · "+app.title,()=>({app:app.id,section:"scenarios",item:"saved",readOnly:true,message:""}),"quiet")
  if (test.person) f.note("End your test before publishing.")
  if (review && editor.publish && !test.person) f.action("publish","Publish release",async () => {
    const result = await store.publish(editor,stamp,review.digest,native,current,test.impact,request)
    if (store.approvals.waiting()) return {readOnly:true,message:"Saved. Someone else who can publish must approve it.",item:"waiting"}
    return {readOnly:true,message:"Release " + result.revision + " is live.",item:String(result.revision)}
  })
  if (saved) {
    f.action("review",review ? "Check again" : "Review release",async () => {
      await store.review(editor,stamp,native,test.impact)
      return {readOnly:true,message:"Review the changes, replay coverage and limits below."}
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
  const app = selectedObject ? designFor(selectedObject,selectedObject.name,"Company",selection.app) :
    designs.find(a => a.id === selection.app) ?? designs[0]
  const records = app?.kind === "records"
  const stale = draft.base !== active.revision
  const tools: StudioPanel["tools"] = []
  const tool = (id: string, label: string, count?: number) => tools.push({id,label,count:count === undefined ? "" : String(count)})
  tool("apps","Apps",project.apps.length)
  if (!selectedObject) tool("transfer","Reuse app")
  tool("model","Model",(project.domains ?? []).reduce((count,domain)=>count+domain.objects.length,project.objects.length))
  if (app) {
    if (!selectedObject) {
      tool("page","Page")
      tool("surfaces","Shared pages",app.surfaces?.length ?? 0)
      if (records) {
        tool("blocks","Page blocks",app.blocks?.length ?? 0)
        tool("views","Saved views",app.views?.length ?? 0)
      }
    }
    if (!selectedObject && app.pipeline) tool("data","Data",app.pipeline.fields.length)
    if (!selectedObject && records && app.pipeline) tool("feeds","Record source",app.feed ? 1 : 0)
    tool("rules","Rules",app.model.rules.length)
    if (!selectedObject && records) {
      tool("decisions","Decision table",app.model.rules.length)
      tool("vocabulary","Vocabulary",app.vocabulary?.length ?? 0)
    }
    if (records || !selectedObject) tool("workflow","Workflow",records ? app.model.steps.length : undefined)
    tool("roles","Duties",rolesOf(app).length)
    tool("people","People",new Set(project.assignments.map(grant=>grant.user)).size)
    if (editor.assign) tool("grants","Assign duties")
    tool("groups","Groups",project.groups?.length ?? 0)
    if (!selectedObject && records) tool("scenarios","Scenarios",(app.examples?.length ?? 0) + (app.scenario?.length ?? 0))
    tool("source","Definitions")
    if (!selectedObject) tool("test","Test as")
  }
  if (project.domains?.length) tool("declarations","Actions",project.domains.reduce((count,d)=>count+d.declarations.length,0))
  if (project.domains?.length || project.objects.length || active.revision || saved || store.approvals.waiting()) tool("releases","Releases",active.revision)
  const recordTypes = (active.blueprint.domains ?? []).flatMap(domain=>domain.objects.map(object=>domain.namespace+"."+object.name))
  if (host.post && editor.assign && recordTypes.length) tool("personal","Personal text")
  const section = selection.section==="ontology" || tools.some(t => t.id === selection.section) ? selection.section : selectedObject ? (records ? "model" : "rules") : app ? "page" : "apps"
  const panel: StudioPanel = {
    stamp,saved,stale,tools,section,app:app?.id ?? "",item:selection.item,
    release:active.revision ? "Release " + active.revision : "Unpublished",
    state:stale ? "Outdated draft" : saved ? "Private draft" : active.revision ? "Published" : "New workspace",
    apps:project.apps.map(a => entry(a.id,a.title,a.space,a.accent)),title:"",caption:"",group:"",rows:[],
    heading:"",description:"",fields:[],controls:[],notes:[],review:"",testing:test.person,
    graphs:[],layouts:[],terms:[],vocabulary:app?.vocabulary ?? [],matrices:[],
  }
  const f = form(panel)
  const ctx = {editor,dir,people:members,project,financePolicy:host.financePolicy}
  if (section === "ontology" || (section === "model" && !app)) ontologyEditor(f,ctx,()=>store.compilation(project))
  else if (section === "releases") releases(f,ctx,host)
  else if (section === "personal" && host.post) personalText(f,recordTypes,host.post)
  else if (section === "declarations") declarations(f,ctx,()=>store.compilation(project))
  else if (section === "test") preview(f,ctx,host)
  else if (section === "transfer") reuse(f,ctx,app,store)
  else if (app && section !== "apps") {
    const forms = {page,surfaces,feeds,blocks,views,vocabulary,model:modelFields,rules:modelRules,workflow:modelWorkflow,roles:modelRoles,groups,people,grants:dutyGrid,source:definitions}
    const show = forms[section as keyof typeof forms]
    const selected = {...ctx,app,objectOnly:!!selectedObject}
    if (section === "data") data(f,selected,test.import)
    else if (section === "scenarios") scenarios(f,selected,test.decision,(key,state)=>store.recordCase(editor,stamp,app.id,key,state))
    else if (section === "decisions") decisions(f,selected,test.decision)
    else if (!records && section === "rules") {
      templateRules(f,selected)
      panel.terms = [{id:"amount",kind:"money",flag:true}]
    } else if (!records && section === "workflow") templateWorkflow(f,selected)
    else show(f,selected)
    if (["model","workflow","rules","roles","source"].includes(section)) {
      const consumers=designs.filter(d=>d.source===app.source).map(d=>d.title)
      f.note("Company object · "+app.name+(consumers.length ? " · Changes apply to "+consumers.join(", ") : " · No apps yet"))
    }
    if (records && (section === "blocks" || section === "page"))
      panel.layouts.push(layoutPreview(app,section === "blocks" ? panel.item : ""))
    if (section === "people" || section === "roles") {
      const current = section === "people" ? inspectPerson(project,panel.item) : undefined
      const id = section === "roles" ? "role:" + panel.item : current ? "user:" + current : panel.item
      panel.matrices.push(accessMatrix(selected,section,id))
    }
    if ((records && section === "workflow") || section === "data") panel.graphs.push(
      workflowGraph(app,section,panel.item,designs.find(source => source.id === app.feed?.app),editor.assign && !stale))
    if (records && (section === "workflow" || section === "rules" || section === "views" || section === "data")) panel.terms = [
      ...app.model.fields.map(field => ({id:field.key,kind:field.kind,flag:field.required})),
      ...app.model.steps.map(step => ({id:step.key,kind:"step",flag:step.independent})),
      {id:panel.item,kind:"current",flag:false},
    ]
  } else apps(f,ctx,store.recordMatches(editor.id,stamp))

  async function submit(expected: string, input: unknown): Promise<Outcome> {
    if (expected !== stamp || !await host.current()) throw Error("This draft or your access changed. Reload before continuing.")
    const result = await f.submit(input)
    if (!result.readOnly) {
      if (app && section!=="declarations" && section!=="ontology" && section!=="apps" && section!=="transfer" && section!=="releases") {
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
      store.save(editor,stamp,project)
    }
    return {ok:true,outcome:result.outcome ?? "",stopped:result.stopped ?? "",observed:result.observed ?? "",checks:result.checks ?? [],message:result.message ?? "Saved to your draft.",app:result.app ?? panel.app,
      section:result.section ?? panel.section,item:result.item ?? panel.item,lines:result.lines ?? [],samples:result.samples ?? [],restart:result.restart ?? false}
  }
  return {panel,submit}
}
