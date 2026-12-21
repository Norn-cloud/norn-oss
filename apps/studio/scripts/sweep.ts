import assert from "node:assert/strict"
import { mkdirSync, writeFileSync } from "node:fs"
import { resolve, join } from "node:path"
import { chromium, type Locator, type Page } from "playwright-core"
import { detectGeometry, installGeometrySources, testGeometry } from "./sweep-geometry.ts"

export type Screen = {
  role:string
  route:string
  state:string
  prepare:(page:Page)=>Promise<Locator>
  ready:(page:Page)=>Promise<void>
}
export type SweepConfig = {
  url:string
  boot?:string[]
  contracts?:string
  routes:()=>Promise<Screen[]>
}
type Result = {
  key:string
  screenshot:string
  findings:ReturnType<typeof detectGeometry>
  error?:string
  ms?:{content:number,stable:number,cls:number}
}

function startMeasurement() {
  const begin = performance.now()
  const shifts:PerformanceEntry[] = []
  const collect = (entries:PerformanceEntry[]) => shifts.push(...entries)
  const tracker = new PerformanceObserver(list => collect(list.getEntries()))
  tracker.observe({type:"layout-shift"})
  let last = "", changed = begin, content = 0
  function frame() {
    const nodes = [...document.querySelectorAll("body *")].filter(el => el instanceof HTMLElement && el.checkVisibility())
    const geometry = nodes.map(el => {
      const r = el.getBoundingClientRect()
      return [r.x,r.y,r.width,r.height].map(Math.round).join(",")
    }).join("/")
    const now = performance.now()
    const signature = geometry + document.body.innerText
    if (signature !== last) {
      if (last && !content) content = now
      changed = now
      last = signature
    }
    return now
  }
  let tick = 0
  function sample() {
    if (frame() - begin < 10000) tick = requestAnimationFrame(sample)
  }
  sample()
  return async () => {
    await document.fonts.ready
    while (performance.now() - changed < 200) {
      if (performance.now() - begin > 10000) throw Error("Geometry did not settle")
      await new Promise(requestAnimationFrame)
    }
    cancelAnimationFrame(tick)
    collect(tracker.takeRecords())
    tracker.disconnect()
    let cls = 0, sum = 0, start = 0, end = 0
    for (const entry of shifts) {
      const shift = entry as PerformanceEntry & {hadRecentInput:boolean,value:number}
      if (shift.hadRecentInput) continue
      if (entry.startTime - end >= 1000 || entry.startTime - start >= 5000) {
        start = entry.startTime
        sum = 0
      }
      end = entry.startTime
      sum += shift.value
      cls = Math.max(cls,sum)
    }
    return {content:Math.round((content || changed)-begin),stable:Math.round(changed-begin),cls}
  }
}

function report(out:string, rows:Result[]) {
  const escape = (s:string) => s.replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;")
  const cards = rows.map(row => {
    const m = row.ms
    const details = [row.error,...row.findings.map(f => [f.kind,f.source,f.detail].join(" · "))].filter(Boolean)
    const timing = m ? `First content ${m.content} ms · Stable ${m.stable} ms · CLS ${m.cls.toFixed(5)}` : "No timing"
    return `<article><h2>${escape(row.key)}</h2><p>${timing}</p><details ${row.error ? "open":""}><summary>${details.length} findings</summary><pre>${escape(details.join("\n"))}</pre></details><img loading="lazy" alt="Screen capture" src="data:image/jpeg;base64,${row.screenshot}"></article>`
  })
  writeFileSync(join(out,"report.html"),`<!doctype html><meta charset="utf-8"><title>Screen sweep</title><style>body{font:15px system-ui;margin:2em;background:#f6f7f9;color:#162636}main{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(430px,100%),1fr));gap:20px}article{padding:16px;background:white;min-width:0}h2{font-size:16px;overflow-wrap:anywhere}pre{white-space:pre-wrap;overflow-wrap:anywhere}summary{cursor:pointer}img{width:100%;height:340px;object-fit:contain;margin-top:12px;cursor:zoom-in}img:active{position:fixed;inset:0;height:100%;margin:0;background:#fff}</style><h1>Screen sweep · ${rows.length} captures</h1><main>${cards.join("")}</main>`)
  writeFileSync(join(out,"results.json"),JSON.stringify(rows.map(({screenshot,...r}) => r),null,2))
}

export async function runSweep(config:SweepConfig) {
  const out = resolve(process.env.PROOF_DIR ?? "dist/sweep")
  mkdirSync(out,{recursive:true})
  const browser = await chromium.launch({executablePath:process.env.CHROME})
  const rows:Result[] = []
  try {
    const fixture = await browser.newPage()
    try {
      await testGeometry(fixture)
      console.log("Geometry fixtures passed")
    } catch (error) {
      console.error(error)
      process.exitCode = 1
    }
    await fixture.close()
    const screens = await config.routes()
    assert(screens.length && new Set(screens.map(s => JSON.stringify([s.role,s.route,s.state]))).size === screens.length)
    for (const viewport of [{width:1440,height:950},{width:390,height:844}]) {
      const page = await browser.newPage({viewport})
      page.setDefaultTimeout(5000)
      await installGeometrySources(page,config.contracts)
      await page.goto(config.url,{waitUntil:"domcontentloaded"})
      for (const screen of screens) {
        const key = [screen.role,screen.route,screen.state,viewport.width].join(" · ")
        const row:Result = {key,screenshot:"",findings:[]}
        rows.push(row)
        try {
          const target = await screen.prepare(page)
          await target.click({trial:true})
          const finish = await page.evaluateHandle(startMeasurement)
          await target.click()
          await screen.ready(page)
          row.ms = await finish.evaluate(fn => fn())
          await finish.dispose()
          row.findings = await page.evaluate(detectGeometry)
        } catch (e) {
          row.error = String(e)
        }
        row.screenshot = (await page.screenshot({fullPage:true,quality:78,type:"jpeg",path:join(out,rows.length+".jpg")})).toString("base64")
        console.log(key,row.ms,row.error ?? row.findings.length)
        if (row.error) await page.goto(config.url,{waitUntil:"domcontentloaded"})
      }
      await page.close()
    }
  } finally {
    await browser.close()
    report(out,rows)
  }
  if (rows.some(row => row.error || row.findings.length)) process.exitCode = 1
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
