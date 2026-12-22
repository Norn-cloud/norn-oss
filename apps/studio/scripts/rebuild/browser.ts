import assert from "node:assert/strict"
import { mkdir } from "node:fs/promises"
import { resolve, join } from "node:path"
import { chromium, type Page } from "playwright-core"
import type { Outcome, StudioPanel } from "../../exact/studio-view.ts"
import { detectGeometry, installGeometrySources } from "../sweep-geometry.ts"
import { publicTarget, rebuild } from "../check-studio-rebuild.ts"
import { openDeclarations } from "../sweep-actions.ts"
import type { Controls } from "./controls.ts"

async function rendered(page:Page,url:string,out:string):Promise<Controls> {
  const id=(key:string)=>page.getByTestId(key).filter({visible:true})
  const click=async (key:string)=>id(key).click()
  page.setDefaultTimeout(15000)
  await installGeometrySources(page)
  await page.goto(url)
  await click("sample-alex")
  await click("choose-company")
  await id("studio-editor").waitFor()
  const capture=async (stage:string)=>{
    const prefix=join(out,stage+"-"+page.viewportSize()!.width)
    await page.screenshot({path:prefix+".png"})
    await Bun.write(prefix+".json",JSON.stringify(await page.evaluate(detectGeometry)))
  }
  await id("studio-field-title").waitFor()
  await capture("empty")
  const {sessionPin}=await (await page.request.get(url+"/api/me")).json()
  assert(sessionPin)
  const mobile=page.viewportSize()!.width<820
  if (mobile) {
    await click("switch-spaces")
    await click("shortcut-model")
  } else await click("pin-studio-ontology")
  await id("studio-item-+").waitFor()
  let current="+"
  let area="model"
  const select=async (target:string,section:string)=>{
    if (section!==area) {
      if (section==="declarations") await openDeclarations(page)
      else if (mobile) {
        await click("switch-spaces")
        await click("shortcut-model")
      } else await click("pin-studio-ontology")
      area=section
      current=""
    }
    if (section==="model") {
      const list=id("model-view-list")
      await list.or(id("studio-item-+")).first().waitFor()
      if (await list.isVisible() && await list.getAttribute("aria-selected")!=="true") await list.click()
    }
    const parts=target.split("/")
    if (target!==current) {
      if (mobile) await click("model-outline")
      const owner=parts.slice(0,parts[2]==="+" ? 1 : 3).join("/")
      await click("studio-item-"+owner)
      if (owner!==target) {
        if (mobile) await click("model-members")
        if (parts[1]==="action" && target.endsWith("/+")) {
          await click("action-add-trigger")
          await click("action-add-"+parts[3])
        } else await click("studio-member-"+target)
      }
    }
    if (mobile && !target.includes("/guards/")) await click("model-inspector")
  }
  return {
    async view(app,section,item) {
      const result=await page.request.get(url+"/api/studio",{params:{app,section,item},headers:{"x-norn-session":sessionPin}})
      assert(result.ok())
      return result.json() as Promise<StudioPanel>
    },
    async submit(panel,command,changes) {
      if (panel.section==="model" || panel.section==="declarations") await select(panel.item,panel.section)
      if (command==="review") await click("studio-review")
      const button="studio-action-"+command
      if (panel.actionOverview?.item===panel.item && command!=="try" && !await id(button).isVisible()) await click("action-settings")
      await id(button).waitFor()
      const ruling=panel.item.includes("/guards/")
      for (const [key,value] of Object.entries(changes)) {
        const field=panel.fields.find(f=>f.key===key)!
        if (field.options.length && !field.multiline) {
          if (field.value===value) continue
          if (ruling && key==="refusal") {
            await click("rule-message-trigger")
            await click("rule-message-"+value)
            continue
          }
          const name=field.options.find(o=>o.id===value)!.label
          const list=key==="kind" ? id("studio-choice-kind") : page.locator(`[data-testid="studio-choice-${key}-trigger"],[data-testid="studio-choice-${key}-picker-trigger"]`).filter({visible:true})
          const listed=await list.isVisible()
          if (listed) await list.click()
          const options=listed && key!=="kind" ? page.getByRole("listbox",{name:field.label,exact:true}).getByRole("option",{name,exact:true})
            : page.getByRole("radiogroup",{name:field.label,exact:true}).getByRole("radio",{name,exact:true})
          await options.click()
        } else if (field.multiline) {
          if (!await id("studio-field-"+key).isVisible()) await click("rule-formula-"+key)
          await id("studio-field-"+key).fill(value)
        }
        else await id("studio-field-"+key).fill(value)
      }
      if (command==="publish") await capture("review")
      const refreshed=page.waitForResponse(r=>r.request().method()==="GET" && new URL(r.url()).pathname==="/api/studio")
      const [response]=await Promise.all([
        page.waitForResponse(r=>r.request().method()==="POST" && new URL(r.url()).pathname==="/api/studio"),
        click(button),
      ])
      const sent=response.request().postDataJSON().input
      assert.equal(sent.command,command)
      assert.deepEqual(sent.values,panel.fields.map(f=>changes[f.key] ?? f.value))
      const answer=await response.json() as Outcome
      assert(answer.ok,answer.message)
      current=answer.item
      if (command==="publish") {
        await id("studio-notice").filter({hasText:"Release 1 is live."}).waitFor()
        await capture("published")
      }
      assert((await refreshed).ok())
      return answer
    },
  }
}

if (import.meta.main) {
  const {expected,scenarios}=await publicTarget()
  const out=resolve("dist/rebuild")
  await mkdir(out,{recursive:true})
  const browser=await chromium.launch()
  try {
    for (const viewport of [{width:1440,height:950},{width:390,height:844}]) {
      const context=await browser.newContext({viewport,recordVideo:{dir:out,size:viewport},locale:"en-US"})
      const page=await context.newPage()
      try {
        const report=await rebuild(expected,scenarios,true,url=>rendered(page,url,out))
        await Bun.write(join(out,"result-"+viewport.width+".json"),JSON.stringify(report,null,2))
        if (!("equal" in report && report.equal && !report.first && report.replay.every(r=>r.passed))) process.exitCode=1
      } finally {
        await page.screenshot({path:join(out,"last-"+viewport.width+".png")}).catch(()=>undefined)
        await context.close()
      }
    }
  } finally { await browser.close() }
}
