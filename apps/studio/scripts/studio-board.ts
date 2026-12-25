import { createHash } from "node:crypto"
import type { Database } from "bun:sqlite"
import { isDeepStrictEqual } from "node:util"
import { AgentRefusal, StudioAgentBridge, type AgentEndpoint, type AgentMode, type Dispatch, type Receipt } from "./studio-agent-bridge.ts"

export type Room = Readonly<{orgId:string; environmentId:string; room:string}>
export type Message = {id:string; thread:string; text:string; author:string; state:string|null; review:string|null}
type Lease = {thread:string; owner:string; token:string; expires:number}
type Watch = {installation:string; revision:string; thread?:string}
type Pending = {dispatch:string;content:string;identity:string;receipt:string|null;approver:string|null}
export type AgentWorker = (message:Omit<Message,"author">,key:string,renew?:()=>Promise<void>)=>Promise<string>
export type BoardJob = {scope:string; installation:string; revision:string; message:string}
export type ExternalThread = {connector:string; kind:"channel"|"ticket"|"pr"; externalId:string}
export interface SyncGateway {
  send(target:ExternalThread, reply:{id:string; text:string; author:string}):Promise<void>
}

export const boardValueLimit = 4096
const leaseMs = 300_000
const retryDelayMs = 30_000
function requireValue(value:string) {
  if (typeof value !== "string" || !value.trim() || value.includes("\0") || value.length > boardValueLimit)
    throw Error("Invalid board value")
  return value
}

export class StudioBoard {
  readonly scope:Room
  private readonly key:string

  readonly agents:StudioAgentBridge|undefined

  constructor(private db:Database, scope:Room, private clock:()=>number = Date.now, endpoint?:AgentEndpoint) {
    const {orgId,environmentId,room} = scope
    this.scope = Object.freeze({orgId,environmentId,room})
    this.agents = endpoint === undefined ? undefined : new StudioAgentBridge(this.scope,endpoint)
    this.key = JSON.stringify([orgId,environmentId,room].map(requireValue))
    db.exec(`
      CREATE TABLE IF NOT EXISTS board_message (
        seq INTEGER PRIMARY KEY, scope TEXT NOT NULL, id TEXT NOT NULL, thread TEXT NOT NULL,
        text TEXT NOT NULL, author TEXT NOT NULL, state TEXT, review TEXT, UNIQUE(scope,id)
      );
      CREATE INDEX IF NOT EXISTS board_thread ON board_message(scope,thread,seq);
      CREATE TABLE IF NOT EXISTS board_lease (
        scope TEXT, thread TEXT, owner TEXT, token TEXT, expires INTEGER, PRIMARY KEY(scope,thread)
      );
      CREATE TABLE IF NOT EXISTS board_turn (
        scope TEXT, thread TEXT, owner TEXT, authority TEXT, session TEXT, operation TEXT, token TEXT,
        done INTEGER DEFAULT 0, PRIMARY KEY(scope,thread,owner,authority,operation)
      );
      CREATE TABLE IF NOT EXISTS board_watch (
        scope TEXT, installation TEXT, revision TEXT, thread TEXT, PRIMARY KEY(scope,installation)
      );
      CREATE TABLE IF NOT EXISTS board_job (
        scope TEXT, installation TEXT, revision TEXT, message TEXT, token TEXT, expires INTEGER,
        done INTEGER DEFAULT 0, PRIMARY KEY(scope,installation,revision,message)
      );
      CREATE TABLE IF NOT EXISTS board_proposal (
        scope TEXT, installation TEXT, operation TEXT, thread TEXT, proposal TEXT, attribution TEXT,
        receipt TEXT, PRIMARY KEY(scope,installation,operation)
      );
      CREATE TABLE IF NOT EXISTS board_agent_review (
        scope TEXT, operation TEXT, identity TEXT, dispatch TEXT, content TEXT, receipt TEXT, approver TEXT,
        PRIMARY KEY(scope,operation)
      );
      CREATE TABLE IF NOT EXISTS board_external (
        scope TEXT, thread TEXT, target TEXT, revision INTEGER, PRIMARY KEY(scope,thread), UNIQUE(scope,target)
      );
    `)
  }

  private message(id:string) {
    return this.db.query<Message,[string,string]>(
      "SELECT id,thread,text,author,state,review FROM board_message WHERE scope=? AND id=?").get(this.key,id)
  }

  private root(thread:string) {
    const root = this.message(thread)
    if (!root || root.thread !== thread) throw Error("Unavailable thread")
    return root
  }

  private append(id:string,thread:string,text:string,author:string) {
    return this.db.transaction(() => {
      const previous = this.message(id)
      if (previous) {
        if (previous.thread !== thread || previous.text !== text || previous.author !== author)
          throw Error("Message ID conflict")
        return previous
      }
      this.db.run("INSERT INTO board_message(scope,id,thread,text,author) VALUES(?,?,?,?,?)",
        [this.key,requireValue(id),thread,requireValue(text),requireValue(author)])
      this.db.run(`INSERT INTO board_job(scope,installation,revision,message,expires)
        SELECT scope,installation,revision,?,? FROM board_watch WHERE scope=? AND (thread IS NULL OR thread=?)`,
        [id,this.clock(),this.key,thread])
      return this.message(id)!
    }).immediate()
  }

  post(id:string,text:string,author:string) {
    return this.append(id,id,text,author)
  }

  reply(thread:string,id:string,text:string,author:string) {
    this.root(thread)
    if (thread === id) throw Error("Reply needs a new message ID")
    return this.append(id,thread,text,author)
  }

  read(thread:string) {
    this.root(thread)
    return this.db.query<Message,[string,string]>(`SELECT id,thread,text,author,state,review FROM board_message
      WHERE scope=? AND thread=? ORDER BY seq LIMIT 100`).all(this.key,thread)
  }

  async waitAfter(thread:string,after:string,timeoutMs = 10_000,signal?:AbortSignal) {
    if (this.message(after)?.thread !== thread || !Number.isSafeInteger(timeoutMs) || timeoutMs < 0 || timeoutMs > 30_000)
      throw Error("Invalid board cursor")
    const deadline = performance.now() + timeoutMs
    const next = this.db.query<Message,[string,string,string,string]>(`SELECT id,thread,text,author,state,review
      FROM board_message WHERE scope=? AND thread=? AND seq>(
        SELECT seq FROM board_message WHERE scope=? AND id=?) ORDER BY seq LIMIT 1`)
    for (;;) {
      signal?.throwIfAborted()
      const message = next.get(this.key,thread,this.key,after)
      if (message || performance.now() >= deadline) return message
      await new Promise(resolve => { setTimeout(resolve,Math.min(100,deadline - performance.now())) })
    }
  }

  private lease(thread:string,owner:string,ttl:number,prior?:Lease) {
    if (this.agents) throw Error("Use the configured agent worker")
    return this.db.transaction(() => {
      this.root(thread)
      const now = this.clock()
      if (!Number.isSafeInteger(ttl) || ttl < 1 || ttl > leaseMs) throw Error("Invalid lease duration")
      const held = this.db.query<Lease,[string,string,number]>(
        "SELECT thread,owner,token,expires FROM board_lease WHERE scope=? AND thread=? AND expires>?")
        .get(this.key,thread,now)
      if (prior ? !held || prior.owner !== held.owner || prior.token !== held.token : held)
        throw Error("Task unavailable")
      const token = crypto.randomUUID(), expires = now + ttl
      this.db.run("INSERT OR REPLACE INTO board_lease VALUES(?,?,?,?,?)",
        [this.key,thread,requireValue(owner),token,expires])
      return {thread,owner,token,expires}
    }).immediate()
  }

  leaseStatus(thread:string) {
    if (this.agents) throw Error("Use the configured agent worker")
    return this.db.query<Pick<Lease,"owner"|"expires">,[string,string,number]>(
      "SELECT owner,expires FROM board_lease WHERE scope=? AND thread=? AND expires>?").get(this.key,thread,this.clock())
  }

  claimReadyTask(thread:string,owner:string,ttl = leaseMs) {
    return this.lease(thread,owner,ttl)
  }

  renewLease(lease:Lease,ttl = leaseMs) {
    return this.lease(lease.thread,lease.owner,ttl,lease)
  }

  handoffTask(lease:Lease,next:string,ttl = leaseMs) {
    return this.lease(lease.thread,next,ttl,lease)
  }

  releaseLease({thread,owner,token}:Lease) {
    if (this.agents) throw Error("Use the configured agent worker")
    if (!this.db.run("DELETE FROM board_lease WHERE scope=? AND thread=? AND owner=? AND token=? AND expires>?",
      [this.key,thread,owner,token,this.clock()]).changes) throw Error("Task unavailable")
  }

  bindTurn(lease:Lease,authority:string,operation:string,newSession:()=>string) {
    return this.db.transaction(() => {
      const current = this.renewLease(lease)
      const key = [this.key,lease.thread,lease.owner,requireValue(authority)]
      const prior = this.db.query<{session:string},string[]>(`SELECT session FROM board_turn
        WHERE scope=? AND thread=? AND owner=? AND authority=? LIMIT 1`).get(...key)
      const session = prior?.session ?? requireValue(newSession())
      const row = this.db.query<{done:number},string[]>(`INSERT INTO board_turn
        (scope,thread,owner,authority,session,operation,token) VALUES(?,?,?,?,?,?,?)
        ON CONFLICT(scope,thread,owner,authority,operation) DO UPDATE SET token=excluded.token
        RETURNING done`).get(...key,session,requireValue(operation),current.token)!
      return {lease:current,session,done:row.done === 1}
    }).immediate()
  }

  completeTurn(lease:Lease,session:string,operation:string,publish:()=>void) {
    this.db.transaction(() => {
      this.releaseLease(lease)
      if (!this.db.run(`UPDATE board_turn SET done=1
        WHERE scope=? AND thread=? AND owner=? AND session=? AND operation=? AND token=? AND done=0`,
        [this.key,lease.thread,lease.owner,session,operation,lease.token]).changes) throw Error("Stale turn")
      publish()
    }).immediate()
  }

  tail({installation,revision,thread}:Watch) {
    if (thread !== undefined) this.root(thread)
    this.db.transaction(() => {
      const current = this.db.query<{revision:string;thread:string|null},string[]>(
        "SELECT revision,thread FROM board_watch WHERE scope=? AND installation=?").get(this.key,installation)
      if (current?.revision === revision && current.thread === (thread ?? null)) return
      this.unwatch(installation)
      this.db.run("INSERT INTO board_watch VALUES(?,?,?,?)",
        [this.key,requireValue(installation),requireValue(revision),thread ?? null])
    }).immediate()
  }

  unwatch(installation:string) {
    this.db.transaction(() => {
      this.db.run("DELETE FROM board_watch WHERE scope=? AND installation=?",[this.key,installation])
      this.db.run("DELETE FROM board_job WHERE scope=? AND installation=? AND done=0",[this.key,installation])
    }).immediate()
  }

  pending(message?:string) {
    return this.db.query<BoardJob,[string,number,string|null,string|null]>(`SELECT scope,installation,revision,message FROM board_job
      JOIN board_watch USING(scope,installation,revision)
      WHERE scope=? AND done=0 AND (expires IS NULL OR expires<=?) AND (? IS NULL OR message=?)
      ORDER BY expires,board_job.rowid LIMIT 100`).all(this.key,this.clock(),message ?? null,message ?? null)
  }

  async run(job:BoardJob,execute:(message:Message,key:string)=>Promise<()=>void>) {
    if (this.agents) throw Error("Use the configured agent worker")
    if (job.scope !== this.key) throw Error("Wrong job scope")
    const {installation,revision,message} = job
    const key = [this.key,installation,revision,message]
    const token = crypto.randomUUID(), now = this.clock()
    const active = `scope=? AND installation=? AND revision=? AND message=? AND done=0 AND EXISTS
      (SELECT 1 FROM board_watch w WHERE w.scope=board_job.scope AND w.installation=board_job.installation
        AND w.revision=board_job.revision)`
    const claimed = this.db.run(`UPDATE board_job SET token=?,expires=? WHERE ${active} AND (expires IS NULL OR expires<=?)`,
      [token,now+leaseMs,...key,now])
    if (!claimed.changes) return false
    try {
      const delivery = createHash("sha256").update(JSON.stringify(key)).digest("hex")
      const complete = await execute(this.message(message)!,delivery)
      this.db.transaction(() => {
        if (!this.db.run(`UPDATE board_job SET done=1 WHERE ${active} AND token=? AND expires>?`,
          [...key,token,this.clock()]).changes) throw Error("Stale watcher")
        complete()
      }).immediate()
      return true
    } catch (error) {
      this.db.run(`UPDATE board_job SET expires=?,token=NULL WHERE ${active} AND token=?`,
        [this.clock()+retryDelayMs,...key,token])
      throw error
    }
  }

  propose(installation:string,operation:string,thread:string,proposal:string,attribution:string) {
    if (this.agents) throw Error("Use the configured agent worker")
    this.root(thread)
    const row = this.db.query<{receipt:string},(string|number)[]>(`INSERT INTO board_proposal
      SELECT ?,?,?,?,?,?,? WHERE NOT EXISTS (
        SELECT 1 FROM board_lease WHERE scope=? AND thread=? AND owner<>? AND expires>?
      )
      ON CONFLICT(scope,installation,operation) DO UPDATE SET receipt=receipt
      WHERE thread=excluded.thread AND proposal=excluded.proposal AND attribution=excluded.attribution RETURNING receipt`)
      .get(this.key,installation,requireValue(operation),thread,requireValue(proposal),attribution,crypto.randomUUID(),
        this.key,thread,installation,this.clock())
    if (!row) throw Error("Proposal unavailable")
    return {decision:"proposal",confirmationRequired:true,thread,proposal,receipt:row.receipt} as const
  }

  private review(operation:string) {
    return this.db.query<Pending,string[]>(`SELECT dispatch,content,identity,receipt,approver
      FROM board_agent_review WHERE scope=? AND operation=?`).get(this.key,operation)
  }

  private readonly deliveries = new Map<string,Promise<void>>()

  async runAgent(job:BoardJob,authority:()=>{identity:string;mode:AgentMode},execute:AgentWorker) {
    const agents = this.agents
    if (!agents || job.scope !== this.key) throw Error("Wrong job scope")
    const {installation,revision,message} = job
    const event = this.message(message)
    if (!event) throw Error("Unavailable job message")
    const {author:_,...body} = event
    const {thread} = event
    const previous = this.deliveries.get(thread)
    const next = Promise.withResolvers<void>()
    this.deliveries.set(thread,next.promise)
    const key = [this.key,installation,revision,message]
    const defer = () => this.db.run(`UPDATE board_job SET expires=?
      WHERE scope=? AND installation=? AND revision=? AND message=? AND done=0`,[this.clock()+retryDelayMs,...key])
    try {
      await previous
      const active = this.db.query<{expires:number|null},string[]>(`SELECT expires FROM board_job
        JOIN board_watch USING(scope,installation,revision)
        WHERE scope=? AND installation=? AND revision=? AND message=? AND done=0`)
      const row = active.get(...key)
      if (!row || (row.expires !== null && row.expires > this.clock())) return false
      const {identity:start,mode} = authority()
      const current = () => {
        if (authority().identity !== start || !active.get(...key)) throw Error("Stale watcher")
      }
      const operation = createHash("sha256").update(JSON.stringify(key)).digest("hex")
      const receipt = await this.deliver(agents,{installation,revision},body,operation,start,current,execute)
      if (!receipt) {
        defer()
        return false
      }
      if (!isDeepStrictEqual(receipt.mode,mode)) throw Error("Changed agent attribution")
      return this.db.transaction(() => {
        current()
        const row = this.review(operation)
        if (!row || row.receipt || !isDeepStrictEqual(JSON.parse(row.dispatch),receipt.dispatch)) throw Error("Stale proposal")
        this.db.run("UPDATE board_agent_review SET receipt=? WHERE scope=? AND operation=?",
          [JSON.stringify(receipt),this.key,operation])
        this.db.run("UPDATE board_job SET done=1 WHERE scope=? AND installation=? AND revision=? AND message=?",key)
        return true
      }).immediate()
    } catch (error) {
      defer()
      throw error
    } finally {
      next.resolve()
      if (this.deliveries.get(thread) === next.promise) this.deliveries.delete(thread)
    }
  }

  private async deliver(agents:StudioAgentBridge,job:Watch,event:Omit<Message,"author">,operation:string,
    start:string,current:()=>void,execute:AgentWorker) {
    const {installation,revision} = job
    const task = {room_id:this.scope.room,thread_id:event.thread,agent_id:installation,revision:Number(revision)}
    if (String(task.revision) !== revision) throw Error("Invalid installation revision")
    const pending = this.review(operation)
    if (pending) {
      const dispatch:Dispatch = JSON.parse(pending.dispatch)
      if (pending.identity !== start || !isDeepStrictEqual(dispatch.task,task)) throw Error("Changed authority")
      try {
        return await agents.propose(dispatch,pending.content)
      } catch (error) {
        if (!(error instanceof AgentRefusal && error.status === 403)) throw error
        current()
        const {completed} = await agents.wake(task,operation)
        if (!completed) this.db.run(
          "DELETE FROM board_agent_review WHERE scope=? AND operation=? AND dispatch=? AND receipt IS NULL",
          [this.key,operation,pending.dispatch])
        throw error
      }
    }
    const {delivery,completed} = await agents.wake(task,operation)
    if (completed) throw Error("Missing local submission")
    current()
    return agents.withDelivery(task,delivery,leaseMs,async (dispatch,heartbeat) => {
      if (dispatch.fork_id !== null) throw Error("Unexpected agent fork")
      const renew = async () => {
        current()
        await heartbeat()
        current()
      }
      let content:string
      try {
        current()
        content = requireValue(await execute(event,operation,renew))
        current()
      } catch (error) {
        await agents.fail(dispatch,retryDelayMs).catch(()=>undefined)
        throw error
      }
      if (!this.db.run(`INSERT INTO board_agent_review(scope,operation,identity,dispatch,content)
        VALUES(?,?,?,?,?) ON CONFLICT(scope,operation) DO UPDATE SET dispatch=excluded.dispatch,content=excluded.content
        WHERE receipt IS NULL AND identity=excluded.identity AND
          json_extract(dispatch,'$.attempt') < json_extract(excluded.dispatch,'$.attempt')`,
        [this.key,operation,start,JSON.stringify(dispatch),content]).changes) throw Error("Stale proposal")
      return agents.propose(dispatch,content)
    })
  }

  agentProposal(operation:string) {
    const row = this.review(operation)
    if (!row?.receipt) throw Error("Proposal unavailable")
    const receipt:Receipt = JSON.parse(row.receipt)
    return {operation,receipt,content:row.content,approver:row.approver}
  }

  async approveAgent(operation:string,confirmedBy:string,identity:(installation:string)=>string) {
    const agents = this.agents, row = this.review(operation)
    if (!agents || !row?.receipt) throw Error("Proposal unavailable")
    const receipt:Receipt = JSON.parse(row.receipt)
    const {content} = row
    const {thread_id:thread,agent_id:agent} = receipt.dispatch.task
    const reviewer = requireValue(confirmedBy)
    const check = () => {
      if (identity(agent) !== row.identity || agents.reviewer(thread) !== reviewer) throw Error("Changed authority")
    }
    check()
    if (!isDeepStrictEqual(await agents.propose(receipt.dispatch,content),receipt)) throw Error("Changed receipt")
    return this.db.transaction(() => {
      check()
      if (!this.db.run(`UPDATE board_agent_review SET approver=?
        WHERE scope=? AND operation=? AND receipt=? AND (approver IS NULL OR approver=?)`,
        [reviewer,this.key,operation,row.receipt,reviewer]).changes) throw Error("Stale approval")
      return this.reply(thread,"agent-"+operation,content,agent)
    }).immediate()
  }

  sync(target:ExternalThread, update:{revision:number; text:string; state:string; review?:string; replyId?:string}) {
    const {connector,kind,externalId} = target
    const route = JSON.stringify([connector,kind,externalId].map(requireValue))
    const {revision,text,state,review,replyId} = update
    if (!Number.isSafeInteger(revision) || revision < 1 || !["channel","ticket","pr"].includes(kind))
      throw Error("Invalid external thread")
    return this.db.transaction(() => {
      const mapped = this.db.query<{thread:string;revision:number},string[]>(
        "SELECT thread,revision FROM board_external WHERE scope=? AND target=?").get(this.key,route)
      if (!mapped && replyId !== undefined) throw Error("Missing external root")
      const thread = mapped?.thread ?? crypto.randomUUID()
      if (!mapped) this.post(thread,text,connector)
      if (revision > (mapped?.revision ?? 0)) {
        this.db.run("INSERT OR REPLACE INTO board_external VALUES(?,?,?,?)",[this.key,thread,route,revision])
        this.db.run("UPDATE board_message SET state=?,review=? WHERE scope=? AND id=?",
          [requireValue(state),review === undefined ? null : requireValue(review),this.key,thread])
      }
      if (replyId !== undefined) this.reply(thread,JSON.stringify([thread,requireValue(replyId)]),text,connector)
      return this.root(thread)
    }).immediate()
  }

  async forward(id:string,gateway:SyncGateway) {
    const message = this.message(id)
    if (!message || message.thread === id) throw Error("Expected a mapped reply")
    const row = this.db.query<{target:string},string[]>(
      "SELECT target FROM board_external WHERE scope=? AND thread=?").get(this.key,message.thread)
    if (!row) throw Error("Missing mapping")
    const [connector,kind,externalId] = JSON.parse(row.target)
    if (message.author === connector) return
    await gateway.send({connector,kind,externalId},{id,text:message.text,author:message.author})
  }
}
