import assert from "node:assert/strict"
import { Database } from "bun:sqlite"
import { chmodSync, mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { adapters } from "../exact/operations.ts"
import { decodeBlueprint } from "../exact/studio-schema.ts"
import { openReleases } from "./operations-release.ts"
import { makeDesign, type Editor, type Person } from "./studio-project.ts"
import { readBlueprint } from "./studio-ontology.ts"
import { compileProject, type Target } from "./studio-compile.ts"
import { hash } from "./screen-admission.ts"
import { openStudioStore } from "./studio-store.ts"

const people:Person[]=[{id:"sam",name:"Sam"},{id:"kim",name:"Kim"}]
const target:Target={id:"company",environmentId:"local"}
const editor:Editor={id:"sam",publish:true,assign:true}
const dir=join(import.meta.dir,"../exact")

function legacyBlueprint() {
  const record=makeDesign("records","Leave requests","People","leave-requests")
  const finance=makeDesign("receivables","Receivables","Finance","")
  const previous = ({source:_,name:_name,bindings:_bindings,nativeLabel:_nativeLabel,...projection}:typeof record) => ({
    ...projection,model:{...projection.model,steps:projection.model.steps.map((step,index)=>({...step,after:index===1?"record":"queue"}))},
  })
  const oldRecord={...previous(record),history:true,titleField:"name",destinations:{}}
  const oldFinance=previous(finance)
  return {
    apps:[oldRecord,oldFinance],
    assignments:[
      {app:oldRecord.id,user:"sam",role:"editor"},
      {app:oldRecord.id,user:"kim",role:"reviewer"},
      {app:oldFinance.id,user:"sam",role:"collector"},
    ],
    groups:[{key:"review_team",label:"Review team",members:["kim"],duties:[{app:oldRecord.id,role:"reviewer"}]}],
  }
}

function release(revision:number,blueprint:unknown,pages:unknown[],nativeVersion:number,receipt:string) {
  const digest=hash([blueprint,pages])
  const value={revision,author:"alex",at:"2026-01-01T00:00:00.000Z",nativeVersion,receipt,digest,blueprint,pages}
  return {value,content:JSON.stringify(value),digest:hash(value)}
}

function checkStoredPages(home:string) {
  const open=()=>openReleases(home,dir,adapters)
  const initial=open()
  const original=initial.snapshot()
  initial.close()
  const db=new Database(join(home,"operations-releases.sqlite"))
  const row=db.query<{pages_json:string},[]>("SELECT pages_json FROM operations_release WHERE revision=1").get()!
  const set=JSON.parse(row.pages_json)
  const page=set.receivables.page
  set.receivables.page=Object.fromEntries(Object.entries(page).reverse())
  set.receivables.page.bindings=page.bindings.map((binding:object)=>Object.fromEntries(Object.entries(binding).reverse()))
  const digest=hash(set)
  assert.notEqual(digest,original.hash)
  const update="UPDATE operations_release SET pages_json=?,generation_hash=? WHERE revision=1"
  db.query(update).run(JSON.stringify(set),digest)
  db.close()
  const reopened=open()
  try {
    assert.deepEqual(reopened.snapshot(),{...original,hash:digest})
    const source=set.receivables.source
    assert.deepEqual(reopened.preview("receivables",source).changes,[])
  } finally {reopened.close()}
  set.receivables.page.bindings[0].roles=["unrelated"]
  const changed=new Database(join(home,"operations-releases.sqlite"))
  changed.query(update).run(JSON.stringify(set),digest)
  changed.close()
  assert.throws(open,/generation hash mismatch/)
  const mismatched=new Database(join(home,"operations-releases.sqlite"))
  mismatched.query(update).run(JSON.stringify(set),hash(set))
  mismatched.close()
  assert.throws(open,/dependencies changed/)
}

export async function checkStudioMigration() {
  const home=mkdtempSync(join(tmpdir(),"studio-migration-"))
  chmodSync(home,0o700)
  let store:ReturnType<typeof openStudioStore>|undefined
  try {
    checkStoredPages(home)
    const old=legacyBlueprint()
    const upgraded=readBlueprint(old)
    assert.deepEqual(upgraded.objects.map(object=>object.source),["app_leave_requests","receivables"])
    assert.equal(upgraded.objects[0]?.nativeLabel,"name")
    assert.equal(upgraded.objects[1]?.model.initial,"")
    assert.equal(upgraded.assignments.find(item=>item.user==="sam"&&item.duty==="app_leave_requests_editor")?.duty,"app_leave_requests_editor")
    assert.deepEqual(upgraded.groups?.[0]?.duties,["app_leave_requests_reviewer"])

    const compiled=compileProject(dir,target,upgraded,people)
    const approval=compiled.pages.find(page=>page.id==="leave-requests")?.bindings.find(binding=>binding.action==="app_leave_requests.approve")
    assert.equal(approval?.after,"record","legacy app-level destination survives native page recompilation")
    assert.match(compiled.artifacts,/app_leave_requests/)
    assert.match(compiled.artifacts,/name/)

    const previous=release(1,old,compiled.pages,1,"0".repeat(64))
    const pending=release(2,old,compiled.pages,2,compiled.receipt)
    const db=new Database(join(home,"studio.sqlite"),{create:true})
    db.exec("CREATE TABLE release (revision INTEGER PRIMARY KEY, content TEXT NOT NULL, digest TEXT NOT NULL, active INTEGER NOT NULL CHECK (active IN (0,1))); CREATE TABLE draft (actor TEXT PRIMARY KEY, base INTEGER NOT NULL, stamp TEXT NOT NULL, content TEXT NOT NULL)")
    db.query("INSERT INTO release VALUES (?,?,?,1)").run(1,previous.content,previous.digest)
    db.query("INSERT INTO release VALUES (?,?,?,0)").run(2,pending.content,pending.digest)
    const oldDraft=structuredClone(old)
    oldDraft.apps[0]!.title="Draft Leave requests"
    db.query("INSERT INTO draft VALUES (?,?,?,?)").run("sam",1,"legacy-draft",JSON.stringify(oldDraft))
    const removed={apps:old.apps.slice(1),assignments:old.assignments.filter(g=>g.app!==old.apps[0]!.id),groups:[]}
    db.query("INSERT INTO draft VALUES (?,?,?,?)").run("kim",1,"legacy-removal",JSON.stringify(removed))
    db.close()

    const catalog=async()=>({version:2,receiptSha256:compiled.receipt,artifacts:JSON.parse(compiled.artifacts)})
    store=openStudioStore(home,dir,target,people,catalog)
    assert.equal(store.active().revision,1,"opening legacy active state does not rewrite it")
    const untouched=new Database(join(home,"studio.sqlite"),{readonly:true})
    const bytesBefore=untouched.query<{revision:number;content:string},[]>("SELECT revision,content FROM release ORDER BY revision").all()
    untouched.close()
    const migrated=store.draft("sam").project
    assert.deepEqual(migrated.objects.map(object=>object.source),["app_leave_requests","receivables"])
    assert.equal(migrated.apps[0]?.destinations["app_leave_requests.approve"],"record")
    assert.equal(store.history("1")[0]?.titles[0],"Leave requests")
    await store.recover()
    assert.equal(store.active().revision,2,"matching pending native receipt is promoted during restart recovery")
    assert.equal(store.history("2")[0]?.titles[0],"Leave requests")
    const deletion=store.draft("kim")
    assert.equal(deletion.project.apps.length,1)
    assert.deepEqual(deletion.project.objects.find(object=>object.source==="app_leave_requests"),upgraded.objects[0])
    assert.equal(deletion.project.assignments.length,1,"legacy revocations stay revoked")
    const retained=store.rebase({...editor,id:"kim"},deletion.stamp)
    assert.deepEqual(retained.project.objects,upgraded.objects)
    assert.equal(retained.project.apps.length,1)
    const activeStore=store
    assert.throws(()=>activeStore.save({...editor,id:"kim"},retained.stamp,readBlueprint(removed)),/Keep the published company object/)
    const saved=store.draft("sam")
    assert.equal(saved.project.apps[0]?.title,"Draft Leave requests")
    store.rebase(editor,saved.stamp)
    const rawDraft=new Database(join(home,"studio.sqlite"),{readonly:true})
    const stored=JSON.parse(rawDraft.query<{content:string},[string]>("SELECT content FROM draft WHERE actor=?").get("sam")?.content ?? "null")
    rawDraft.close()
    assert.deepEqual(decodeBlueprint(stored).apps[0]?.title,"Draft Leave requests","rebasing a migrated draft writes the current canonical contract")
    const afterMigration=new Database(join(home,"studio.sqlite"),{readonly:true})
    assert.deepEqual(afterMigration.query<{revision:number;content:string},[]>("SELECT revision,content FROM release ORDER BY revision").all(),bytesBefore,
      "reading, recovering and rebasing legacy state never rewrite saved release bytes")
    afterMigration.close()
    store.close()
    store=undefined

    const tampered=new Database(join(home,"studio.sqlite"))
    tampered.query("UPDATE release SET content=? WHERE revision=2").run(pending.content.replace("Leave requests","Tampered requests"))
    tampered.close()
    assert.throws(()=>openStudioStore(home,dir,target,people,catalog),/changed on disk/)
    console.log("Studio migration checks passed for legacy objects, duties, destinations, stored pages, receipts, pending recovery and tamper detection.")
  } finally {
    store?.close()
    rmSync(home,{recursive:true,force:true})
  }
}

if(import.meta.main) await checkStudioMigration()
