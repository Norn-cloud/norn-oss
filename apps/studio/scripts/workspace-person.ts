import { titleIn, type ArtifactContent, type ArtifactTitle } from "../exact/artifact-model.ts"
import { changeArtifact } from "../exact/artifacts.ts"
import { installedAction } from "../exact/installed.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import type { Send } from "../exact/work-session.ts"

type Values = Parameters<typeof installedAction>[3]
type Step = { page: string; record: string; offer: string }

export async function signIn(url: string, id: string, workspace: string): Promise<Send> {
  const { origin } = new URL(url)
  const headers = (extra = {}) => ({ origin, "sec-fetch-site": "same-origin", "content-type": "application/json", ...extra })
  const signed = await fetch(url + "/api/demo/actors/" + id, { method: "POST", headers: headers(), body: "{}" })
  const cookie = signed.headers.get("set-cookie")?.split(";")[0]
  if (!signed.ok || !cookie) throw Error("Nobody called " + id + " can sign in at " + url)
  const me = await (await fetch(url + "/api/me", { headers: { cookie } })).json() as { sessionPin: string }
  await fetch(`${url}/api/workspaces/${workspace}/activate`, { method: "POST", headers: headers({ cookie, "x-norn-session": me.sessionPin }), body: "{}" })
  return (path, init) => fetch(url + path, { ...init, headers: { ...init?.headers as Record<string, string>, cookie, origin } })
}

const bounds: Record<string, string> = { least: "The least allowed is", latest: "The latest allowed is", earliest: "The earliest allowed is" }
const form = (values: Record<string, string>) => ({ value: "", answers: Object.entries(values).map(([key, value]) => ({ key, value })) })

export async function openPerson(url: string, id: string, workspace: string) {
  const send = await signIn(url, id, workspace)
  const pin = (await studioIdentity(send)).workPin
  if (!pin) throw Error(id + " has no apps in this workspace")
  const now = await (await send("/api/me", {})).json() as { sessionPin: string; revision: string }
  const engine: Send = (path, init) => send(`/api/host${path}${path.includes("?") ? "&" : "?"}orgId=${workspace}&environmentId=local`,
    { ...init, headers: { ...init?.headers as Record<string, string>, "x-norn-session": now.sessionPin, "x-norn-revision": now.revision } })
  const prepare = async ({ page, record, offer }: Step, values: Record<string, string>) => {
    const { stamp } = await loadQueue(send, adapters, page, pin, record, "", 0, "all")
    return prepareStep(send, adapters, page, pin, record, offer, form(values), stamp)
  }
  return {
    async act(action: string, ids: Record<string, string>, input: Values, key: string) {
      const result = await installedAction(engine, action, ids, input, key)
      if (result.kind !== "committed") throw Error(`${action}: ${result.kind === "sent" ? "its result is withheld" : result.code}`)
    },
    async submit(action: string, ids: Record<string, string>, input: Record<string, unknown>, key: string) {
      const response = await engine("/v2/actions/" + action, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ ids, idempotencyKey: key, input }) })
      return { status: response.status, result: await response.json() as { ok: boolean; receiptHash?: string; refusal?: { code: string } } }
    },
    async enter(step: Step, values: Record<string, string>) {
      const ready = await prepare(step, values)
      if (ready.status !== "ready") throw Error(`${step.offer}: ${ready.message}`)
      const done = await submitStep(send, adapters, step.page, pin, step.record, step.offer, form({ ...values, ...Object.fromEntries(ready.filled.map(field => [field.key, field.value])) }), ready.proof)
      if (done.status !== "confirmed") throw Error(`${step.offer}: ${done.message}`)
    },
    async explain(step: Step, values: Record<string, string>) {
      const { limit, message } = await prepare(step, values)
      return limit.name ? `${limit.name} would be ${limit.value}. ${bounds[limit.kind.split("-")[0]!] ?? "The limit is"} ${limit.bound}.` : message
    },
    async save(title: ArtifactTitle, space: string, content: ArtifactContent, pinned = false) {
      const change = async (ask: Record<string, unknown>) => {
        const done = await changeArtifact(send, adapters, pin, ask)
        if (done.outcome !== "done") throw Error(`Saving ${titleIn(title, "en")}: ${done.outcome}`)
        return done
      }
      const { id, version } = await change({ ...content, op: content.kind, title, space })
      if (pinned) await change({ op: "pin", id, version, pinned })
    },
    async records(type: string) {
      const rows: Record<string, unknown>[] = []
      let after: string | null | undefined = ""
      do {
        const response = await engine(`/v1/objects/${type}?limit=200${after ? "&after=" + encodeURIComponent(after) : ""}`, {})
        if (!response.ok) throw Error(`${id} cannot read ${type}`)
        const page = await response.json() as { records: { values: Record<string, unknown> }[]; next?: string | null }
        rows.push(...page.records.map(record => record.values))
        after = page.next
      } while (after)
      return rows
    },
  }
}
