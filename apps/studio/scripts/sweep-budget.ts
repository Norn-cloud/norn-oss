import assert from "node:assert/strict"
import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"

export type Timing = {content?:number,stable?:number,cls?:number,receipt?:number}
type Budget = Record<string,Timing>

export function tighten(previous:Budget, next:Budget) {
  const errors:string[] = []
  for (const [key,limit] of Object.entries(previous)) {
    const current = next[key]
    if (!current) {
      errors.push("Missing " + key)
      continue
    }
    for (const field of Object.keys(limit) as (keyof Timing)[]) {
      const value = current[field]
      if (value === undefined || !Number.isFinite(value) || value < 0 || value > limit[field]!)
        errors.push(key + " " + field + " " + value + " exceeds " + limit[field])
    }
  }
  return errors
}

export function checkBudget(file:string, out:string, observations:{group:string,ms?:Timing}[]) {
  const observed:Budget = Object.create(null)
  for (const {group,ms} of observations) {
    if (!ms) continue
    const peak = observed[group] ??= {}
    for (const field of Object.keys(ms) as (keyof Timing)[])
      peak[field] = Math.max(peak[field] ?? 0,ms[field]!)
  }
  writeFileSync(join(out,"observed.json"),JSON.stringify(observed,null,2)+"\n")
  const budget:Budget = existsSync(file) ? JSON.parse(readFileSync(file,"utf8")) : {}
  const base = process.env.SWEEP_BASE ?? "HEAD"
  const git = (...args:string[]) => {
    const result = Bun.spawnSync(["git",...args])
    if (!result.success) throw Error(result.stderr.toString())
    return result.stdout.toString().trim()
  }
  const commit = git("rev-parse","--verify","--end-of-options",base+"^{commit}")
  const previous:Budget = git("ls-tree",commit,"--",file) ?
    JSON.parse(git("show",commit+":"+git("ls-files","--full-name","--",file))) : {}
  return [...tighten(previous,budget),...tighten(budget,observed),
    ...Object.keys(observed).filter(k => !Object.hasOwn(budget,k)).map(k => "Unbudgeted " + k)]
}

export function testBudget() {
  const sample = {page:{content:20,stable:80,cls:0.01,receipt:100}}
  assert.deepEqual(tighten(sample,{page:{...sample.page,stable:60}}),[])
  assert.equal(tighten(sample,{}).length,1)
  for (const key of Object.keys(sample.page) as (keyof Timing)[])
    assert.equal(tighten(sample,{page:{...sample.page,[key]:sample.page[key]!+1}}).length,1)
}
