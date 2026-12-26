import { Database } from "bun:sqlite"
import { createHash } from "node:crypto"
import { isDeepStrictEqual } from "node:util"
import { identifier, PinnedArtifact, resourceKey, snapshotLimit, type Pin, type Projection } from "../exact/studio-pinned-artifact.ts"

type Metadata = Pick<Pin,"orgId"|"environmentId"> & {
  actorKey:string; resourceKey:string; sessionSeq:number; revision:number; sealedAtMs:number
}
type Snapshot = ReturnType<PinnedArtifact["snapshot"]>
type Publish = { operation:string; expectedRevision:number; sessionSeq:number; projection:Projection }
type Draft = { seq:number; bytes:Uint8Array }
type Commit = { revision:number; request:string; seal:string; digest:string }
type Permission = "read"|"edit"|"publish"
type Grant = (actor:string,pin:Pin,permission:Permission)=>boolean

function u64(n:number|string) {
  const b = Buffer.alloc(8)
  b.writeBigUInt64LE(BigInt(n))
  return b
}

function framed(text:string) {
  return Buffer.concat([u64(Buffer.byteLength(text)),Buffer.from(text)])
}

function digest(domain:string, ...parts:(Uint8Array|string)[]) {
  const h = createHash("sha256").update("norn.crdt."+domain+"/v1\n")
  for (const part of parts) h.update(part)
  return h.digest("hex")
}

export function loroFrontier(vector:Snapshot["vector"]) {
  const peers = [...vector].sort(([a],[b])=>BigInt(a)<BigInt(b) ? -1 : 1)
  const entries = peers.map(([peer,n])=>JSON.stringify(peer)+":"+n).join(",")
  const wire = Buffer.from('NLR1{"version":1,"frontier":{'+entries+'}}')
  if (wire.length>256*1024) throw Error("Pin vector limit exceeded")
  return {wire,peers}
}

function seal({state,bytes,vector}:Snapshot, metadata:Metadata) {
  if (bytes.length>snapshotLimit) throw Error("Pin snapshot limit exceeded")
  const {wire,peers} = loroFrontier(vector)
  const contentDigest = digest("canonical",JSON.stringify(state))
  const textDigest = digest("text",...Object.entries(state).flatMap(([k,v])=>typeof v==="string" ? [framed(k),framed(v)] : []))
  const snapshotBytesDigest = digest("snapshot",bytes)
  const frontierDigest = digest("frontier",wire)
  const {actorKey,orgId,environmentId,resourceKey,sessionSeq,revision,sealedAtMs} = metadata
  const driver = "loro-wire"
  const sealDigest = "sha256:"+digest("frontier_seal",
    ...[driver,actorKey,orgId,environmentId,resourceKey].map(framed),
    u64(sessionSeq),u64(revision),u64(sealedAtMs),Buffer.of(0),
    ...[contentDigest,snapshotBytesDigest,textDigest,frontierDigest].map(framed),
    u64(peers.length),...peers.flatMap(([id,n])=>[u64(id),u64(n)]),u64(bytes.length))
  const source_version = "crdt-frontier/v1:"+frontierDigest.slice(0,16)+":seq="+sessionSeq+":rev="+revision
  return {schema:"norn.crdt.frontier_seal/v1",driver,sealDigest,contentDigest,snapshotBytesDigest,textDigest,
    frontierDigest,frontierB64:wire.toString("base64url"),versionVector:Object.fromEntries(peers),
    snapshotBytesLen:bytes.length,metadata,projectedState:state,
    evidence:{issuer:actorKey,source_version,digest:sealDigest,accepted_at:sealedAtMs}}
}

export function openPinnedArtifacts(path:string, permits:Grant) {
  const db = new Database(path,{create:true,strict:true})
  db.exec(`PRAGMA foreign_keys=ON;
    CREATE TABLE IF NOT EXISTS pin_draft(resource TEXT PRIMARY KEY,seq INTEGER NOT NULL,bytes BLOB NOT NULL);
    CREATE TABLE IF NOT EXISTS pin_blob(digest TEXT PRIMARY KEY,bytes BLOB NOT NULL);
    CREATE TABLE IF NOT EXISTS pin_commit(resource TEXT,revision INTEGER,operation TEXT,request TEXT NOT NULL,
      seal TEXT NOT NULL,digest TEXT NOT NULL REFERENCES pin_blob(digest),PRIMARY KEY(resource,revision),UNIQUE(resource,operation))`)
  const draft = db.query<Draft,[string]>("SELECT seq,bytes FROM pin_draft WHERE resource=?")
  const latest = db.query<Commit,[string]>("SELECT * FROM pin_commit WHERE resource=? ORDER BY revision DESC LIMIT 1")
  const prior = db.query<Commit,[string,string]>("SELECT * FROM pin_commit WHERE resource=? AND operation=?")
  const blob = db.query<{bytes:Uint8Array},[string]>("SELECT bytes FROM pin_blob WHERE digest=?")
  const listeners = new Map<string,Set<()=>void>>()
  function collect() {
    return db.run("DELETE FROM pin_blob WHERE NOT EXISTS (SELECT 1 FROM pin_commit WHERE pin_commit.digest=pin_blob.digest)").changes
  }
  collect()

  function connect(actor:string, target:Pin) {
    const pin = Object.freeze({...target})
    const key = resourceKey(pin)
    function requireAccess(permission:Permission) {
      if (!actor.trim() || !permits(actor,pin,permission)) throw Error("Pin unavailable")
    }
    function sync() {
      requireAccess("edit")
      const row = draft.get(key)
      return {sessionSeq:row?.seq ?? 0,revision:latest.get(key)?.revision ?? 0,bytes:row?.bytes ?? null}
    }
    function update(updates:readonly Uint8Array[]) {
      const result = db.transaction(()=>{
        const current = sync()
        if (!updates.length) throw Error("Missing update")
        const doc = new PinnedArtifact(pin,current.bytes ? [current.bytes] : [])
        const before = doc.snapshot().vector
        const projection = doc.merge(updates)
        const {vector,bytes} = doc.snapshot()
        loroFrontier(vector)
        if (isDeepStrictEqual(before,vector)) return {...current,projection,changed:false}
        const sessionSeq = current.sessionSeq+1
        db.run("INSERT OR REPLACE INTO pin_draft VALUES(?,?,?)",[key,sessionSeq,bytes])
        return {revision:current.revision,sessionSeq,bytes,projection,changed:true}
      }).immediate()
      if (result.changed) for (const notify of [...listeners.get(key) ?? []]) notify()
      return result
    }
    function subscribe(receive:(state:ReturnType<typeof sync>)=>void) {
      requireAccess("edit")
      const events = listeners.get(key) ?? new Set()
      listeners.set(key,events)
      const stop = ()=>{
        events.delete(notify)
        if (!events.size) listeners.delete(key)
      }
      const notify = ()=>{
        try { receive(sync()) } catch { stop() }
      }
      events.add(notify)
      return stop
    }
    function read(row:Commit) {
      const stored = blob.get(row.digest)
      if (!stored || digest("snapshot",stored.bytes)!==row.digest) throw Error("Missing pin snapshot")
      const saved = JSON.parse(row.seal) as ReturnType<typeof seal>
      const snapshot = new PinnedArtifact(pin,[stored.bytes]).snapshot()
      const checked = seal({...snapshot,bytes:stored.bytes},saved.metadata)
      if (saved.metadata.resourceKey!==key || saved.metadata.revision!==row.revision ||
          !isDeepStrictEqual(saved,checked)) throw Error("Invalid pin seal")
      return checked
    }
    function publish({operation,expectedRevision,sessionSeq,projection}:Publish) {
      requireAccess("publish")
      if (!identifier(operation) || !Number.isSafeInteger(expectedRevision) || expectedRevision<0 ||
          !Number.isSafeInteger(sessionSeq) || sessionSeq<1) throw Error("Invalid publication")
      const request = JSON.stringify([actor,expectedRevision,sessionSeq])
      function replay(row:Commit) {
        const saved = read(row)
        if (row.request!==request || !isDeepStrictEqual(saved.projectedState,projection)) throw Error("Operation key reused")
        return saved
      }
      const cached = prior.get(key,operation)
      if (cached) return replay(cached)
      const row = draft.get(key)
      if (!row || row.seq!==sessionSeq) throw Error("Pin draft moved")
      const snapshot = new PinnedArtifact(pin,[row.bytes]).snapshot()
      if (!isDeepStrictEqual(snapshot.state,projection)) throw Error("Pin projection mismatch")
      const revision = expectedRevision+1
      const result = seal({...snapshot,bytes:row.bytes},{actorKey:actor,orgId:pin.orgId,environmentId:pin.environmentId,
        resourceKey:key,sessionSeq,revision,sealedAtMs:Date.now()})
      const stage = ()=>db.run("INSERT OR IGNORE INTO pin_blob VALUES(?,?)",[result.snapshotBytesDigest,row.bytes])
      stage()
      return db.transaction(()=>{
        requireAccess("publish")
        const duplicate = prior.get(key,operation)
        if (duplicate) return replay(duplicate)
        if ((latest.get(key)?.revision ?? 0)!==expectedRevision) throw Error("Pin revision conflict")
        if (draft.get(key)?.seq!==sessionSeq) throw Error("Pin draft moved")
        stage()
        db.run("INSERT INTO pin_commit VALUES(?,?,?,?,?,?)",
          [key,revision,operation,request,JSON.stringify(result),result.snapshotBytesDigest])
        return result
      }).immediate()
    }
    function published() {
      requireAccess("read")
      const row = latest.get(key)
      return row ? read(row) : null
    }
    return {sync,update,subscribe,publish,published}
  }
  return {connect,collect,close(){ listeners.clear(); db.close() }}
}
