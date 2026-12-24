import { timelineAnchors } from "./studio-stream-blocks.ts"
import { rankedDirectory, reviewEntry } from "./lookup.ts"
import { previewMatches, parseIntent, type IntentAction } from "./studio-intent-composer.ts"
import { permit, stamp } from "./work-actions.ts"
import type { WorkAdapter } from "./work-items.ts"
import { openWork, type Send } from "./work-session.ts"

function phrases(label:string) {
  return label.trim().toLowerCase() === "send" ? [label,"sent"] : [label]
}

export function intentHints(text:string, labels:readonly string[]) {
  return text.length > 750 ? [] : parseIntent(text, labels.map(label => ({id:label,phrases:phrases(label)}))).runs
}

export async function workDirectory(send:Send, adapters:readonly WorkAdapter[], page:string, pin:string, text:string, compose:boolean) {
  if (!text.trim() || text.length > 750) throw Error("Invalid search")
  const work = await openWork(send,adapters,page,pin)
  const list = await work.adapter.load(work.context)
  if (work.incomplete) throw Error("Directory incomplete")
  const actions = new Map<string,IntentAction>()
  const rows = list.rows.map(row => {
    const {id,title,status,owner,amount,tone,version} = row
    if (compose) for (const offer of row.offers) {
      if (!offer.recovery && permit(work, offer.action, "record")) actions.set(offer.action,{id:offer.action,phrases:phrases(offer.label)})
    }
    const terms = [id,owner,row.amountDetailOnly ? "" : amount]
    return {...reviewEntry({id,title,subtitle:[status,owner].filter(Boolean).join(" · "),tone,icon:"document"},terms),
      type:work.page.source,version}
  })
  const draft = parseIntent(text, [...actions.values()])
  const query = compose ? draft.query : text
  const hits = await rankedDirectory(rows,query,work.active.searchEnabled ? work.request : undefined)
  const preview = previewMatches(draft,hits)
  const records = new Map(list.rows.map(row => [row.id,row]))
  const matches = await Promise.all((compose ? preview.matches : hits).slice(0,24).map(async hit => {
    const row = records.get(hit.id)!
    const offers = row.offers.filter(o => !o.recovery && o.action === draft.action && permit(work,o.action,"record") &&
      !o.field && !o.fields?.length && !o.choices?.length)
    const step = offers.length === 1 ? offers[0] : undefined
    return {id:row.id, title:row.title, subtitle:hit.subtitle, version:row.version, step:step?.id ?? "",
      label:step?.label ?? "", stamp:step ? await stamp(work,list,row) : ""}
  }))
  await work.check()
  return {matches, prompt:preview.prompt}
}

export async function workStream(send:Send, adapters:readonly WorkAdapter[], page:string, pin:string, record:string) {
  const work = await openWork(send,adapters,page,pin)
  const path = "/v1/subscribe?" + new URLSearchParams({page,record})
  const request = {
    headers:{accept:"text/event-stream"},
    exactStream(event:{type:string; data:unknown}) {
      if (event.type !== "message") return {state:"revoked",sequence:-1}
      if (typeof event.data !== "string") throw Error("Stream unavailable")
      const {state,sequence} = JSON.parse(event.data)
      if (!["current","offline","behind","revoked"].includes(state) || !Number.isSafeInteger(sequence))
        throw Error("Invalid update")
      return {state,sequence}
    },
  }
  return work.request(path,request)
}

export async function workActivity(send:Send, adapters:readonly WorkAdapter[], page:string, pin:string, record:string) {
  const work = await openWork(send,adapters,page,pin)
  const response = await work.request("/v1/activity?" + new URLSearchParams({page,record}), {})
  if (!response.ok) throw Error("Activity unavailable")
  const result = await response.json()
  await work.check()
  const anchors = timelineAnchors(result.entries.map(({id,at,label}:{id:string; at:string; label:string}) =>
    ({id,day:at,title:label,visible:true})))
  return {...result,anchors}
}
