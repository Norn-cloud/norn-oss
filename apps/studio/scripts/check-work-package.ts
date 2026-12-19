import assert from "node:assert/strict"
import { chmodSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { assertPackageFile, checkFiles, fileHash } from "./operations-files.ts"
import { checkPackProject, packIds } from "./work-sources.ts"
import { addPack, studioPacks } from "./studio-packs.ts"
import { blank } from "./studio-project.ts"
import { createFinancePolicyReader, installedFinance } from "./studio-finance.ts"
import { allowedEndpoints } from "./studio-permissions.ts"
import { load } from "./screen-admission.ts"
import { hostedDirectory } from "./operations-directory.ts"

const app=resolve(import.meta.dir,"..")
const scratch=mkdtempSync(join(tmpdir(),"work-package-check-"))
const dir=join(scratch,"definitions")
function write(name:string,contents:string) {
  const path=join(scratch,name)
  mkdirSync(dirname(path),{recursive:true})
  writeFileSync(path,contents)
  return path
}

async function manifest() {
  const hashes: Record<string,string>={}
  for await (const name of new Bun.Glob("**/*").scan({cwd:scratch,onlyFiles:true})) {
    if (name!=="release.json") hashes[name]=await fileHash(join(scratch,name))
  }
  write("release.json",JSON.stringify({version:1,platform:process.platform,arch:process.arch,hashes,pages:[]}))
}

try {
  const staff=["alex"]
  const studio={members:staff,authors:staff,publishers:staff,managers:staff}
  const person={id:"alex",name:"Alex"}
  const company={id:"company",name:"Company",environmentId:"dev",practice:false,studio}
  const directory=hostedDirectory({users:[person],workspaces:[company]})
  assert.deepEqual(directory.users,[{...person,workspaceRoles:{}}])
  assert.deepEqual(directory.workspaces[0]?.sourcePaths,{})
  assert.deepEqual(hostedDirectory({users:[{...person,workspaceRoles:{}}],workspaces:[{...company,apps:[]}]}),directory)
  assert.throws(()=>hostedDirectory({users:[{...person,workspaceRoles:{company:["cashier"]}}],workspaces:[company]}))
  assert.throws(()=>hostedDirectory({users:[person],workspaces:[{...company,apps:["cash-count"]}]}))
  assert.throws(()=>hostedDirectory({users:[person],workspaces:[{...company,studio:{...studio,authors:["unknown"]}}]}))
  cpSync(join(app,"norn.json"),join(scratch,"norn.json"))
  cpSync(join(app,"packs"),join(scratch,"packs"),{recursive:true})
  write("definitions/studio-ui/norn.json","{}")
  write("bin/norn","native")
  write("work.js","")
  write("web/index.html","")
  write("web/routes.json",JSON.stringify({base:"/work/",origin:"https://studio.example.com"}))
  write("web/assets/geist-LICENSE.txt","")
  write("web/app.plan","")
  await manifest()
  assert.equal((await checkFiles(scratch)).origin,"https://studio.example.com")
  const ids=packIds(dir)
  for (const id of ids) checkPackProject(dir,id)
  const packs=studioPacks(dir)
  const empty=blank()
  for (const pack of packs) addPack(empty,pack)
  assert.equal(empty.assignments.length,0)
  assert.throws(()=>addPack(empty,packs[0]!),/already exists/)
  const cash=blank()
  addPack(cash,packs.find(pack=>pack.id==="app-cash-count")!)
  const draft=createFinancePolicyReader(dir)
  const published=installedFinance(cash,load(dir,"cash-desk").artifacts)
  const role=cash.objects[0]!.bindings.supervisor!
  const endpoint="/v2/actions/treasury.register_account"
  const policyFile="packs/app-cash-count/src/cash-desk.norn.ts"
  const initial=readFileSync(join(scratch,policyFile),"utf8")
  const reduced=initial.replace("supervisor: [registerAccount, ","supervisor: [")
  assert.notEqual(initial,reduced)
  assert(allowedEndpoints(cash,[role],draft)(endpoint))
  write(policyFile,reduced)
  assert(!allowedEndpoints(cash,[role],draft)(endpoint))
  assert(allowedEndpoints(cash,[role],published)(endpoint))
  assert(!allowedEndpoints(cash,["cashier"],published)(endpoint))
  write(policyFile,initial)
  assert(allowedEndpoints(cash,[role],draft)(endpoint))
  const leave="packs/app-leave/"
  const projection=leave+"studio.json"
  const original=readFileSync(join(scratch,projection),"utf8")
  const example=JSON.parse(original)
  write(projection,JSON.stringify({...example,assignments:[{user:"sam",duty:"company_leave_editor"}]}))
  assert.throws(()=>studioPacks(dir))
  example.object.bindings.editor="company_leave_reviewer"
  write(projection,JSON.stringify(example))
  assert.throws(()=>studioPacks(dir),/company can bind/)
  rmSync(join(scratch,projection))
  assert.throws(()=>checkPackProject(dir,"app-leave"),/Studio projection/)
  write(projection,original)
  for (const [file,body] of [["start.sh",""],["page.contract",""],["src/other.norn.ts","#!/bin/sh"]] as const) {
    const path=write(leave+file,body)
    assert.throws(()=>checkPackProject(dir,"app-leave"))
    rmSync(path)
  }
  const link=join(scratch,leave,"src/linked.norn.ts")
  symlinkSync("leave.norn.ts",link)
  assert.throws(()=>checkPackProject(dir,"app-leave"))
  rmSync(link)
  const source=join(scratch,leave,"src/leave.norn.ts")
  chmodSync(source,0o755)
  assert.throws(()=>checkPackProject(dir,"app-leave"))
  chmodSync(source,0o644)
  assert.throws(()=>assertPackageFile(scratch,"../outside"))
  for (const [file,contents,mode] of [
    ["start.sh","",0o644],["web/start.ps1","",0o644],["web/renamed.js","#!/usr/bin/env bash",0o644],
    ["web/program.js","",0o755],["web/start.cmd","",0o644],["run","",0o644],
  ] as const) {
    const path=write(file,contents)
    chmodSync(path,mode)
    await manifest()
    await assert.rejects(checkFiles(scratch),/Unexpected/)
    rmSync(path)
  }
  await manifest()
  await checkFiles(scratch)
  console.log("App source, projection and release file checks passed")
} finally { rmSync(scratch,{recursive:true,force:true}) }
