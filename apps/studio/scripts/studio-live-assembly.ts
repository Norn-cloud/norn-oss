import { Database } from "bun:sqlite"
import { join } from "node:path"
import { StudioBots } from "../worker/studio-bots.ts"
import { PinnedArtifact } from "../exact/studio-pinned-artifact.ts"
import { decide, evidenceMap, projectConfirmation, projectPoll, timelineAnchors, vote,
  type Confirmation, type Poll } from "../exact/studio-stream-blocks.ts"
import { StudioBoard } from "./studio-board.ts"
import { cellHead, createFork } from "./studio-fork-workflow.ts"
import { samplePin, sampleRooms, seedCollaboration, type SampleSend } from "./operations-sample.ts"
import type { studioRooms } from "./studio-room-host.ts"

type Trial = Awaited<ReturnType<typeof createFork>>
type Service = ReturnType<ReturnType<typeof studioRooms>["connect"]>
const eligible = Object.keys(sampleRooms).map(id=>"user:"+id)
const initialPoll:Poll = {id:"shift",version:1,question:"When should we switch shifts?",closed:false,eligible,
  options:[{id:"early",label:"14:00"},{id:"late",label:"15:00"}],votes:[]}
const coverageDecision:Confirmation = {id:"coverage",version:1,title:"Approve the coverage request?",eligible}
const initialDecision:Confirmation = {id:"handoff",version:1,title:"Confirm the handoff checklist",eligible}
const evidence = evidenceMap({title:"Shift log",fields:[],readings:[],notice:""},{
  title:"Shift log · page 1",page:1,kind:"image",preview:"/shift-log.svg",
  segments:[{text:"Dispatch  24 units",locator:"1"}],
  fields:[{id:"units",label:"Units received",tone:"indigo",segment:0,start:10,end:12,quote:"24",
    rect:{page:1,x:0.51,y:0.5,width:0.13,height:0.25}}],
})

export async function liveAssembly(home:string,send:SampleSend,pin:Service,reserve:()=>null|(()=>void),revision:()=>string) {
  const db = new Database(join(home,"collaboration.sqlite"),{create:true,strict:true})
  const board = new StudioBoard(db,samplePin)
  const scope = {...samplePin,permissions:["read","claim","activity"] as const}
  const human = "desk lead", installation = "shift-helper", catalogDigest = revision()
  const bots = new StudioBots(board,()=>({
    installation:{...scope,kind:"personal",human,grant:"shift",id:installation,bot:"Roster agent",revision:"1",enabled:true,catalogDigest},
    delegation:{...scope,id:"shift",installation,human,active:true},policy:{...scope,optedIn:true},
    actor:{...scope,subject:human,kind:"human",approved:true},catalogDigest,
  }))
  const thread = "coverage"
  const task = board.post(thread,"Check shift coverage",human)
  const trials = new Map<string,Trial>()
  const locks = new Set<string>()
  const main = join(home,"cells",samplePin.orgId,"cell.db")
  const base = {main,scratch:home,orgId:samplePin.orgId,environmentId:samplePin.environmentId,objectType:"planning.ScheduleEntry",reserve}
  async function start(actor:string) {
    const authority = {actor,roles:["planner"],revision:revision(),actions:["planning.schedule"],fields:["period","station","slots"]}
    const trial = await createFork({...base,current:()=>revision()===authority.revision ? authority : null,
      live:send(actor.slice(5),false)},await cellHead(base))
    try {
      await trial.recordForkStep({action:"planning.schedule",ids:{shift:"extra-"+trial.id},
        input:{period:"Evening",station:"Dispatch",slots:1}})
      trials.set(actor,trial)
    } catch (error) {
      await trial.discardFork()
      throw error
    }
  }
  async function close() {
    await Promise.all([...trials.values()].map(trial=>trial.discardFork()))
    db.close()
  }
  try {
    db.exec("CREATE TABLE IF NOT EXISTS stream (id INTEGER PRIMARY KEY, poll TEXT, decision TEXT)")
    if (!db.query("SELECT id FROM stream WHERE id=1").get()) {
      await seedCollaboration(send)
      db.run("INSERT INTO stream VALUES(1,?,?)",[JSON.stringify(initialPoll),JSON.stringify(initialDecision)])
    }
    db.run("INSERT OR IGNORE INTO stream(id,decision) VALUES(2,?)",[JSON.stringify(coverageDecision)])
    if (!pin.sync().sessionSeq) {
      const doc = new PinnedArtifact(samplePin)
      const {projection,sessionSeq} = pin.update([doc.edit(0,0,"Confirm coverage before the afternoon handoff.",{comparison:["list","gallery"]})])
      pin.publish({operation:"seed",expectedRevision:0,projection,sessionSeq})
    }
    if (!board.leaseStatus(thread)) bots.dispatch(installation,"claim").claim(thread)
    await start("user:sam")
  } catch (error) {
    await close()
    throw error
  }
  const read = db.query<{poll:string;decision:string},[]>("SELECT poll,decision FROM stream WHERE id=1")
  const coverage = db.query<{decision:string},[]>("SELECT decision FROM stream WHERE id=2")
  function state() {
    const row = read.get()!
    return {poll:JSON.parse(row.poll) as Poll,decision:JSON.parse(row.decision) as Confirmation,
      request:JSON.parse(coverage.get()!.decision) as Confirmation}
  }
  function snapshot(actor:string) {
    const {poll,decision,request} = state()
    const lease = board.leaseStatus(thread)
    const trial = trials.get(actor)
    const anchors = timelineAnchors([
      {id:"poll",visible:true,title:poll.question,openPoll:!poll.closed,day:""},
      {id:"decision",visible:true,title:decision.title,needsDecision:!decision.decision,day:""},
    ])
    return {poll:projectPoll(poll,actor),decision:projectConfirmation(decision,actor),request:projectConfirmation(request,actor),evidence,anchors,
      proposal:"Request one more person for afternoon dispatch. The desk lead will assign the shift.",
      author:bots.discover(installation).attribution.display,task:task.text,expires:lease?.expires ?? 0,
      fork:trial && trial.expires>Date.now() ? trial.id : ""}
  }
  async function change(actor:string,op:string,value:string,version:number,key:string) {
    if (op==="vote" || op==="decide" || op==="coverage") return db.transaction(()=>{
      const {poll,decision,request} = state()
      if (op==="vote") {
        const updated = vote(poll,version,actor,value)
        db.run("UPDATE stream SET poll=? WHERE id=1",[JSON.stringify(updated)])
        return {message:"Vote recorded"}
      }
      if (value!=="approve" && value!=="decline") throw Error("Invalid decision")
      const block = op==="coverage" ? request : decision
      const updated = decide(block,{id:block.id,actor,version,key,verdict:value},crypto.randomUUID())
      db.run("UPDATE stream SET decision=? WHERE id=?",[JSON.stringify(updated),op==="coverage" ? 2 : 1])
      return {message:"Decision saved"}
    }).immediate()
    if (locks.has(actor)) throw Error("Busy")
    locks.add(actor)
    try {
      const trial = trials.get(actor)
      if (op==="fork" && (!trial || trial.expires<=Date.now())) {
        await start(actor)
        return {message:"Fork ready for review"}
      }
      if (!trial || trial.id!==key) throw Error("Fork changed")
      if (op==="inspect") {
        const diff = await trial.computeDisclosedDiff()
        return {message:"Review the proposed shift",digest:diff.digest,changes:diff.records.map(row=>({
          id:row.id,description:[row.candidate?.period,row.candidate?.station,String(row.candidate?.slots)+" extra place"].join(" · ")}))}
      }
      if (op==="merge") {
        const result = await trial.mergeIntoLive(value)
        trials.delete(actor)
        return {message:result.status==="merged" ? "Merged into the live plan" : "Merge "+result.status,receipt:result.receipts.join(", ")}
      }
      if (op!=="discard") throw Error("Unknown operation")
      await trial.discardFork()
      trials.delete(actor)
      return {message:"Fork discarded"}
    } finally { locks.delete(actor) }
  }
  return {snapshot,change,close}
}
