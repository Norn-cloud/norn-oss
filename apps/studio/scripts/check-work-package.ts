import assert from "node:assert/strict"
import { nativeCli } from "./native-cli.ts"
import { copyCatalog } from "./hosted-project.ts"
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { assertPackageFile, checkFiles, fileHash } from "./operations-files.ts"
import { appSources, checkPackProject, packIds } from "./work-sources.ts"
import { addPack, studioPacks } from "./studio-packs.ts"
import { checkPackPages } from "./studio-compile.ts"
import { blank } from "./studio-project.ts"
import { createFinancePolicyReader, installedFinance } from "./studio-finance.ts"
import { allowedEndpoints } from "./studio-permissions.ts"
import { load } from "./screen-admission.ts"
import { hostedDirectory } from "./operations-directory.ts"
import { nativeSurfaceIds, nativeSurfaces } from "../exact/studio-native-surfaces.ts"
import { encodePlan } from "./studio-ui-plan.ts"
import { checkStudioPackage, checkStudioSources, takeWaivers } from "./studio-ui-gates.ts"

const app=resolve(import.meta.dir,"..")
const {waivers,rest}=takeWaivers(import.meta.main ? process.argv.slice(2) : [])
assert.deepEqual(rest,[])
await checkStudioSources(app,waivers)
const scratch=mkdtempSync(join(tmpdir(),"work-package-check-"))
const dir=join(scratch,"definitions")
function write(name:string,contents:string|Buffer) {
  const path=join(scratch,name)
  mkdirSync(dirname(path),{recursive:true})
  writeFileSync(path,contents)
  return path
}

async function manifest(mode?:"service",origin="https://studio.example.com",extra:object={}) {
  const hashes: Record<string,string>={}
  for await (const name of new Bun.Glob("**/*").scan({cwd:scratch,onlyFiles:true})) {
    if (name!=="release.json") hashes[name]=await fileHash(join(scratch,name))
  }
  write("release.json",JSON.stringify({version:1,...(mode?{mode,origin,nativeCli:{path:"bin/norn",sha256:hashes["bin/norn"]}}:{}),
    platform:process.platform,arch:process.arch,interface:"a".repeat(64),
    pages:[{id:"cash-count",definition:"b".repeat(64),content:"c".repeat(64),receipt:"sha256:"+"d".repeat(64)}],hashes,...extra}))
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
  copyCatalog(app,scratch,nativeCli())
  assert.deepEqual(packIds(dir).toSorted(),["app-cash-count","app-leave","app-receivables"])
  write("definitions/studio-ui/norn.json","{}")
  write("bin/norn","native")
  chmodSync(join(scratch,"bin/norn"),0o755)
  write("work.js","")
  write("web/index.html","")
  write("web/routes.json",JSON.stringify({base:"/work/",origin:"https://studio.example.com"}))
  write("web/assets/geist-LICENSE.txt","")
  const evidence=nativeSurfaceIds.flatMap(id=>[...nativeSurfaces[id].evidence])
  write("web/app.plan",encodePlan(evidence))
  write("README.md","")
  write("WORK-HOST.md","")
  write("LICENSE","")
  write("NOTICE","")
  write("licenses/effect-LICENSE","")
  write("licenses/typescript-LICENSE.txt","")
  write("licenses/typescript-ThirdPartyNoticeText.txt","")
  await manifest()
  assert.equal((await checkFiles(scratch)).origin,"https://studio.example.com")
  const web=join(scratch,"web")
  checkStudioPackage(web)
  const overlay=write("web/overlay.css",".rail { color: #4133c4 }")
  assert.throws(()=>checkStudioPackage(web),/overlay\.css:1: #4133c4 is a raw colour/)
  checkStudioPackage(web,{allowUnverifiedUiTokens:true})
  rmSync(overlay)
  const raster=write("web/assets/rail.png","")
  assert.throws(()=>checkStudioPackage(web),/rail\.png is an undeclared raster image/)
  rmSync(raster)
  write("web/app.plan",encodePlan(evidence.filter(id=>id!=="graph-inspect")))
  assert.throws(()=>checkStudioPackage(web),/ontology \(Ontology graph\)/)
  checkStudioPackage(web,{allowOmittedStudioSurfaces:["ontology"]})
  write("web/app.plan",encodePlan(evidence))
  checkStudioPackage(web)
  const uiWaivers={allowUnverifiedUiTokens:true,allowOmittedStudioSurfaces:["ontology"]}
  await manifest(undefined,undefined,{uiWaivers})
  const waived=await checkFiles(scratch)
  assert.deepEqual("uiWaivers" in waived && waived.uiWaivers,uiWaivers)
  for (const invalid of [{allowOmittedStudioSurfaces:["unknown"]},{allowUnverifiedUiTokens:false},{unsafe:true}]) {
    await manifest(undefined,undefined,{uiWaivers:invalid})
    await assert.rejects(checkFiles(scratch),/Invalid Work release manifest/)
  }
  await manifest()
  assert.equal("uiWaivers" in await checkFiles(scratch),false)
  const ids=packIds(dir)
  const appProject={format:"norn-project/1" as const,name:"selected",sources:["packs/app-leave/src"]}
  const index={format:"norn-pack-lock/2",packs:{
    "app-leave":{target:"packs/app-leave",packKind:"source-v2"},
    "app-receivables":{target:"packs/app-receivables",packKind:"source-v2"},
    "app-cash-count":{target:"packs/app-cash-count"},
    "ui":{target:"packs/ui",packKind:"source-v2"},
  }}
  assert.deepEqual(appSources(appProject,index).sources,["packs/app-leave/src","packs/app-receivables/src"])
  assert.deepEqual(appSources({...appProject,basePacks:["packs/app-receivables"]},index).sources,appProject.sources)
  assert.throws(()=>appSources(appProject,{...index,format:"unknown"}))
  assert.throws(()=>appSources(appProject,{...index,packs:{"app-leave":{target:"../elsewhere",packKind:"source-v2"}}}))
  assert.throws(()=>appSources({...appProject,sources:[]}))
  for (const id of ids) checkPackProject(dir,id)
  const packs=studioPacks(dir)
  const empty=blank()
  for (const pack of packs) addPack(empty,pack)
  assert.equal(empty.assignments.length,0)
  const pages = [{id:"receivables",source:"receivables.Receivable"},{id:"cash-count",source:"treasury.CashAccount"},
    {id:"time-off",source:"company_leave.Record"},{id:"leave-decisions",source:"company_leave.Record"}]
  checkPackPages(dir,empty,pages)
  assert.throws(()=>checkPackPages(dir,empty,pages.slice(0,3)),/leave-decisions/)
  assert.throws(()=>checkPackPages(dir,empty,[...pages,pages[0]!]),/Duplicate/)
  assert.throws(()=>checkPackPages(dir,empty,[...pages,{id:"extra",source:"company_leave.Record"}]),/Unexpected/)
  assert.throws(()=>checkPackPages(dir,empty,[{id:"receivables",source:"receivables"},...pages.slice(1)]),/receivables/)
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
  const extra=write("packs/report-reconciliation/README.md","")
  await manifest()
  await assert.rejects(checkFiles(scratch),/Unexpected package path/)
  rmSync(dirname(extra),{recursive:true})
  await manifest()
  await checkFiles(scratch)
  rmSync(join(scratch,"web"),{recursive:true,force:true})
  await manifest("service")
  const service=await checkFiles(scratch)
  assert.equal(service.mode,"service")
  assert.equal(service.origin,"https://studio.example.com")
  write("web/index.html","")
  await manifest("service")
  await assert.rejects(checkFiles(scratch),/Invalid API service release metadata/)
  rmSync(join(scratch,"web"),{recursive:true,force:true})
  await manifest("service","https://studio.example.com/")
  await assert.rejects(checkFiles(scratch),/Invalid Work release manifest/)
  write("web/index.html","")
  const routes={routes:[{name:"operations",pattern:"/",render:"client",notfound:false}],files:{"app.js":"app-34567890.js"}}
  write("web/routes.json",JSON.stringify(routes))
  await manifest()
  const sample=await checkFiles(scratch)
  assert.equal(sample.mode,"web")
  assert.equal(sample.origin,null)
  for (const mount of [{base:"/work/"},{origin:"https://studio.example.com"},{base:"/work/",origin:"http://studio.example.com"},
      {base:"/admin/",origin:"https://studio.example.com"},{base:"/work/",origin:"https://studio.example.com/app"}]) {
    write("web/routes.json",JSON.stringify({...routes,...mount}))
    await manifest()
    await assert.rejects(checkFiles(scratch))
  }
  write("web/routes.json",JSON.stringify({...routes,base:"/work/",origin:"https://studio.example.com"}))
  await manifest()
  assert.equal((await checkFiles(scratch)).origin,"https://studio.example.com")
  console.log("App source, projection and release file checks passed")
} finally { rmSync(scratch,{recursive:true,force:true}) }
