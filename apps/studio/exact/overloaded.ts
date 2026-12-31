import type { Send } from "./work-session.ts"

export const overloadWaits: readonly number[] = [250, 500, 1000, 2000]

async function overloaded(response: Response) {
  if (response.status !== 503) return false
  const body: unknown = await response.clone().json().catch(() => null)
  return !!body && typeof body === "object" && "code" in body && body.code === "host.overloaded"
}

export function retryOverloaded(send: Send, stillWanted: () => void,
  wait: (ms: number) => Promise<unknown> = ms => new Promise(done => setTimeout(done, ms))): Send {
  return async (path, init) => {
    for (const most of overloadWaits) {
      const response = await send(path, init)
      if (!await overloaded(response)) return response
      await wait(most * (1 + Math.random()) / 2)
      stillWanted()
    }
    return send(path, init)
  }
}
