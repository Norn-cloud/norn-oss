import { createHash } from "node:crypto"
import { isDeepStrictEqual } from "node:util"
import type { Room } from "./studio-board.ts"

type Scope = Pick<Room,"orgId"|"environmentId">
export type AgentEndpoint = {
  endpoint:string
  token:(installation:string)=>string|Promise<string>
  reviewer:(scope:Room,thread:string)=>{kind:"human";subject:string}|undefined
}
export type AgentMode = {kind:"workspace"} | {kind:"delegated";delegator_id:string;delegation_id:string;revision:number}
export type Task = {room_id:string;thread_id:string;agent_id:string;revision:number}
export type Lease = {scope:Scope;task:Task;lease_id:number;expires_ms:number}
export type Dispatch = Omit<Lease,"expires_ms"> & {delivery_id:string;attempt:number;fork_id:string|null}
export type Receipt = {dispatch:Dispatch;mode:AgentMode;recorded_ms:number}

export class AgentRefusal extends Error {
  constructor(readonly status:number) { super("Agent request refused ("+status+")") }
}

function check(condition:unknown):asserts condition {
  if (!condition) throw Error("Invalid agent binding")
}

function positive(value:number) {
  return Number.isSafeInteger(value) && value > 0
}

export class StudioAgentBridge {
  private readonly origin:string
  private readonly scope:Scope

  constructor(private room:Room,private config:AgentEndpoint) {
    const url = new URL(config.endpoint)
    check(url.protocol === "https:" || url.protocol === "http:" && ["localhost","127.0.0.1","[::1]"].includes(url.hostname))
    check(!url.username && !url.password && !url.search && !url.hash && url.pathname === "/")
    this.origin = url.origin
    this.scope = {orgId:room.orgId,environmentId:room.environmentId}
  }

  private async post<T>(agent:string,path:string,body:unknown):Promise<T> {
    const token = await this.config.token(agent)
    check(typeof token === "string" && /^[\w.~-]+$/.test(token))
    const url = new URL("/v2/agents/"+path,this.origin)
    url.search = new URLSearchParams(this.scope).toString()
    const result = await fetch(url,{method:"POST",redirect:"error",signal:AbortSignal.timeout(15_000),
      headers:{authorization:"Bearer "+token,"content-type":"application/json"},body:JSON.stringify(body)})
    if (!result.ok) throw new AgentRefusal(result.status)
    return await result.json() as T
  }

  private bound(value:Lease|Dispatch,task:Task) {
    check(isDeepStrictEqual(value.scope,this.scope) && isDeepStrictEqual(value.task,task) &&
      task.room_id === this.room.room && positive(task.revision) && positive(value.lease_id))
  }

  async register(agent_id:string,mode:AgentMode) {
    const agent = await this.post<{agent_id:string;room_id:string;mode:AgentMode;revision:number;enabled:boolean;revoked:boolean}>(
      agent_id,"register",{agent_id,room_id:this.room.room,mode})
    check(agent.agent_id === agent_id && agent.room_id === this.room.room && agent.enabled === true &&
      agent.revoked === false && isDeepStrictEqual(agent.mode,mode) && positive(agent.revision))
    return agent.revision
  }

  async revoke(agent_id:string,delegation_id:string,revision:number) {
    const result = await this.post<{agent_id:string;revoked:boolean;revision:number}>(agent_id,"revoke",{agent_id,delegation_id,revision})
    check(result.agent_id === agent_id && result.revoked === true && result.revision === revision+1)
  }

  async wake(task:Task,delivery_key:string,fork_id:string|null = null) {
    check(task.room_id === this.room.room && positive(task.revision))
    const job = await this.post<{task:Task;delivery_id:string;fork_id:string|null;phase:unknown}>(task.agent_id,"wakes",{task,delivery_key,fork_id})
    check(isDeepStrictEqual(job.task,task) && job.fork_id === fork_id &&
      job.delivery_id === createHash("sha256").update(delivery_key).digest("hex"))
    return {delivery:job.delivery_id,completed:job.phase === "Completed"}
  }

  async claim(task:Task,delivery_id:string,ttl_ms:number,exclusive = false) {
    check(task.room_id === this.room.room && positive(task.revision))
    const {lease,dispatch} = await this.post<{lease:Lease;dispatch:Dispatch|null}>(task.agent_id,"leases/claim",
      {task,delivery_id,ttl_ms,exclusive:exclusive || undefined})
    this.bound(lease,task)
    check(positive(lease.expires_ms))
    if (dispatch !== null) {
      this.bound(dispatch,task)
      check(dispatch.lease_id === lease.lease_id && dispatch.delivery_id === delivery_id && positive(dispatch.attempt) &&
        (dispatch.fork_id === null || typeof dispatch.fork_id === "string"))
    }
    return {lease,dispatch}
  }

  async withDelivery<T>(task:Task,delivery:string,ttl:number,
    run:(dispatch:Dispatch,renew:()=>Promise<void>)=>Promise<T>) {
    const claim = await this.claim(task,delivery,ttl,true)
    let held = claim.lease, closed = false, succeeded = false
    let heartbeat:Promise<void>|undefined
    const renew = () => {
      if (closed) throw Error("Closed agent delivery")
      heartbeat ??= this.renew(held,ttl).then(next=>{held=next}).finally(()=>{heartbeat=undefined})
      return heartbeat
    }
    try {
      const result = claim.dispatch && await run(claim.dispatch,renew)
      succeeded = true
      return result
    } finally {
      closed = true
      await heartbeat?.catch(()=>undefined)
      await this.release(held).catch(error=>{ if (succeeded) throw error })
    }
  }

  async renew(lease:Lease,ttl_ms:number) {
    this.bound(lease,lease.task)
    const result = await this.post<Lease>(lease.task.agent_id,"leases/renew",{lease,ttl_ms})
    check(positive(result.expires_ms) && isDeepStrictEqual(result,{...lease,expires_ms:result.expires_ms}))
    return result
  }

  async handoff(lease:Lease,agent_id:string,ttl_ms:number) {
    this.bound(lease,lease.task)
    const next = await this.post<Lease>(lease.task.agent_id,"leases/handoff",{lease,agent_id,ttl_ms})
    this.bound(next,{...lease.task,agent_id,revision:next.task.revision})
    check(next.lease_id > lease.lease_id && positive(next.expires_ms))
    return next
  }

  async release(lease:Lease) {
    this.bound(lease,lease.task)
    check(isDeepStrictEqual(await this.post(lease.task.agent_id,"leases/release",lease),lease))
  }

  async fail(dispatch:Dispatch,retry_after_ms:number) {
    this.bound(dispatch,dispatch.task)
    check(isDeepStrictEqual(await this.post(dispatch.task.agent_id,"wakes/fail",{dispatch,retry_after_ms}),dispatch))
  }

  async propose(dispatch:Dispatch,content:string) {
    this.bound(dispatch,dispatch.task)
    const result = await this.post<Receipt>(dispatch.task.agent_id,"proposals",{dispatch,content})
    const {mode} = result
    check(isDeepStrictEqual(result.dispatch,dispatch) && positive(result.recorded_ms) &&
      (mode.kind === "workspace" || mode.kind === "delegated" && mode.revision === dispatch.task.revision &&
        !!mode.delegator_id && !!mode.delegation_id))
    return result
  }

  reviewer(thread:string) {
    const actor = this.config.reviewer(this.room,thread)
    check(actor?.kind === "human" && actor.subject.trim())
    return actor.subject
  }
}
