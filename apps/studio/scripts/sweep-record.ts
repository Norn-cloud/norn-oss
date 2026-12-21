import { join } from "node:path"
import { renameSync } from "node:fs"
import type { Browser, Page } from "playwright-core"
import type { Result, SweepConfig } from "./sweep.ts"
import { detectGeometry, installGeometrySources } from "./sweep-geometry.ts"

export type Journey = (page:Page,measure:(submit:()=>Promise<void>,receipt:()=>Promise<void>)=>Promise<void>)=>Promise<void>

export async function record(browser:Browser,config:SweepConfig,out:string,rows:Result[],pass:number) {
  for (const [name,play] of Object.entries(config.journeys ?? {})) {
    if (!/^[\w-]+$/.test(name)) throw Error("Invalid journey name")
    const size = {width:1440,height:950}
    const context = await browser.newContext({viewport:size,recordVideo:{dir:out,size}})
    await context.tracing.start({screenshots:true,snapshots:true})
    const page = await context.newPage()
    page.setDefaultTimeout(15000)
    await installGeometrySources(page,config.contracts,config.fixtureText)
    const group = "journey/"+name
    const row:Result = {key:group,group,route:group,viewport:size,locale:"en",theme:"light",findings:[],screenshot:"",video:name+".webm"}
    rows.push(row)
    try {
      await play(page,async (submit,receipt) => {
        const begin = performance.now()
        await submit()
        await receipt()
        row.ms = {receipt:Math.round(performance.now()-begin)}
      })
      if (pass === 1) row.findings = await page.evaluate(detectGeometry)
    } catch (error) {
      row.error = String(error)
      console.error(group,row.error,await page.locator("body").innerText().then(s=>s.slice(-600)))
    } finally {
      if (pass === 1) row.screenshot = (await page.screenshot({fullPage:true,type:"jpeg",quality:80,path:join(out,name+".jpg")})).toString("base64")
      await context.tracing.stop(row.error || row.findings.length ? {path:join(out,name+"-"+pass+".zip")} : {})
      try { await config.leave?.(page) }
      catch (error) { row.error ??= String(error) }
      await context.close()
      if (pass === 1) renameSync(await page.video()!.path(),join(out,row.video!))
      else await page.video()!.delete()
    }
  }
}
