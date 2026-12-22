import { noiseBands } from "./sweep-noise.ts"
import assert from "node:assert/strict"
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"

export type Timing = {content?:number,stable?:number,cls?:number,receipt?:number}
type Budget = Record<string,Timing>

export function tighten(previous:Budget, next:Budget, noise?:(group:string)=>Timing) {
  const errors:string[] = []
  for (const [key,limit] of Object.entries(previous)) {
    const current = next[key]
    if (!current) {
      errors.push("Missing " + key)
      continue
    }
    for (const field of Object.keys(limit) as (keyof Timing)[]) {
      const value = current[field]
      const band = field === "cls" ? 0 : noise?.(key)[field] ?? 0
      if (value === undefined || !Number.isFinite(value) || value < 0 || value > limit[field]! + band)
        errors.push(key + " " + field + " " + value + " exceeds " + limit[field] + " + " + band)
    }
  }
  return errors
}

type Counts = Record<string,number>

function baseline<T>(file:string) {
  const base = process.env.SWEEP_BASE ?? "HEAD"
  const git = (...args:string[]) => {
    const result = Bun.spawnSync(["git",...args])
    if (!result.success) throw Error(result.stderr.toString())
    return result.stdout.toString().trim()
  }
  const commit = git("rev-parse","--verify","--end-of-options",base+"^{commit}")
  const previous:T|undefined = git("ls-tree",commit,"--",file) ?
    JSON.parse(git("show",commit+":"+git("ls-files","--full-name","--",file))) : undefined
  const budget:T|undefined = existsSync(file) ? JSON.parse(readFileSync(file,"utf8")) : undefined
  return {budget,previous}
}

function growth(before:Counts,after:Counts) {
  const errors:string[] = []
  for (const [key,count] of Object.entries(after)) {
    const limit = Object.hasOwn(before,key) ? before[key]! : 0
    if (!Number.isSafeInteger(count) || count <= 0 || count > limit)
      errors.push(key+" has "+count+" findings (allowed "+limit+")")
  }
  return errors
}

const chromeRules = new Set(["collapsed-space","duplicate-title","unnamed-control","untranslated-chrome","untranslated-literal"])

export function checkFindings(file:string|undefined,out:string,rows:{findings:{kind:string,source:string}[]}[],write:boolean,chromeFile?:string,localeFile?:string) {
  const counts = new Map<string,number>()
  for (const row of rows) for (const {kind,source} of row.findings) {
    const key = kind+" · "+source
    counts.set(key,(counts.get(key) ?? 0)+1)
  }
  const observed = Object.fromEntries([...counts].sort(([a],[b]) => a.localeCompare(b,"en")))
  const json = JSON.stringify(observed,null,2)+"\n"
  writeFileSync(join(out,"findings.json"),json)
  const files = [file]
  if (chromeFile) files.push(chromeFile)
  if (localeFile) files.push(localeFile)
  assert.equal(new Set(files).size,files.length)
  function budgetFor(key:string) {
    const rule = key.split(" · ")[0]!
    if (rule.startsWith("untranslated-") && localeFile) return localeFile
    return chromeFile && chromeRules.has(rule) ? chromeFile : file
  }
  const limits:Counts = Object.create(null)
  const errors:string[] = []
  const updates = new Map<string,Counts>()
  for (const path of files) {
    const {budget,previous} = path ? baseline<Counts>(path) : {budget:undefined,previous:undefined}
    const belongs = (key:string) => budgetFor(key) === path
    const actual = Object.fromEntries(Object.entries(observed).filter(([key]) => belongs(key)))
    for (const key of Object.keys(budget ?? {})) if (!belongs(key)) errors.push("Misplaced "+key+" in "+path)
    if (previous) errors.push(...growth(previous,budget ?? {}))
    if (previous && !budget) errors.push("Missing findings budget "+path)
    if (budget || previous || !write || !path) errors.push(...growth(budget ?? {},actual))
    Object.assign(limits,budget)
    if (path) updates.set(path,actual)
  }
  const table = ["| Rule | Component | Allowed | Found | Delta |","|---|---|---:|---:|---:|"]
  for (const key of [...new Set([...Object.keys(limits),...counts.keys()])].sort()) {
    const allowed = limits[key] ?? 0, found = counts.get(key) ?? 0
    const safe = key.replace(/[|<>\r\n]/g," ").replace(" · "," | ")
    table.push("| "+safe+" | "+allowed+" | "+found+" | "+(found-allowed)+" |")
  }
  const summary = table.join("\n")+"\n"
  console.log(summary)
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY,summary)
  if (write && !errors.length) for (const [path,actual] of updates)
    writeFileSync(path,JSON.stringify(actual,null,2)+"\n")
  return errors
}

export const repetitions = 3
type Field = keyof Timing
type Metric = {values:number[],median:number,min:number,max:number,limit?:number,band?:number}
export type Summary = Partial<Record<Field,Metric>>
export type Timings = Record<string,Summary>

export function overBudget(m:Metric) {
  return m.limit !== undefined && m.median > m.limit + (m.band ?? 0)
}

export function summarize(samples:Timing[],limits:Timing = {},bands:Timing = {}) {
  const median:Timing = {}
  const metrics:Summary = {}
  const fields = Object.keys(samples[0] ?? {}) as Field[]
  for (const field of fields) {
    const values = samples.map(sample => sample[field]!)
    assert.equal(values.length,repetitions)
    assert(values.every(value => Number.isFinite(value) && value >= 0))
    const sorted = [...values].sort((a,b) => a-b)
    const middle = sorted[Math.floor(values.length/2)]!
    median[field] = middle
    metrics[field] = {values,median:middle,min:sorted[0]!,max:sorted.at(-1)!,
      ...(limits[field] === undefined ? {} : {limit:limits[field],band:field === "cls" ? 0 : bands[field] ?? 0})}
  }
  return {median,metrics}
}

export function checkBudget(file:string|undefined, out:string, observations:{group:string,samples?:Timing[]}[],noiseFile?:string) {
  const noise = noiseBands(noiseFile)
  const groups = new Map<string,Timing[]>()
  for (const {group,samples} of observations) {
    if (!samples || samples.length !== repetitions) continue
    const peaks:Timing[] = groups.get(group) ?? Array.from({length:repetitions},() => ({}))
    for (const [i,ms] of samples.entries()) {
      const peak = peaks[i]!
      for (const field of Object.keys(ms) as Field[]) peak[field] = Math.max(peak[field] ?? 0,ms[field]!)
    }
    groups.set(group,peaks)
  }
  const {budget = {},previous = {}} = file ? baseline<Budget>(file) : {}
  const observed:Budget = Object.create(null)
  const timings:Timings = Object.create(null)
  for (const [key,peaks] of groups) {
    const {median,metrics} = summarize(peaks,budget[key],noise(key))
    observed[key] = median
    timings[key] = metrics
  }
  writeFileSync(join(out,"observed.json"),JSON.stringify(observed,null,2)+"\n")
  writeFileSync(join(out,"timings.json"),JSON.stringify(timings,null,2)+"\n")
  const errors = file ? [...tighten(previous,budget),...tighten(budget,observed,noise),
    ...Object.keys(observed).filter(k => !Object.hasOwn(budget,k)).map(k => "Unbudgeted " + k)] : []
  return {timings,errors}
}

export function testBudget() {
  const limits = {clipped:3}
  const samples = [{stable:20},{stable:900},{stable:10}]
  const result = summarize(samples,{stable:20})
  assert.deepEqual(result.metrics.stable,{values:[20,900,10],min:10,max:900,median:20,limit:20,band:0})
  const withBand = summarize(samples,{stable:19},{stable:1}).metrics.stable!
  assert(!overBudget(withBand))
  assert(overBudget({...withBand,median:21}))
  assert.deepEqual(tighten({page:{stable:19}},{page:{stable:20}},()=>({stable:1})),[])
  assert.equal(tighten({page:{cls:0}},{page:{cls:0.01}},()=>({cls:1})).length,1)
  assert.deepEqual(tighten({page:{stable:20}},{page:result.median}),[])
  assert.equal(tighten({page:{stable:19}},{page:result.median}).length,1)
  assert.throws(() => summarize(samples.slice(1)))
  assert.deepEqual(growth(limits,{clipped:2}),[])
  assert.deepEqual(growth(limits,{}),[])
  assert.equal(growth(limits,{clipped:4}).length,1)
  assert.equal(growth(limits,{new:1}).length,1)
  for (const clipped of [-1,0,1.2,NaN]) assert.equal(growth(limits,{clipped}).length,1)
  const sample = {page:{content:20,stable:80,cls:0.01,receipt:100}}
  assert.deepEqual(tighten(sample,{page:{...sample.page,stable:60}}),[])
  assert.equal(tighten(sample,{}).length,1)
  for (const key of Object.keys(sample.page) as (keyof Timing)[])
    assert.equal(tighten(sample,{page:{...sample.page,[key]:sample.page[key]!+1}}).length,1)
}
