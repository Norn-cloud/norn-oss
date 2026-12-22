import type { Send } from "../exact/work-session.ts"
import { company } from "./story.ts"

export async function member(url: string, id: string, workspace = company.id): Promise<Send> {
  const { origin } = new URL(url)
  const headers = (extra = {}) => ({ origin, "sec-fetch-site": "same-origin", "content-type": "application/json", ...extra })
  const signed = await fetch(url + "/api/demo/actors/" + id, { method: "POST", headers: headers(), body: "{}" })
  const cookie = signed.headers.get("set-cookie")?.split(";")[0]
  if (!signed.ok || !cookie) throw Error("Nobody called " + id + " can sign in at " + url)
  const me = await (await fetch(url + "/api/me", { headers: { cookie } })).json() as { sessionPin: string }
  await fetch(`${url}/api/workspaces/${workspace}/activate`, { method: "POST", headers: headers({ cookie, "x-norn-session": me.sessionPin }), body: "{}" })
  return (path, init) => fetch(url + path, { ...init, headers: { ...init?.headers as Record<string, string>, cookie, origin } })
}

export async function engine(send: Send, workspace = company.id): Promise<Send> {
  const now = await (await send("/api/me", {})).json() as { sessionPin: string, revision: string }
  return (path, init) => send(`/api/host${path}?orgId=${workspace}&environmentId=local`,
    { ...init, headers: { ...init?.headers as Record<string, string>, "x-norn-session": now.sessionPin, "x-norn-revision": now.revision } })
}
