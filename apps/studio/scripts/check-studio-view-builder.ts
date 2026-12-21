import assert from "node:assert/strict"
import { isDeepStrictEqual } from "node:util"
import { studioFixture, login } from "./check-studio-authoring.ts"
import { accountProfile } from "../exact/dashboard.ts"
import { studioView, studioEdit } from "../exact/studio-client.ts"
import { scoped, type InstalledCatalog } from "./studio-compile.ts"
import { publicTarget } from "./check-studio-rebuild.ts"
import { authorView, available, drive, edit, publish, type Controls } from "./rebuild/controls.ts"
import { describe, extension, type Artifact } from "./rebuild/describe.ts"
import { declarationControls } from "./rebuild/action-controls.ts"

const workspace = {id:"company",environmentId:"dev"}
type Host = Awaited<ReturnType<Awaited<ReturnType<typeof studioFixture>>["start"]>>

export async function controls(host:Host):Promise<Controls> {
  const {send} = await login(host,"alex")
  const {pin} = await accountProfile(send)
  return {
    view:(...route) => studioView(send,pin,...route),
    submit(panel,command,changes) {
      assert(available(panel,command,changes),"Missing control "+command)
      const {app,section,item,stamp,review,fields} = panel
      return studioEdit(send,pin,app,section,item,stamp,{command,digest:review,values:fields.map(f => changes[f.key] ?? f.value)})
    },
  }
}

async function recover(start:() => Promise<Host>) {
  const original = globalThis.fetch
  const catalogs:Promise<InstalledCatalog>[] = []
  globalThis.fetch = new Proxy(original,{
    async apply(target,receiver,args:Parameters<typeof fetch>) {
      const response = await Reflect.apply(target,receiver,args)
      const url = new URL(response.url)
      if (response.ok && url.hostname === "127.0.0.1" && url.pathname === "/v1/definitions" && url.searchParams.get("orgId") === workspace.id)
        catalogs.push(response.clone().json() as Promise<InstalledCatalog>)
      return response
    },
  })
  try {
    const host = await start()
    assert.equal(catalogs.length,1,"Expected one cell catalog during recovery")
    return {host,artifacts:scoped(workspace,(await catalogs[0]!).artifacts) as unknown as Artifact[]}
  } finally { globalThis.fetch = original }
}

const views = (artifacts:Artifact[]) => new Map(artifacts.flatMap(a => (extension(a)?.views ?? []).map(v => [v.viewId,v] as const)))

export async function checkViewBuilder() {
  const {expected,scenarios} = await publicTarget()
  const all = describe(expected,scenarios)
  declarationControls(all,expected)
  const brief = all
  const target = views(expected)
  assert(target.size > 0)
  const {start,home} = await studioFixture(false)
  let host:Host | undefined
  try {
    host = await start()
    const ui = await controls(host)
    const attempts = await drive(ui,brief,true)
    const authored = attempts.filter(a => a.construct.kind === "view" || a.construct.kind === "aggregate")
    assert(authored.length >= target.size && authored.every(a => a.saved && !a.gap),JSON.stringify(authored.filter(a => a.gap)))
    const [viewId] = target.keys()
    const ns = viewId!.slice(0,viewId!.indexOf("."))
    const local = viewId!.slice(ns.length+1)
    const viewItem = ns+"/view/"+local
    const panel = await ui.view("","model",viewItem)
    assert.match(panel.description,/^From \w+, every record, grouped by /)
    await edit(ui,viewItem,"save",{max:"25"})
    assert.equal(await edit(ui,viewItem,"undo"),ns)
    await assert.rejects(ui.view("","model",viewItem),/existing view/)
    const redo = brief.find(c => c.kind === "view" && c.key === viewId)!
    assert.equal(await authorView(ui,ns,viewId!,redo.view!),"")
    const spec = target.get(viewId!)!
    const measure = spec.select.find(c => c.value.kind === "aggregate" && c.value.fun !== "count")!.name
    const label = spec.select.find(c => c.value.kind === "field")!.name
    await edit(ui,ns+"/metric/+","save",{id:"spend",measure:local+"/"+measure,label:"Spend",grain:"none"})
    const page = await edit(ui,ns+"/report/+","save",{id:"overview",title:"Overview"})
    await edit(ui,page+"/widget/+","save",{widget:"stat",source:"metric/spend",columns:measure})
    await edit(ui,page+"/widget/+","save",{widget:"chart",source:"view/"+local,label,value:measure})
    await edit(ui,page+"/widget/+","save",{widget:"table",source:"view/"+local})
    const report = await ui.view("","model",page)
    assert.deepEqual(report.starters!.map(s => s.label).slice(0,3),["Stat tile · spend","Chart · "+local,"Table · "+local])
    assert.equal(report.results?.length,3)
    assert(report.results!.every(r => r.state === "idle"))
    const previewed = await ui.submit(report,"preview",{})
    assert(previewed.ok,previewed.message)
    const after = await ui.view("","model",page)
    assert.deepEqual(after.results!.map(r => r.state),["empty","empty","empty"],JSON.stringify(after.results))
    const prior = (await ui.view("","model",viewItem)).fields.find(f => f.key === "max")!.value
    await edit(ui,viewItem,"save",{max:"25"})
    const stale = await ui.view("","model",page)
    assert.deepEqual(stale.results!.map(r => r.state),["stale","stale","stale"])
    await edit(ui,viewItem,"save",{max:prior})
    await edit(ui,ns+"/metric/spend","save",{label:"Spend total"})
    assert.deepEqual((await ui.view("","model",page)).results!.map(r => r.state),["empty","empty","empty"])
    await assert.rejects(edit(ui,viewItem,"undo"),/before removing this view/)
    await publish(ui,"")
    const published = await ui.view("","model",viewItem)
    assert(!published.controls.some(c => c.id === "undo"),"A published view has nothing to undo")
    await edit(ui,viewItem,"save",{max:"25"})
    assert.equal(await edit(ui,viewItem,"undo"),viewItem)
    assert(!(await ui.view("","model",viewItem)).controls.some(c => c.id === "undo"),"Undo restores the published view")
    await host.close()
    host = undefined
    const recovered = await recover(start)
    host = recovered.host
    const actual = views(recovered.artifacts)
    for (const [id,view] of target) assert(isDeepStrictEqual(actual.get(id),view),"Recovered view "+id+" differs from the target: "+JSON.stringify(actual.get(id))+" vs "+JSON.stringify(view))
    assert(actual.has(ns+".spend"),"Metric view missing after restart")
    const again = await (await controls(host)).view("","model",page)
    assert.equal(again.results?.length,3)
    return {views:target.size,aggregates:authored.length-target.size,recovered:[...actual.keys()]}
  } finally {
    await host?.close()
    const {rm} = await import("node:fs/promises")
    await rm(home,{recursive:true,force:true})
  }
}

if (import.meta.main) console.log(JSON.stringify(await checkViewBuilder()))
