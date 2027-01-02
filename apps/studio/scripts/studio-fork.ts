import { fieldValue, quantity, type Form, type Values } from "./studio-form.ts"

type Json = Record<string,unknown>
export type PostCell = (step:string,body:Json,world?:string) => Promise<Json>
export type ForkRequest = (world:string,step:"clock:advance" | "definitions:rebase",body:Json) => Promise<Json>

const record = (value:unknown):value is Json => typeof value==="object" && value!==null && !Array.isArray(value)
const count = (value:unknown) => typeof value==="number" && Number.isSafeInteger(value) && value>=0 ? value : undefined
const reasons:Record<string,string> = {
  notPermitted:"The fork's rules do not let a timer do this.",
  postsToLedger:"It posts quantities, which a fork does not do.",
  refused:"The action was refused.",
}
const turns = 64

export function postCell(address:(step:string)=>string,authorization:()=>string):PostCell {
  return async (step,body,world)=>{
    const response=await fetch(address(step),{method:"POST",redirect:"error",cache:"no-store",signal:AbortSignal.timeout(20_000),
      headers:{authorization:authorization(),"content-type":"application/json",...(world && {"x-norn-world":world})},body:JSON.stringify(body)})
    const data:unknown=await response.json()
    if (!record(data)) throw Error("The cell returned an incomplete answer.")
    if (!response.ok) throw Error(typeof data.message==="string" ? "The cell refused: "+data.message.slice(0,480)+"." : "The cell refused this.")
    return data
  }
}

function named(values:Values,key:string) {
  const world=fieldValue(values,key)
  if (!/^[0-9a-f]{32}$/.test(world)) throw Error("Enter the fork's 32-character id.")
  return world
}

export async function moveFork(request:ForkRequest,world:string,toMs?:number) {
  let ran=0
  const held:string[]=[]
  for (let turn=0;turn<turns;turn++) {
    const told=await request(world,"clock:advance",toMs===undefined ? {} : {toMs})
    const now=count(told.nowMs), more=count(told.ran)
    if (now===undefined || more===undefined || typeof told.done!=="boolean") throw Error("The fork returned an incomplete answer.")
    ran+=more
    if (Array.isArray(told.timersNotRun)) for (const timer of told.timersNotRun) if (record(timer))
      held.push(String(timer.action)+" · "+(reasons[String(timer.why)] ?? "It did not run."))
    if (!told.done && toMs!==undefined) continue
    return ["Its time is "+new Date(now).toISOString().slice(0,16).replace("T"," ")+" UTC.",
      ...(toMs===undefined ? [] : [quantity(ran,"timer")+" ran."]),...held]
  }
  throw Error("More timers are due than one request can run. Move its time again to continue.")
}

export function forks(f:Form,request:ForkRequest) {
  f.heading("Forks","A fork is a private copy of this workspace for trying changes. Nothing you do in it reaches live records.")
  f.field("world","Fork id","",[],"The operator who made the fork can give you this.")
  f.field("until","Move its time to","",[],"For example 2027-02-01 09:00, in UTC. A fork's time never goes back.")
  f.field("from","Take over definitions from","",[],"The id of an older fork. The new fork installs what was changed there.")
  f.action("fork-time","See its time",async values=>({readOnly:true,message:"",lines:await moveFork(request,named(values,"world"))}),"quiet")
  f.action("fork-move","Move its time",async values=>{
    const until=fieldValue(values,"until")
    const toMs=/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/.test(until) ? Date.parse(until.replace(" ","T")+":00Z") : NaN
    if (!Number.isSafeInteger(toMs)) throw Error("Enter a time such as 2027-02-01 09:00.")
    return {readOnly:true,message:"",lines:await moveFork(request,named(values,"world"),toMs)}
  })
  f.action("fork-rebase","Take over definitions",async values=>{
    const told=await request(named(values,"world"),"definitions:rebase",{from:named(values,"from")})
    const version=record(told.installed) ? count(told.installed.definitionsVersion) : undefined
    if (version===undefined) throw Error("The fork returned an incomplete answer.")
    return {readOnly:true,message:"The fork now has those definitions, as version "+version+"."}
  })
}
