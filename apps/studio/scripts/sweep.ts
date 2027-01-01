import { checkBudget, checkFindings, testBudget, repetitions, summarize, type Timings, type Timing } from "./sweep-budget.ts"
import { record, type Journey } from "./sweep-record.ts"
import assert from "node:assert/strict"
import { mkdirSync, writeFileSync } from "node:fs"
import { resolve, join } from "node:path"
import { chromium, type Browser, type Locator, type Page } from "playwright-core"
import { detectGeometry, installGeometrySources, testGeometry } from "./sweep-geometry.ts"

export type Screen = {
  role:string
  route:string
  state:string
  enter?:(page:Page)=>Promise<void>
  prepare:(page:Page)=>Promise<Locator>
  ready:(page:Page)=>Promise<void>
}
export type SweepConfig = {
  url:string
  boot?:string[]
  setup?:(pass:number)=>Promise<()=>Promise<void>>
  contracts?:string
  routes:(browser:Browser,errors:string[])=>Promise<Screen[]>
  journeys?:Record<string,Journey>
  budget?:string
  findingsBudget?:string
  leave?:(page:Page)=>Promise<void>
  breakpoints?:number[]
  configure?:(page:Page,locale:string,theme:string)=>Promise<void>
}
export type Result = {
  route:string
  viewport:{width:number,height:number}
  locale:string
  theme:string
  group:string
  video?:string
  key:string
  screenshot:string
  findings:ReturnType<typeof detectGeometry>
  error?:string
  samples?:Timing[]
  moved?:string[]
  ms?:Timing
}

function startMeasurement() {
  let begin = 0
  window.addEventListener("click",() => { begin = performance.now() },{once:true,capture:true})
  const shifts:PerformanceEntry[] = []
  const collect = (entries:PerformanceEntry[]) => shifts.push(...entries)
  const tracker = new PerformanceObserver(list => collect(list.getEntries()))
  tracker.observe({type:"layout-shift"})
  let last = "", changed = begin, content = 0
  function frame() {
    const animated = new Set(document.getAnimations().flatMap(({effect}) =>
      effect instanceof KeyframeEffect && effect.getTiming().iterations === Infinity ? [effect.target] : []))
    const nodes = [...document.querySelectorAll("body *")].filter(el => el instanceof HTMLElement && el.checkVisibility() &&
      !(el.getAttribute("aria-hidden") === "true" && animated.has(el)))
    const geometry = nodes.map(el => {
      const r = el.getBoundingClientRect()
      return [r.x,r.y,r.width,r.height].map(Math.round).join(",")
    }).join("/")
    const now = performance.now()
    const signature = geometry + document.body.innerText
    if (signature !== last) {
      if (last && begin && !content) content = now
      changed = now
      last = signature
    }
    return now
  }
  let tick = 0
  function sample() {
    const now = frame()
    if (!begin || now - begin < 15000) tick = requestAnimationFrame(sample)
  }
  sample()
  return async () => {
    if (!begin) throw Error("No navigation click observed")
    await document.fonts.ready
    await new Promise(requestAnimationFrame)
    changed = Math.max(changed,begin)
    while (performance.now() - changed < 200) {
      if (performance.now() - begin > 10000) throw Error("Geometry did not settle")
      await new Promise(requestAnimationFrame)
    }
    cancelAnimationFrame(tick)
    collect(tracker.takeRecords())
    tracker.disconnect()
    let cls = 0, sum = 0, start = 0, end = 0
    const moved:string[] = []
    const box = (r:DOMRectReadOnly) => [r.x,r.y,r.width,r.height].map(Math.round).join(",")
    const named = (node:Node|null) => {
      const el = node instanceof Element ? node : node?.parentElement
      const id = el?.closest("[data-testid]")?.getAttribute("data-testid")
      return [el?.tagName.toLowerCase(),id && "in "+id,el?.textContent?.trim().slice(0,40)].filter(Boolean).join(" ")
    }
    for (const entry of shifts) {
      const shift = entry as PerformanceEntry & {
        hadRecentInput:boolean,value:number
        sources:{node:Node|null,previousRect:DOMRectReadOnly,currentRect:DOMRectReadOnly}[]
      }
      if (shift.startTime < begin || shift.hadRecentInput) continue
      if (entry.startTime - end >= 1000 || entry.startTime - start >= 5000) {
        start = entry.startTime
        sum = 0
      }
      const at = Math.round(entry.startTime-begin)
      for (const {node,previousRect,currentRect} of shift.sources)
        moved.push([at+" ms",shift.value.toFixed(4),named(node),box(previousRect)+" to "+box(currentRect)].join(" · "))
      end = entry.startTime
      sum += shift.value
      cls = Math.max(cls,sum)
    }
    return {ms:{content:Math.round((content || changed)-begin),stable:Math.round(changed-begin),cls},moved}
  }
}

function report(out:string, rows:Result[],errors:string[],timings:Timings) {
  const escape = (s:string) => s.replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;")
  const count = rows.reduce((sum,row) => sum + row.findings.length,0)
  const failed = rows.filter(row => row.error).length
  const timingCells = (metrics:Timings[string]) => Object.entries(metrics).map(([field,m]) => {
    const format = (n:number) => field === "cls" ? n.toFixed(5) : n+" ms"
    const limit = m.limit === undefined ? "" : " / "+format(m.limit)
    const value = field+" "+format(m.median)+" ("+format(m.min)+"–"+format(m.max)+")"+limit
    return m.limit !== undefined && m.median > m.limit ? "<strong>"+value+"</strong>" : value
  }).join(" · ")
  const table = Object.entries(timings).map(([name,metrics]) =>
    `<tr><th>${escape(name)}</th><td>${timingCells(metrics)}</td></tr>`).join("")
  const cards = rows.map(row => {
    const m = row.ms
    const details = [row.error,...row.findings.map(f => [f.kind,f.source,f.detail].join(" · "))].filter(Boolean)
    const moved = row.moved?.length ? `<details><summary>${row.moved.length} recorded moves, each with the score of its whole shift</summary><pre>${escape(row.moved.join("\n"))}</pre></details>` : ""
    const timing = m && row.samples ? timingCells(summarize(row.samples).metrics) : "No timing"
    return `<article data-problems="${details.length}"><h2>${escape(row.key)}</h2><p>${timing}</p><details ${row.error ? "open":""}><summary>${details.length} findings</summary><pre>${escape(details.join("\n"))}</pre></details>${moved}<img loading="lazy" alt="Screen capture" src="data:image/jpeg;base64,${row.screenshot}"></article>`
  })
  writeFileSync(join(out,"report.html"),`<!doctype html><meta charset="utf-8"><title>Screen sweep</title><style>body{font:15px system-ui;margin:2em;background:#f6f7f9;color:#162636}main{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(430px,100%),1fr));gap:20px}article{padding:16px;background:white;min-width:0}h2{font-size:16px;overflow-wrap:anywhere}pre{white-space:pre-wrap;overflow-wrap:anywhere}summary{cursor:pointer}th,td{text-align:left;padding:.6em;border-bottom:1px solid #ccc}strong{color:#982626}img{width:100%;height:340px;object-fit:contain;margin-top:12px;cursor:zoom-in}img:active{position:fixed;inset:0;height:100%;margin:0;background:#fff}</style><h1>Screen sweep · ${rows.length} captures</h1>
<p>${count} geometry findings · ${failed} capture errors · ${errors.length} budget, discovery or fixture errors</p>
<p>Click to first visible change and last geometry change, followed by 200 ms of stability.
CLS excludes recent input. Stability excludes continuously animated decorations marked aria-hidden. Slow navigation uses 150 ms latency and 256 KB/s down, 64 KB/s up.</p>
<p>Each screen shows the median and minimum–maximum over three passes. Findings and media are from pass one, recorded moves from every pass. The browser names at most five per shift.
The gate compares the median of each group’s three per-pass peaks with its limit. Receipt measures action to confirmation.</p>
<details><summary>Group medians (minimum–maximum) / limits</summary><table>${table}</table></details>
<label>Filter <input id="query" type="search" placeholder="Route, role or width"></label>
<label><input id="problems" type="checkbox"> Only screens with findings</label>
<pre>${escape(errors.join("\n"))}</pre><main>${cards.join("")}</main>
<script>
const query = document.getElementById("query"), problems = document.getElementById("problems")
document.addEventListener("input", () => {
  for (const card of document.querySelectorAll("article"))
    card.hidden = (problems.checked && card.dataset.problems === "0") ||
      !card.querySelector("h2").textContent.toLowerCase().includes(query.value.toLowerCase())
})
</script>`)
  writeFileSync(join(out,"results.json"),JSON.stringify(rows.map(({screenshot,findings,...r}) => ({
    ...r,findings:findings.map(f => ({...f,route:r.route,viewport:r.viewport,locale:r.locale,theme:r.theme})),
  })),null,2))
}

async function capture(page:Page,target:Locator,ready:Screen["ready"],row:Result,pass:number) {
  await target.click({trial:true})
  const finish = await page.evaluateHandle(startMeasurement)
  try {
    await target.click()
    await ready(page)
    Object.assign(row,await finish.evaluate(fn => fn()))
  } finally { await finish.dispose() }
  if (pass === 1) row.findings = await page.evaluate(detectGeometry)
}

async function tabs(page:Page,parent:Result,out:string,rows:Result[],pass:number) {
  const available = await page.getByRole("tab").filter({visible:true}).evaluateAll(nodes =>
    nodes.filter(el => el.getAttribute("aria-selected") === "false" && !el.matches(":disabled"))
      .map(el => el.getAttribute("data-testid")))
  for (const id of available) {
    if (!id) { parent.error = "A navigation tab has no test ID"; continue }
    const group = parent.group+" · "+id
    const row:Result = {key:parent.key.replace(parent.group,group),group,screenshot:"",findings:[],
      route:parent.route,viewport:parent.viewport,locale:parent.locale,theme:parent.theme}
    rows.push(row)
    try {
      const tab = page.getByTestId(id).filter({visible:true})
      await capture(page,tab,() => tab.and(page.locator('[aria-selected=true]')).waitFor(),row,pass)
    } catch (error) { row.error = String(error) }
    if (pass === 1) row.screenshot = (await page.screenshot({fullPage:true,quality:78,type:"jpeg",path:join(out,rows.length+".jpg")})).toString("base64")
  }
}

async function measure(browser:Browser,config:SweepConfig,out:string,rows:Result[],errors:string[],pass:number) {
  async function close(page?:Page) {
    if (!page) return
    try { await config.leave?.(page) }
    catch (error) { errors.push(String(error)) }
    finally { await page.close() }
  }
  await record(browser,config,out,rows,pass)
  const screens = await config.routes(browser,errors)
  assert(screens.length && new Set(screens.map(s => JSON.stringify([s.role,s.route,s.state]))).size === screens.length)
  const cases = [1440,390].flatMap(width => ["en","ar"].flatMap(locale =>
    ["light","dark"].map(theme => ({width,locale,theme,slow:false}))))
  for (const width of config.breakpoints ?? []) cases.push({width,locale:"ar",theme:"light",slow:false})
  cases.push({width:390,locale:"en",theme:"light",slow:true})
  for (const {width,locale,theme,slow} of cases) {
    const viewport = {width,height:width < 820 ? 844 : 950}
    let page:Page|undefined
    let role = ""
    for (const screen of screens) {
      const group = [screen.role,screen.route,screen.state].join(" · ")
      const key = [group,width,locale,theme,slow ? "slow" : "local"].join(" · ")
      const row:Result = {key,group,route:screen.route,viewport,locale,theme,screenshot:"",findings:[]}
      rows.push(row)
      try {
        if (!page || role !== screen.role || screen.state !== "default") {
          await close(page)
          page = await browser.newPage({viewport,locale,colorScheme:theme as "light"|"dark"})
          page.setDefaultTimeout(slow ? 15000 : 6000)
          await installGeometrySources(page,config.contracts)
          role = screen.role
          if (screen.enter) await screen.enter(page)
          else await page.goto(config.url,{waitUntil:"domcontentloaded"})
          await config.configure?.(page,locale,theme)
          if (slow) {
            const cdp = await page.context().newCDPSession(page)
            await cdp.send("Network.enable")
            await cdp.send("Network.emulateNetworkConditions",{offline:false,latency:150,downloadThroughput:256000,uploadThroughput:64000})
          }
        }
        await capture(page,await screen.prepare(page),screen.ready,row,pass)
      } catch (e) {
        row.error = String(e)
        role = ""
      }
      if (page && row.error) console.error((await page.locator("body").innerText()).slice(0,360))
      if (page && pass === 1) row.screenshot = (await page.screenshot({fullPage:true,quality:78,type:"jpeg",path:join(out,rows.length+".jpg")})).toString("base64")
      if (row.error) console.error(key,row.error)
      if (page && !row.error && screen.state === "default") await tabs(page,row,out,rows,pass)
    }
    await close(page)
  }
}

export async function runSweep(config:SweepConfig) {
  const out = resolve(process.env.PROOF_DIR ?? "dist/sweep")
  mkdirSync(out,{recursive:true})
  const browser = await chromium.launch(process.env.CHROME ? {executablePath:process.env.CHROME} : {})
  const rows:Result[] = []
  const errors:string[] = []
  let timings:Timings = {}
  try {
    testBudget()
    const fixture = await browser.newPage()
    try {
      await testGeometry(fixture)
      console.log("Geometry fixtures passed")
    } catch (error) {
      console.error(error)
      errors.push(String(error))
    } finally { await fixture.close() }
    for (let pass=1;pass<=repetitions;pass++) {
      console.log("Timing pass",pass)
      const stop = await config.setup?.(pass)
      const trial:Result[] = pass === 1 ? rows : []
      try { await measure(browser,config,out,trial,errors,pass) }
      finally { await stop?.() }
      const byKey = new Map(trial.map(row => [row.key,row]))
      if (byKey.size !== trial.length || trial.length !== rows.length) errors.push("Inventory changed in pass "+pass)
      for (const row of rows) {
        const sample = byKey.get(row.key)
        if (!sample?.ms || sample.error) {
          row.error ??= "Pass "+pass+" · "+(sample?.error ?? "Missing timing for "+row.key)
          continue
        }
        row.samples ??= []
        row.samples.push(sample.ms)
        row.moved = [...(pass > 1 ? row.moved ?? [] : []),...(sample.moved ?? []).map(line => "pass "+pass+" · "+line)]
      }
    }
    for (const row of rows) {
      if (row.samples?.length === repetitions) row.ms = summarize(row.samples).median
      else delete row.ms
    }
    const complete = !errors.length && rows.every(row => !row.error && row.ms)
    const timing = checkBudget(config.budget,out,rows)
    timings = timing.timings
    const write = process.argv.includes("--write") && complete && !timing.errors.some(error => error.startsWith("Missing "))
    errors.push(...checkFindings(config.findingsBudget,out,rows,write),...timing.errors)
  } catch (error) {
    errors.push(String(error))
    throw error
  } finally {
    await browser.close()
    report(out,rows,errors,timings)
    for (const error of errors) console.error(error)
  }
  if (errors.length || rows.some(row => row.error)) process.exitCode = 1
}

export async function runConfig(path:string) {
  const config:SweepConfig = (await import(resolve(path))).default
  const host = config.boot && Bun.spawn(config.boot,{stdout:"inherit",stderr:"inherit"})
  try {
    if (host) {
      const deadline = Date.now()+60000
      while (!(await fetch(config.url,{signal:AbortSignal.timeout(2000)}).catch(()=>null))?.ok) {
        if (host.exitCode !== null || Date.now()>deadline) throw Error("Boot command did not serve " + config.url)
        await Bun.sleep(200)
      }
    }
    await runSweep(config)
  } finally {
    host?.kill()
    await host?.exited
  }
}
