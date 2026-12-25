import { mkdtemp, rm, stat } from "node:fs/promises"
import { join } from "node:path"
import { isDeepStrictEqual } from "node:util"
import { installedAction, scopedPath } from "../exact/installed.ts"
import { readRows, type Send } from "../exact/work-session.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import { WorkCommandSchema } from "../exact/studio-boundary.ts"
import { nativeCli } from "./native-cli.ts"
import { startLocalCell } from "./local-cell-process.ts"
import { hash } from "./screen-admission.ts"

type Head = { commits:number; hash:string }
type Step = ReturnType<typeof command>
type Authority = { actor:string; roles:readonly string[]; revision:string; actions:readonly string[]; fields:readonly string[] }
type Host = {
  main:string; scratch:string; orgId:string; environmentId:string; objectType:string
  current:()=>Authority | null
  live:Send
  reserve:()=>null | (()=>void)
}
type Cell = Awaited<ReturnType<typeof startLocalCell>>
const maxBytes = 64*1024*1024
const lifetime = 15*60*1000
const maxSteps = 32

function command(raw:unknown) {
  const step = decodeStrict(WorkCommandSchema,raw)
  if (Buffer.byteLength(JSON.stringify(step))>16384) throw Error("Fork step limit exceeded")
  return step
}

async function bounded(file:string) {
  const size = async (path:string)=>stat(path).then(s=>s.size,(e:NodeJS.ErrnoException)=>{
    if (e.code==="ENOENT") return 0
    throw e
  })
  const bytes = (await stat(file)).size + await size(file+"-wal")
  if (!bytes || bytes>maxBytes) throw Error("Cell copy limit exceeded")
}

async function run(cwd:string, ...args:string[]) {
  const proc = Bun.spawn([nativeCli(),"cell",...args,"--json"],{cwd,stdout:"pipe",stderr:"ignore",timeout:20000})
  const [exit,body] = await Promise.all([proc.exited,new Response(proc.stdout).text()])
  if (exit!==0) throw Error("Cell history unavailable")
  const report = JSON.parse(body)
  const d = report.diagnosis
  if (!Number.isSafeInteger(d?.headCommit) || d.headCommit<1 || d.provenThrough!==d.headCommit ||
      d.journalCommits!==d.headCommit || d.firstUnproven!==null) throw Error("Unproven cell head")
  return report
}

export async function cellHead(host:Pick<Host,"main"|"scratch"|"orgId"|"environmentId">):Promise<Head> {
  await bounded(host.main)
  const dir = await mkdtemp(join(host.scratch,"head-"))
  try {
    const {manifest,diagnosis} = await run(dir,"backup",host.main,join(dir,"journal"))
    if (manifest.scope!==host.orgId+"/"+host.environmentId || manifest.headCommitSeq!==diagnosis.headCommit ||
        !/^[a-f0-9]{64}$/.test(manifest.headHash)) throw Error("Invalid cell head")
    return {commits:manifest.headCommitSeq,hash:manifest.headHash}
  } finally { await rm(dir,{recursive:true,force:true}) }
}

export function localReader(cell:Cell, orgId:string, environmentId:string, actor:string, roles:readonly string[]):Send {
  const query = new URLSearchParams({orgId,environmentId}).toString()
  return (path,init)=>{
    const headers = new Headers(init.headers)
    headers.set("x-norn-dev-token",cell.token)
    headers.set("x-norn-actor",actor)
    headers.set("x-norn-roles",roles.join(","))
    return fetch(cell.base+scopedPath(path,query),{...init,headers,redirect:"error",signal:AbortSignal.timeout(10000)})
  }
}

export async function createFork(host:Host, expected:Head) {
  const grant = host.current()
  if (!grant) throw Error("Fork unavailable")
  const authority = structuredClone(grant)
  if (!authority.roles.length || !authority.fields.length) throw Error("Fork unavailable")
  const base = await cellHead(host)
  if (!isDeepStrictEqual(base,expected)) throw Error("Rebase required")
  const id = crypto.randomUUID()
  const dir = await mkdtemp(join(host.scratch,"fork-"))
  const file = join(dir,"candidate.sqlite")
  const expires = Date.now()+lifetime
  const steps:Step[] = []
  let cell:Cell | undefined
  let closed = false
  let busy = false
  const timer = setTimeout(()=>{ if (!busy) void discardFork() },lifetime)
  timer.unref()
  async function discardFork() {
    if (busy) throw Error("Fork busy")
    if (closed) return
    closed = true
    clearTimeout(timer)
    if (cell) { cell.child.kill(); await cell.child.exited }
    await rm(dir,{recursive:true,force:true})
  }
  function check() {
    if (closed || Date.now()>=expires || !isDeepStrictEqual(host.current(),authority)) throw Error("Fork unavailable")
  }
  async function exclusive<T>(work:()=>Promise<T>) {
    if (busy) throw Error("Fork busy")
    busy = true
    try {
      check()
      return await work()
    } finally {
      busy = false
      if (Date.now()>=expires) await discardFork()
    }
  }
  async function unchanged() {
    if (!isDeepStrictEqual(await cellHead(host),base)) throw Error("Rebase required")
    check()
  }
  const fields = new Set(authority.fields)
  async function disclosed(send:Send) {
    const result = await readRows(async path=>{
      const response = await send(path,{method:"GET",cache:"no-store"})
      if (!response.ok) throw Error("Fork read unavailable")
      return response.text()
    },host.orgId+"/"+host.environmentId,host.objectType,undefined,true)
    if (result.incomplete || result.rows.length>1000) throw Error("Incomplete fork read")
    check()
    return new Map(result.rows.map(row=>[row.id,Object.fromEntries(Object.entries(row.values).filter(([k])=>fields.has(k)))]))
  }
  try {
    const {restored} = await run(dir,"restore",host.main,"--target",file,"--staging",join(dir,"journal"),"--through",String(base.commits))
    if (restored.commits!==base.commits || restored.exportHead!==base.hash) throw Error("Rebase required")
    await bounded(file)
    cell = await startLocalCell(file,host.orgId,host.environmentId,"scenario")
    const candidate = localReader(cell,host.orgId,host.environmentId,authority.actor,authority.roles)
    const before = await disclosed(host.live)
    if (!isDeepStrictEqual(before,await disclosed(candidate))) throw Error("Fork disclosure mismatch")
    await unchanged()
    const apply = (send:Send,step:Step,index:number)=>
      installedAction(send,step.action,step.ids,step.input,id+"-"+index)
    function recordForkStep(raw:unknown) {
      return exclusive(async ()=>{
        const step = command(raw)
        if (!authority.actions.includes(step.action) || steps.length>=maxSteps) throw Error("Fork step unavailable")
        await bounded(file)
        check()
        const result = await apply(candidate,step,steps.length)
        if (result.kind!=="committed") throw Error("Fork action "+result.kind)
        steps.push(step)
        await bounded(file)
        check()
        return {step:steps.length,receipt:result.receipt}
      })
    }
    async function diff() {
      await bounded(file)
      const after = await disclosed(candidate)
      const records = [...new Set([...before.keys(),...after.keys()])].sort()
        .filter(key=>!isDeepStrictEqual(before.get(key),after.get(key)))
        .map(key=>({id:key,baseline:before.get(key) ?? null,candidate:after.get(key) ?? null}))
      return {records:structuredClone(records),digest:hash([id,base,steps,records])}
    }
    function computeDisclosedDiff() { return exclusive(diff) }
    async function mergeIntoLive(approval:string) {
      let attempted = false
      try {
        return await exclusive(async ()=>{
          if (!steps.length || (await diff()).digest!==approval) throw Error("Review the current fork")
          const release = host.reserve()
          if (!release) throw Error("Cell busy")
          const receipts:string[] = []
          try {
            await unchanged()
            for (const [index,step] of steps.entries()) {
              check()
              attempted = true
              const result = await apply(host.live,step,index)
              if (result.kind!=="committed") return {status:result.kind,receipts,operation:id+"-"+index}
              receipts.push(result.receipt)
            }
            return {status:"merged" as const,receipts}
          } finally { release() }
        })
      } finally { if (attempted) await discardFork() }
    }
    return {id,base:{...base},expires,recordForkStep,computeDisclosedDiff,mergeIntoLive,discardFork}
  } catch (error) {
    await discardFork()
    throw error
  }
}
