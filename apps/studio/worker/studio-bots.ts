import type { AgentMode } from "../scripts/studio-agent-bridge.ts"
import type { AgentWorker, BoardJob, Message, Room, StudioBoard } from "../scripts/studio-board.ts"

export type Capability = "read"|"claim"|"reply"|"proposal"|"wait"|"activity"
type Scope = Room & {permissions:readonly Capability[]}
export type Installation = Scope & {
  id:string
  bot:string
  enabled:boolean
  revision:string
  catalogDigest:string
} & ({kind:"personal"; human:string; grant:string} | {kind:"workspace"; service:string})

export type BotAccess = {
  installation:Installation
  delegation?:Scope & {id:string; installation:string; human:string; active:boolean}
  policy:Scope & {optedIn:boolean}
  actor:Scope & {subject:string; kind:"human"|"service"; approved:boolean}
  catalogDigest:string
}

type Resolve = (room:Room,installation:string)=>BotAccess|undefined

function sameRoom(a:Room,b:Room) {
  return a.orgId === b.orgId && a.environmentId === b.environmentId && a.room === b.room
}

function authorize(room:Room,id:string,resolve:Resolve) {
  const access = resolve(room,id)
  if (!access) throw Error("Unavailable identity")
  const {installation,delegation,policy,actor,catalogDigest} = access
  const scopes:Scope[] = [installation,policy,actor]
  if (!id || installation.id !== id || !installation.bot || !installation.revision ||
      installation.enabled !== true || policy.optedIn !== true || actor.approved !== true || !actor.subject ||
      !catalogDigest || installation.catalogDigest !== catalogDigest) throw Error("Unavailable installation")
  if (installation.kind === "personal") {
    if (delegation?.active !== true || !installation.grant || delegation.id !== installation.grant ||
        delegation.installation !== id || delegation.human !== installation.human ||
        actor.kind !== "human" || actor.subject !== installation.human) throw Error("Unavailable delegation")
    scopes.push(delegation)
  } else if (installation.kind !== "workspace" || actor.kind !== "service" || actor.subject !== installation.service) {
    throw Error("Unavailable service")
  }
  if (!scopes.every(scope => sameRoom(room,scope))) throw Error("Unavailable room")
  const permissions = installation.permissions.filter(p => scopes.every(s => Array.isArray(s.permissions) && s.permissions.includes(p)))
  if (!permissions.includes("read")) throw Error("Unavailable access")
  const {bot,kind,revision} = installation
  const via = kind === "personal" ? installation.human : null
  const identity = JSON.stringify([room.orgId,room.environmentId,room.room,id,revision,bot,kind,
    actor.subject,kind === "personal" ? installation.grant : null,catalogDigest,permissions])
  const mode:AgentMode = kind === "personal"
    ? {kind:"delegated",delegator_id:installation.human,delegation_id:installation.grant,revision:Number(revision)}
    : {kind:"workspace"}
  return {identity,permissions,catalogDigest,revision,mode,attribution:{bot,via,display:via ? bot+" via "+via : bot}}
}

export class StudioBots {
  constructor(readonly board:StudioBoard,private resolve:Resolve) {}

  discover(id:string) {
    return authorize(this.board.scope,id,this.resolve)
  }

  dispatch(id:string,capability:Capability) {
    const start = this.discover(id)
    if (!start.permissions.includes(capability)) throw Error("Unavailable operation")
    const current = () => {
      const now = this.discover(id)
      if (now.identity !== start.identity) throw Error("Bot authority changed")
      return now
    }
    const disclose = (message:Message,permissions:readonly Capability[]) => {
      const {author,...body} = message
      return permissions.includes("activity") ? {...body,author} : body
    }
    const requireOperation = (expected:Capability) => {
      if (capability !== expected) throw Error("Wrong bot operation")
      return current()
    }
    return {
      identity:start.identity,
      read:(thread:string) => {
        const {permissions} = requireOperation("read")
        return this.board.read(thread).map(message=>disclose(message,permissions))
      },
      wait:async (thread:string,after:string,signal?:AbortSignal) => {
        requireOperation("wait")
        const message = await this.board.waitAfter(thread,after,10_000,signal)
        const {permissions} = current()
        return message && disclose(message,permissions)
      },
      claim:(thread:string) => {
        requireOperation("claim")
        return this.board.claimReadyTask(thread,id)
      },
      reply:(thread:string,message:string,text:string) => {
        const {attribution,permissions} = requireOperation("reply")
        if (this.board.agents) throw Error("Human approval required")
        return disclose(this.board.reply(thread,message,text,attribution.display),permissions)
      },
      propose:(thread:string,operation:string,text:string) => {
        const {attribution,permissions} = requireOperation("proposal")
        const result = this.board.propose(id,operation,thread,text,JSON.stringify(attribution))
        return permissions.includes("activity") ? {...result,attribution} : result
      },
    }
  }

  async wake(message:string,execute:(installation:string,event:Omit<Message,"author">,key:string)=>Promise<string>) {
    return Promise.all(this.board.pending(message).map(job =>
      this.run(job,(event,key) => execute(job.installation,event,key))))
  }

  approveAgent(operation:string,confirmedBy:string) {
    return this.board.approveAgent(operation,confirmedBy,id=>this.dispatch(id,"proposal").identity)
  }

  async run(job:BoardJob,execute:AgentWorker) {
    const {installation,revision} = job
    if (this.board.agents) return this.board.runAgent(job,() => {
      const access = this.discover(installation)
      if (access.revision !== revision || !access.permissions.includes("claim") || !access.permissions.includes("proposal"))
        throw Error("Unavailable agent operation")
      return access
    },execute)
    return this.board.run(job,async ({author:_,...event},key) => {
      if (this.discover(installation).revision !== revision) throw Error("Stale watcher installation")
      const run = this.dispatch(installation,"proposal")
      const {thread} = event
      const proposal = await execute(event,key)
      return () => run.propose(thread,key,proposal)
    })
  }
}
