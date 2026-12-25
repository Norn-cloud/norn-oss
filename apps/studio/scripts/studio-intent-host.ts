import { classify, type Inference } from "../../../packs/lake-intent/adapter/decide.ts"
import type { Scope } from "../../../packs/lake-intent/adapter/resolve.ts"
import { clairic, type ClairicGrant, type ClairicInference } from "../exact/studio-intent-router.ts"
import type { WorkPage } from "../exact/work-pages.ts"

type Grant = NonNullable<ReturnType<Parameters<typeof classify>[3]>>
type Input = Readonly<{page:string; text:string; attachment?:string}>
export type IntentClassifier = {
  adapter: Parameters<typeof classify>[0]
  tenant: string
  observation: (scope:Readonly<Scope>, input:Input) => string | undefined
  authorize: (scope:Readonly<Scope>, observation:string, digest:string, input:Input) =>
    (Omit<Grant,"tasks"> & {actions:Readonly<Record<string,string>>}) | undefined
  run: Inference
  extraction?: {
    authorize: (scope:Readonly<Scope>, observation:string, digest:string, input:Input, action:string) => ClairicGrant | undefined
    run: ClairicInference
  }
}

export async function suggestIntent(binding:IntentClassifier, principal:Omit<Scope,"tenant">,
  pages:readonly WorkPage[], roles:readonly string[], bytes:Uint8Array, current:()=>Promise<boolean>) {
  const reply = (suggestion:string | null, extraction?:Awaited<ReturnType<typeof clairic>>) =>
    Response.json({suggestion,extraction},{headers:{"cache-control":"no-store"}})
  try {
    const {page,text,attachment,actions} = JSON.parse(new TextDecoder("utf-8",{fatal:true}).decode(bytes))
    const installed = pages.find(item => item.id === page)
    if (!installed || !Array.isArray(actions) || typeof text !== "string" || text.length > 750 ||
        (attachment !== undefined && (typeof attachment !== "string" || !attachment.trim() || attachment.length > 512)) ||
        (!text.trim() && !attachment)) return reply(null)
    const input = Object.freeze({page,text,...(attachment ? {attachment} : {})})
    const scope = Object.freeze({...principal,tenant:binding.tenant})
    const ref = binding.observation(scope,input)
    if (!ref || !await current()) return reply(null)
    const permitted = new Set(installed.bindings.filter(b => b.scope === "record" && actions.includes(b.action) &&
      b.roles.some(role => roles.includes(role))).map(b => b.action))
    if (!permitted.size) return reply(null)
    let ids:string[] = []
    let initial:string | undefined
    const result = await classify(binding.adapter,scope,ref,(actor,id,digest) => {
      const grant = binding.authorize(actor,id,digest,input)
      if (!grant || grant.state !== text) return
      const {media,state,revision} = grant
      if (!!attachment !== !!(media?.images?.length || media?.audio?.length || media?.videos?.length)) return
      ids = Object.keys(grant.actions).filter(action => permitted.has(action)).sort()
      const choices = Object.fromEntries(ids.map((action,i) =>
        ["action_"+i,{description:grant.actions[action]!,phrases:[]}]))
      const snapshot = JSON.stringify([ids,choices,media])
      initial ??= snapshot
      if (initial !== snapshot) return
      return {revision,state,...(media ? {media} : {}),
        tasks:{intent:{question:"Which action does the message describe?",choices}}}
    },binding.run)
    if (!await current()) return new Response(null,{status:409})
    const choice = result.decisions.intent?.choice
    const action = choice && ids[Number(choice.slice("action_".length))]
    if (!action) return reply(null)
    const extraction = binding.extraction
    if (!extraction) return reply(action)
    const currentClassification = () => {
      const plan = binding.adapter.inspect(scope,ref)
      if (plan.revision !== result.revision) return
      const grant = binding.authorize(scope,plan.id,plan.source.digest,input)
      if (!grant || grant.state !== text || grant.revision !== result.decisions.intent?.revision ||
          !Object.hasOwn(grant.actions,action)) return
      return plan
    }
    const authorize = () => {
      const plan = currentClassification()
      if (!plan) return
      const permission = extraction.authorize(scope,plan.id,plan.source.digest,input,action)
      if (permission?.state !== text || (!attachment && (permission.images?.length || permission.documents?.length))) return
      return permission
    }
    let draft:Awaited<ReturnType<typeof clairic>> | undefined
    try { draft = await clairic(authorize,extraction.run) }
    catch { draft = undefined }
    if (!await current() || !currentClassification()) return new Response(null,{status:409})
    return reply(action,draft)
  } catch { return reply(null) }
}
