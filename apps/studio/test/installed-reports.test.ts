import { expect, test } from "bun:test"
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { copyCatalog } from "../scripts/hosted-project.ts"
import { installedReports } from "../scripts/installed-reports.ts"
import { nativeCli } from "../scripts/native-cli.ts"
import { runOperationsHost } from "../scripts/operations-host.ts"
import { packIds, viewPackIds } from "../scripts/work-sources.ts"

const project={format:"norn-project/1",name:"example",foundation:true,strictAnchoring:true,
  sources:["packs/business-orders/src"],scope:{orgId:"company",environmentId:"dev"}}
const page={id:"orders",source:"purchasing.Order",file:"orders",screen:"overview"}
const manifest={format:"norn-studio-views/1",pages:[page]}
const screen='import { Norn } from "@norn/authoring/v2"\n'+
  'import { UI } from "@norn/exact-studio/screens"\n'+
  'import { Order, balances } from "../src/orders.ts"\n'+
  'export default Norn.page({ id:"orders", title:"Order totals", source:Order, accent:"indigo",'+
  'view:[UI.metrics(balances,{columns:["orders","received","total"]})] })'
const json=(file:string,value:unknown)=>writeFileSync(file,JSON.stringify(value))

function fixture(root:string) {
  const app=resolve(import.meta.dir,"..")
  const dir=join(root,"project")
  const pack=join(dir,"packs/business-orders")
  mkdirSync(join(pack,"src"),{recursive:true})
  mkdirSync(join(pack,"exact"))
  json(join(dir,"norn.json"),project)
  json(join(pack,"norn.json"),{...project,name:"business-orders",sources:["src"]})
  json(join(pack,"studio.json"),manifest)
  copyFileSync(join(app,"exact/purchasing.norn.ts"),join(pack,"src/orders.ts"))
  writeFileSync(join(pack,"exact/overview.screen.ts"),screen)
  const snapshot=join(root,"snapshot")
  mkdirSync(snapshot)
  copyCatalog(dir,snapshot,nativeCli())
  const definitions=join(snapshot,"definitions")
  cpSync(resolve(app,"../../packs/studio-ui"),join(definitions,"studio-ui"),{recursive:true})
  return {dir,pack,definitions,source:join(snapshot,"packs/business-orders/src/orders.ts")}
}

test("a report-only selection follows the project and source lock without treating it as a write adapter",()=>{
  const root=mkdtempSync(join(tmpdir(),"studio-view-selection-"))
  try {
    const {dir,pack,definitions}=fixture(root)
    expect(packIds(definitions)).toEqual([])
    expect(viewPackIds(definitions)).toEqual(["business-orders"])
    expect(installedReports(definitions)).toBeFunction()
    const original=join(dir,"definitions")
    json(join(dir,"norn.json"),{...project,sources:[]})
    expect(viewPackIds(original)).toEqual([])
    json(join(dir,"norn-packs.lock.json"),{format:"norn-pack-lock/2",packs:{
      "business-orders":{target:"packs/business-orders",packKind:"source-v2"},
    }})
    expect(viewPackIds(original)).toEqual(["business-orders"])
    json(join(dir,"norn.json"),{...project,sources:[],basePacks:["packs/business-orders/src"]})
    expect(viewPackIds(original)).toEqual([])
    json(join(dir,"norn.json"),project)
    for (const bad of [{...page,screen:"../overview"},{...page,file:"../orders"},{...page,roles:["buyer"]}]) {
      json(join(pack,"studio.json"),{...manifest,pages:[bad]})
      expect(()=>installedReports(original)).toThrow()
    }
    json(join(pack,"studio.json"),{...manifest,pages:[page,page]})
    expect(()=>installedReports(original)).toThrow()
    json(join(pack,"studio.json"),manifest)
    copyFileSync(join(pack,"src/orders.ts"),join(pack,"src/orders.norn.ts"))
    expect(()=>installedReports(original)).toThrow(/one typed module/)
  } finally { rmSync(root,{recursive:true,force:true}) }
},15000)

async function actor(base:string,user:string) {
  const headers={origin:base,"sec-fetch-site":"same-origin","content-type":"application/json"}
  const login=await fetch(base+"/api/demo/actors/"+user,{method:"POST",headers,body:"{}"})
  expect(login.status).toBe(200)
  const cookie=login.headers.get("set-cookie")!.split(";")[0]!
  const profile=()=>fetch(base+"/api/me",{headers:{cookie}})
  const session=await (await profile()).json()
  const active=await fetch(base+"/api/workspaces/company/activate",{
    method:"POST",headers:{...headers,cookie,"x-norn-session":session.sessionPin},body:"{}",
  })
  expect(active.status).toBe(200)
  const response=await profile()
  expect(response.status).toBe(200)
  const me=await response.json()
  const request=(endpoint:string,value?:unknown,org="company")=>fetch(
    base+"/api/host/"+endpoint+"?orgId="+org+"&environmentId=dev",{
      headers:{...headers,cookie,"x-norn-session":me.sessionPin,"x-norn-revision":me.revision},
      ...(value===undefined ? {} : {method:"POST",body:JSON.stringify(value)}),
    })
  return {me,request}
}

test("a signed report page opens only installed widgets under existing roles through cold restart",async()=>{
  const root=mkdtempSync(join(tmpdir(),"studio-read-reports-"))
  try {
    const {definitions,source}=fixture(root)
    const assets=join(root,"assets")
    mkdirSync(assets)
    const options={
      home:join(root,"data"),assets,definitions,port:0,revision:()=>"published",
      identity:{kind:"sample" as const},
      users:[{id:"sam",name:"Sam",workspaceRoles:{company:["buyer"]}},
        {id:"kim",name:"Kim",workspaceRoles:{company:["reviewer"]}}],
      workspaces:[{id:"company",name:"Reports",practice:true,environmentId:"dev",sourcePaths:{purchasing:source}}],
    }
    const report="v1/views/purchasing.balances"
    const action={ids:{order:"sample-1"},
      input:{id:"sample-1",customer:"Client",placed:"2026-10-12",reported:5,reference:"sample",amount:40,received:10},
      idempotencyKey:"report-order"}
    let receipt,definition
    for(const run of ["first","restart"]) {
      const host=await runOperationsHost(options)
      try {
        const {me,request}=await actor(host.url,"sam")
        expect(me.operationPages).toEqual([])
        expect(me.viewPages).toEqual([{id:"orders",title:"Order totals",source:"purchasing.Order",accent:"indigo",
          definition:expect.stringMatching(/^[0-9a-f]{64}$/),
          widgets:[{kind:"metrics",view:"purchasing.balances",columns:["orders","received","total"]}]}])
        const result=await request("v2/actions/purchasing.record_order",action)
        expect(result.status).toBe(200)
        const {receiptHash}=await result.json()
        expect(receiptHash).toMatch(/^sha256:[0-9a-f]{64}$/)
        if (run==="first") { receipt=receiptHash;definition=me.viewPages[0].definition }
        else { expect(receiptHash).toBe(receipt);expect(me.viewPages[0].definition).toBe(definition) }
        const read=await request(report)
        expect(read.status).toBe(200)
        expect((await read.json()).rows).toEqual([{total:40,received:10,orders:1}])
        expect((await request("v1/views/purchasing.outstanding")).status).toBe(403)
        expect((await request(report,undefined,"elsewhere")).status).toBe(403)
        expect((await request(report+"/decision",{})).status).toBe(404)
        const denied=await actor(host.url,"kim")
        expect(denied.me.viewPages).toBeUndefined()
        const hidden=await denied.request(report)
        expect(hidden.status).toBe(403)
        expect(await hidden.text()).toBe("")
      } finally { await host.close() }
    }
  } finally { rmSync(root,{recursive:true,force:true}) }
},30000)
