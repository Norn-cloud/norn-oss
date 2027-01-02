import type { Database } from "bun:sqlite"
import { isDeepStrictEqual } from "node:util"
import type { StudioPanel } from "../exact/studio-view.ts"
import { StoredReleaseSchema } from "../exact/studio-boundary.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import { choice, fieldValue, type Form } from "./studio-form.ts"
import { releaseGroup } from "./studio-impact-view.ts"
import { readBlueprint } from "./studio-ontology.ts"
import type { Editor, LiveVersion, Person } from "./studio-project.ts"
import { ChangeUnknown, DefinitionsBusy, cellRefusal } from "./studio-release-refusal.ts"

type Json = Record<string,unknown>
type Step = "propose" | "approve" | "abort" | "change" | "apply"
export type ChangeState = {
  decision:"pending" | "committed" | "aborted"; rule:string; approvedBy?:string|null|undefined; terms?:Json|null|undefined
  plan?:Json|null|undefined
}
export type ChangeRequest = (step:Step,body:Json) => Promise<ChangeState>
type Proposal = { author:string; body:Json; release?:LiveVersion }
type Waiting = Proposal & { operation:string }
type Row = { operation:string; author:string; body:string; release:string|null }

const record = (value:unknown):value is Json => typeof value==="object" && value!==null && !Array.isArray(value)

export function changeRequest(address:(step:Step)=>string,authorization:()=>string):ChangeRequest {
  return async (step,body)=>{
    const response=await fetch(address(step),{method:"POST",redirect:"error",cache:"no-store",signal:AbortSignal.timeout(20_000),
      headers:{authorization:authorization(),"content-type":"application/json"},body:JSON.stringify(body)})
    const data:unknown=await response.json()
    if (!record(data)) throw Error("The cell returned an incomplete change.")
    if (!response.ok) throw cellRefusal(data,false)
    const {operation,decision,rule,approvedBy,terms,plan}=data
    if (operation!==body.operation || typeof rule!=="string" || (decision!=="pending" && decision!=="committed" && decision!=="aborted") ||
        (approvedBy!=null && typeof approvedBy!=="string") || (terms!=null && !record(terms)) || (plan!=null && !record(plan)))
      throw Error("The cell returned an incomplete change.")
    return {decision,rule,approvedBy,terms,plan}
  }
}

export function openApprovals(db:Database,landed:()=>Promise<void>) {
  db.exec("CREATE TABLE IF NOT EXISTS waiting (one INTEGER PRIMARY KEY CHECK (one=1), operation TEXT NOT NULL, author TEXT NOT NULL, body TEXT NOT NULL, release TEXT)")
  const read=db.query<Row,[]>("SELECT operation,author,body,release FROM waiting")
  let state:ChangeState|undefined
  function waiting():Waiting|undefined {
    const row=read.get()
    if (!row) return
    const body:unknown=JSON.parse(row.body)
    if (!record(body)) throw Error("The waiting release has changed on disk.")
    if (!row.release) return {operation:row.operation,author:row.author,body}
    const release=decodeStrict(StoredReleaseSchema,JSON.parse(row.release))
    return {operation:row.operation,author:row.author,body,release:{...release,blueprint:readBlueprint(release.blueprint)}}
  }
  function drop() {
    db.query("DELETE FROM waiting").run()
    state=undefined
  }
  async function settle(next:ChangeState) {
    state=next
    if (next.decision==="pending") return
    if (next.decision==="committed" && waiting()?.release) await landed()
    drop()
  }
  function required() {
    const held=waiting()
    if (!held) throw Error("No change is waiting for approval.")
    return held
  }
  async function ask(held:Waiting,request:ChangeRequest) {
    const next=await request("propose",{operation:held.operation,...held.body})
    const {release}=held
    if (release && next.decision==="pending" && (next.plan?.receiptSha256!==release.receipt || next.plan.nextVersion!==release.nativeVersion)) {
      await settle(await request("abort",{operation:held.operation}))
      throw Error("The installed definitions changed. Review the draft again.")
    }
    await settle(next)
  }
  return {
    waiting,drop,
    shown:()=>state,
    async propose({author,body,release}:Proposal,request:ChangeRequest) {
      if (waiting()) throw Error("Another change is waiting for approval. Approve or withdraw it first.")
      const operation="studio:"+crypto.randomUUID()
      db.query("INSERT INTO waiting VALUES (1,?,?,?,?)").run(operation,author,JSON.stringify(body),release ? JSON.stringify(release) : null)
      try { await ask({operation,author,body,...(release && {release})},request) }
      catch (error) {
        try { await settle(await request("abort",{operation})) }
        catch (failed) { if (failed instanceof ChangeUnknown) drop() }
        throw error
      }
    },
    renew:(request:ChangeRequest)=>ask(required(),request),
    async refresh(request:ChangeRequest) {
      const held=waiting()
      state=undefined
      if (!held) return
      try { await settle(await request("change",{operation:held.operation})) }
      catch (error) {
        if (error instanceof ChangeUnknown) drop()
        else if (!(error instanceof DefinitionsBusy)) throw error
      }
    },
    async approve(seen:ChangeState["terms"],request:ChangeRequest) {
      const {operation}=required()
      if (!seen || !isDeepStrictEqual(seen,state?.terms)) throw Error("The change is different from the one you read. Read it again.")
      await settle(await request("approve",{operation,terms:seen}))
    },
    finish:async (request:ChangeRequest)=>settle(await request("apply",{operation:required().operation})),
    withdraw:async (request:ChangeRequest)=>settle(await request("abort",{operation:required().operation})),
  }
}

export type Approvals = ReturnType<typeof openApprovals>

type Review = {
  editor:Editor; people:Person[]; approvals:Approvals; request:ChangeRequest
  groups:(author:string,release:LiveVersion)=>NonNullable<StudioPanel["releaseGroups"]>
  publish:()=>Promise<void>; digest:(value:unknown)=>string; current:()=>Promise<boolean>
}

export function waitingRelease(f:Form,held:Waiting,{editor,people,approvals,request,groups,publish,digest,current}:Review) {
  const state=approvals.shown()
  const named=(id:string)=>people.find(person=>id===person.id || id==="user:"+person.id)?.name ?? "Another person"
  const {release}=held
  const approved=state?.approvedBy
  const needed=state?.rule==="second" && !approved
  f.heading(release ? "Release "+release.revision+" is waiting" : "A change of who approves is waiting",
    named(held.author)+" proposed it. "+(approved ? named(approved)+" approved it." :
      needed ? "Someone else who can publish must approve it." : state ? "No second approval is needed." : ""))
  if (release) f.panel.releaseGroups=groups(held.author,release)
  else if (state?.plan?.kind==="approvals") f.panel.releaseGroups=[releaseGroup("After this change",
    [state.plan.onePersonIsEnough ? "One person can publish a release." : "A second person approves every release."])]
  const step=(run:()=>Promise<void>,message:string)=>async ()=>{
    if (!editor.publish || !await current()) throw Error("Your access changed. Reload before continuing.")
    await run()
    return {readOnly:true,item:"@",message}
  }
  const done=release ? "Release "+release.revision+" is live." : "The approval rule changed."
  if (!editor.publish) return
  if (!state) f.note("The cell is still checking this change. Open it again in a moment.")
  else if (!state.terms) {
    f.note("Records, access or definitions changed after this was proposed. Check it again before anyone approves it.")
    f.action("renew","Check again",async ()=>({...await step(()=>approvals.renew(request),"Checked again. It needs approval.")(),item:"waiting"}))
  } else if (!needed) f.action("finish",release ? "Publish release" : "Change the rule",step(publish,done))
  else if (held.author!==editor.id) {
    const seen=digest(state.terms)
    f.panel.review=seen
    f.action("approve",release ? "Approve and publish" : "Approve the change",(_values,read)=>step(async ()=>{
      if (read!==seen) throw Error("The change is different from the one you read. Read it again.")
      await approvals.approve(state.terms,request)
      await publish()
    },done)())
  }
  f.action("withdraw","Withdraw",step(()=>approvals.withdraw(request),"Withdrawn. The draft is still saved."),"danger")
}

export function approvalRule(f:Form,{editor,approvals,request,current}:Pick<Review,"editor"|"approvals"|"request"|"current">) {
  f.heading("Who approves a release","Once two people can publish, a second person approves every release. Two people can agree that one is enough.")
  f.select("people","People needed",[choice("two","A second person approves"),choice("one","One person is enough")])
  f.action("rule","Propose this rule",async values=>{
    if (!editor.publish || !await current()) throw Error("Your access changed. Reload before continuing.")
    await approvals.propose({author:editor.id,body:{onePersonIsEnough:fieldValue(values,"people")==="one"}},request)
    return {readOnly:true,item:"waiting",message:"Proposed. See what it needs below."}
  })
}
