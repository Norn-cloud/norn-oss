import { startPath } from "../exact/work-start.ts"

const [address, site = address] = process.argv.slice(2)
if (!address || !site) throw Error("Usage: bun scripts/warm-work.ts <server address> [address people open]")
const { host, origin, pathname } = new URL(site), base = pathname.replace(/\/$/, "")
const ask = (path: string, init: RequestInit = {}, more: Record<string, string> = {}) => fetch(new URL(base + path, address),
  { ...init, headers: { host, origin, "sec-fetch-site": "same-origin", "content-type": "application/json", ...more } })
const read = async <T>(response: Response) => {
  if (!response.ok) throw Error(new URL(response.url).pathname + " answered " + response.status)
  return await response.json() as T
}
const tries = 6

async function open(cookie: string, locale: string) {
  for (let left = tries; left > 0; left--) {
    const response = await ask(startPath + "?locale=" + locale, {}, { cookie })
    if (response.status !== 503) return (await read<{ parts: unknown[] }>(response)).parts.length
    await response.body?.cancel()
  }
  throw Error("My work did not open in time")
}

const { people } = await read<{ people: { id: string }[] }>(await ask("/api/demo/actors"))
for (const { id } of people) {
  const signed = await ask("/api/demo/actors/" + id, { method: "POST", body: "{}" }), cookie = signed.headers.get("set-cookie")?.split(";")[0]
  if (!signed.ok || !cookie) throw Error(id + " cannot sign in: " + signed.status)
  const pin = async () => (await read<{ sessionPin: string }>(await ask("/api/me", {}, { cookie }))).sessionPin
  try {
    const { workspaces } = await read<{ workspaces: { id: string }[] }>(await ask("/api/workspaces", {}, { cookie }))
    for (const workspace of workspaces) {
      await read(await ask("/api/workspaces/" + workspace.id + "/activate", { method: "POST", body: "{}" }, { cookie, "x-norn-session": await pin() }))
      for (const locale of ["en", "ar"]) {
        const begun = performance.now(), parts = await open(cookie, locale), first = performance.now()
        await open(cookie, locale)
        console.log(`${id} ${workspace.id} ${locale}: ${parts} answers, first ${Math.round(first - begun)} ms, then ${Math.round(performance.now() - first)} ms`)
      }
    }
  } finally {
    await ask("/api/auth/sign-out", { method: "POST", body: "{}" }, { cookie, "x-norn-session": await pin() })
  }
}
