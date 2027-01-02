import { Effect } from "effect"
import type { LiveClient, LiveRefusal, LiveSnapshot } from "./live.ts"

export type LiveStreamItem =
  | { readonly kind: "snapshot"; readonly snapshot: LiveSnapshot }
  | { readonly kind: "refused"; readonly refusal: LiveRefusal }

export function liveSubscriptionIterable(
  live: LiveClient,
  path: string,
  options?: { readonly signal?: AbortSignal },
): AsyncIterable<LiveStreamItem> {
  return {
    [Symbol.asyncIterator](): AsyncIterator<LiveStreamItem> {
      if (options?.signal?.aborted) {
        return {
          next: () => Promise.resolve({ value: undefined, done: true }),
          return: () => Promise.resolve({ value: undefined, done: true }),
        }
      }
      const MAX_QUEUE = 256
      const queue: LiveStreamItem[] = []
      const waiters: Array<(result: IteratorResult<LiveStreamItem>) => void> = []
      let closed = false

      const push = (item: LiveStreamItem) => {
        if (closed) return
        const waiter = waiters.shift()
        if (waiter) {
          waiter({ value: item, done: false })
          return
        }
        if (queue.length >= MAX_QUEUE) {
          const superseded = queue.findIndex(entry => entry.kind === "snapshot")
          queue.splice(superseded >= 0 ? superseded : 0, 1)
        }
        queue.push(item)
      }

      const close = () => {
        if (closed) return
        closed = true
        queue.length = 0
        unsub()
        options?.signal?.removeEventListener("abort", close)
        while (waiters.length > 0) {
          const waiter = waiters.shift()
          if (waiter) waiter({ value: undefined, done: true })
        }
      }

      const unsub = live.subscribe(
        path,
        (snapshot) => {
          if (snapshot.status < 200 || snapshot.status >= 300) queue.length = 0
          push({ kind: "snapshot", snapshot })
        },
        {
          onStale: () => { queue.length = 0 },
          onRefused: (refusal) => {
            queue.length = 0
            push({ kind: "refused", refusal })
          },
        },
      )
      if (options?.signal?.aborted) {
        close()
      } else {
        options?.signal?.addEventListener("abort", close, { once: true })
      }

      return {
        next(): Promise<IteratorResult<LiveStreamItem>> {
          const item = queue.shift()
          if (item !== undefined) return Promise.resolve({ value: item, done: false })
          if (closed) return Promise.resolve({ value: undefined, done: true })
          return Effect.runPromise(Effect.callback<IteratorResult<LiveStreamItem>>(resume => {
            waiters.push(item => resume(Effect.succeed(item)))
          }))
        },
        return(): Promise<IteratorResult<LiveStreamItem>> {
          close()
          return Promise.resolve({ value: undefined, done: true })
        },
      }
    },
  }
}
