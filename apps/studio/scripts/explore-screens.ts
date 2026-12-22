import { cashDesk, columns, orders, present, review, row, screen } from "../exact/screens.ts"
import { requirePresentation, uiLimits, type Cardinality, type Presentation } from "../exact/cardinality.ts"
import { draftStep, revisionStep, type Request, type Ticket } from "./screen-state.ts"

type State = { other:number; saved:string[]; drafts:Ticket[] }
type Op = Request<Ticket> | { kind:"reopen" } | { kind:"external"; id:string }
const ids = ["a","b","c"]
const ticket = (id:string) => ({id,ticket:"current-"+id})

function operations(): Op[] {
  const events: Op[] = [{kind:"refresh"},{kind:"reopen"},{kind:"external",id:"other"}]
  for (const id of ids) {
    events.push({kind:"external",id},{kind:"preview",draft:ticket(id)})
    for (const kind of ["save","dismiss"] as const)
      events.push({kind,...ticket(id)},{kind,id,ticket:"expired-"+id})
  }
  return events
}

function revisions(decide: typeof revisionStep) {
  const outcomes = {invalid:0,conflict:0,full:0,exhausted:0,retry:0,write:0}
  const last = 2147483647
  const range = Array.from({length:36},(_,i) => i)
  for (const current of [...range,last-1,last]) {
    const bases = new Set([...range,...range.map(age => current-age),current+1,-1,0.5,last+1,NaN,Infinity])
    for (const base of bases) for (const merge of [false,true]) for (const available of [false,true])
      for (const size of current ? [1,23,24] : [0,23,24]) for (const same of current ? [false,true] : [false]) {
        const retained = base >= Math.max(1,current-31) && base <= current && available
        const admissible = current ? retained && (base === current || merge) : base === 0
        const expected = !Number.isInteger(base) || base < 0 || base > last ? "invalid" :
          !admissible ? "conflict" : !current && size === 24 ? "full" :
          same ? "retry" : current === last ? "exhausted" : "write"
        const actual = decide(current,base,merge,available,size,same)
        if (actual !== expected) throw Error("Revision counterexample " +
          JSON.stringify({current,base:String(base),merge,available,size,same,expected,actual}))
        outcomes[actual]++
      }
  }
  return outcomes
}

export function exploreScreens(step: typeof draftStep = draftStep, decide: typeof revisionStep = revisionStep) {
  const first = ticket("a")
  const replacement = {id:first.id,ticket:"second-a"}
  const proposed = step([],[],{kind:"preview",draft:first})
  const dismissed = step([],proposed.drafts,{kind:"dismiss",...first})
  const nextDraft = step([],dismissed.drafts,{kind:"preview",draft:replacement})
  const stale = step([],nextDraft.drafts,{kind:"save",...first})
  if (!proposed.accepted || !dismissed.accepted || !nextDraft.accepted || stale.accepted || stale.save ||
      stale.drafts.length !== 1 || stale.drafts[0]?.ticket !== replacement.ticket)
    throw Error("Preview counterexample preview dismiss preview save expired-generation")
  const events = operations()
  const pending: {state:State;path:string[]}[] = []
  const seen = new Set<string>()
  function visit(state:State, path:string[]) {
    const key = [state.other,state.saved.join(""),state.drafts.map(d=>d.id).join("")].join("/")
    if (seen.has(key)) return
    seen.add(key)
    pending.push({state,path})
  }
  visit({other:0,saved:[],drafts:[]},[])
  let transitions=0, refused=0, saves=0
  for (const {state,path} of pending) {
    const {other,saved,drafts} = state
    const catalog = [...saved,...Array.from({length:other},(_,i) => "other"+i)]
    const visible = drafts.map(d => d.id)
    for (const event of events) {
      transitions++
      const trace = [...path,JSON.stringify(event)]
      if (event.kind === "external") {
        if (catalog.length+drafts.length < 24 && !saved.includes(event.id) && !visible.includes(event.id))
          visit(event.id === "other" ? {...state,other:other+1} : {...state,saved:[...saved,event.id].sort()},trace)
        continue
      }
      if (event.kind === "reopen") {
        visit({...state,drafts:[]},trace)
        continue
      }
      const result = step(catalog,drafts,event)
      let allowed = true
      let publish: string | undefined
      const next = [...visible]
      if (event.kind === "preview") {
        const id = event.draft.id
        allowed = catalog.length+visible.length < 24 && !saved.includes(id) && !visible.includes(id)
        if (allowed) next.push(id)
      } else if (event.kind !== "refresh") {
        const index = visible.indexOf(event.id)
        allowed = index !== -1 && event.ticket === ticket(event.id).ticket
        if (allowed) {
          next.splice(index,1)
          if (event.kind === "save") publish = event.id
        }
      }
      const expected = {accepted:allowed,drafts:next.map(ticket),save:publish ? ticket(publish) : undefined}
      if (result.accepted !== allowed || JSON.stringify(result.drafts) !== JSON.stringify(expected.drafts) ||
        JSON.stringify(result.save) !== JSON.stringify(expected.save))
        throw Error("Preview counterexample " + JSON.stringify({trace,expected,result}))
      if (!allowed) refused++
      if (publish) saves++
      visit({other,saved:publish ? [...saved,publish].sort() : saved,drafts:result.drafts},trace)
    }
  }
  return {trackedIds:ids.length,capacity:24,states:seen.size,events:events.length,transitions,refused,saves,
    revisions:revisions(decide), layouts:reflows(), presentations:presentations()}
}

type Key = Parameters<typeof row>[number]
type Band = ReturnType<typeof screen>["blocks"][number]

function presentations() {
  const sources: Cardinality[] = [{kind:"scalar"},{kind:"collection"}]
  for (let size=0;size<=200;size++) sources.push({kind:"fixed",size})
  sources.push({kind:"fixed",size:Number.MAX_SAFE_INTEGER})
  const open: readonly Presentation[] = ["list-detail","table","picker"], large: readonly Presentation[] = ["grouped-list","picker","table"]
  const views: Presentation[] = ["metric","pills","cards","grouped-list","board","calendar","timeline","gallery","map","graph","tree-table",...open]
  let checked = 0
  for (let pills=1;pills<=6;pills++) for (let cards=1;cards<=6;cards++) {
    const limits = {...uiLimits(),pills,cards}
    for (const source of sources) {
      const small = source.kind === "fixed" && source.size > 0 && pills >= source.size
      const allowed = new Set<Presentation>(source.kind === "scalar" ? ["metric"] : source.kind === "collection" ? open : small ? ["pills","picker"] : large)
      if (source.kind === "fixed" && source.size) {
        if (cards >= source.size) allowed.add("cards")
      }
      for (const view of views) {
        let passed = true
        try { requirePresentation(source,view,limits) }
        catch (error) {
          if (!(error instanceof Error) || !error.message.startsWith("UI cardinality:")) throw error
          passed = false
        }
        if (passed !== allowed.has(view)) throw Error("Cardinality counterexample " +
          JSON.stringify({source,view,limits,passed}))
        checked++
      }
    }
  }
  return checked
}

function reflows() {
  const keys = ["total","due","received","unpaid"] as const satisfies readonly Key[]
  let layouts = 0
  function group(expected: Key[], rows: Key[][], bands: Band[]) {
    const [first,second] = rows
    if (first) {
      group(expected,rows.slice(1),[...bands,row(...first)])
      if (second) group(expected,rows.slice(2),[...bands,columns(row(...first),row(...second))])
      return
    }
    const plan = screen("layout","Layout","norn",cashDesk(),...bands,orders("open"),review())
    for (let cards=1;cards<=6;cards++) {
      const result = present([{...plan,revision:1}],{...uiLimits(),cards})[0]!
      const blocks = result.bands.flatMap(b => b.blocks)
      if (!result.drawer || blocks.filter(b => b.kind !== "row").map(b => b.kind).join() !== "orders,review" ||
          blocks.find(b => b.kind === "orders")?.text !== "open" ||
          result.bands.some(b => b.blocks.flatMap(child => child.tiles).length > cards) ||
          blocks.flatMap(b => b.tiles.map(t => t.id)).join() !== expected.join())
        throw Error("Reflow counterexample " + JSON.stringify({cards,plan,result}))
      layouts++
    }
  }
  function extend(expected: Key[], rows: Key[][]) {
    group(expected,rows,[])
    for (const key of keys) {
      if (expected.includes(key)) continue
      extend([...expected,key],[...rows,[key]])
      if (rows.length) extend([...expected,key],[...rows.slice(0,-1),[...rows.at(-1)!,key]])
    }
  }
  extend([],[])
  return layouts
}
