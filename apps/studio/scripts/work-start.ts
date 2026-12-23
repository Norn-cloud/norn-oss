import { adapters } from "../exact/operations.ts"
import { loadInbox } from "../exact/work-actions.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { namesPath, namesPerRead, startFormat, type StartPart } from "../exact/work-start.ts"

const listed = /^\/api\/(?:host\/v1\/objects\/[a-z][a-z0-9_]*\.[A-Z][A-Za-z0-9_]*\?|work\/labels\?|work\/people\?action=)/

export function workStart() {
  const learned = new Map<string, Promise<string[]>>()
  const learn = async (send: Send, pin: string, locale: string) => {
    const paths = new Set<string>()
    await loadInbox((path, init) => {
      if (listed.test(path) && !/[?&](?:after|filter)=/.test(path)) paths.add(path)
      return send(path, init)
    }, adapters, pin, locale)
    return [...paths]
  }
  return async (send: Send, locale: string) => {
    const part = async (path: string, headers: Record<string, string> = {}): Promise<StartPart> => {
      const response = await send(path, { headers })
      return { path, status: response.status, body: await response.text() }
    }
    const answer = (parts: StartPart[]) => ({ format: startFormat, parts })
    const first = await part("/api/me")
    if (first.status !== 200) return answer([first])
    let active: ReturnType<typeof workSession>
    try { active = workSession(JSON.parse(first.body), adapters) }
    catch { return answer([first]) }
    const headers = { "x-norn-session": active.session, "x-norn-revision": active.revision }
    const key = JSON.stringify([active.org, active.env, active.actor, active.roles, active.revision, locale])
    let known = learned.get(key)
    if (!known) {
      known = learn(send, active.pin, locale)
      if (learned.size > 64) learned.clear()
      learned.set(key, known)
      known.catch(() => learned.delete(key))
    }
    const paths = await known.catch(() => [])
    const parts = await Promise.all([...active.memberModel ? ["/api/work/model"] : [], ...paths].map(path => part(path, headers)))
    const people = [...new Set(parts.flatMap(item => item.path.startsWith("/api/host/") ? [...item.body.matchAll(/"(user:[^\s"\\]{1,250})"/g)].map(match => match[1]!) : []))]
    const groups = Array.from({ length: Math.min(8, Math.ceil(people.length / namesPerRead)) }, (_, index) => people.slice(index * namesPerRead, (index + 1) * namesPerRead))
    parts.push(...await Promise.all(groups.map(group => part(namesPath + group.map(id => encodeURIComponent(id)).join("&id="), headers))))
    const last = await part("/api/me")
    return answer([first, ...parts.filter(item => item.status === 200), last])
  }
}
