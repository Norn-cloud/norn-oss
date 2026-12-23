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
      const queue: LiveStreamItem[] = []
      const waiters: Array<(result: IteratorResult<LiveStreamItem>) => void> = []
      let closed = false

      const push = (item: LiveStreamItem) => {
        if (closed) return
        const waiter = waiters.shift()
        if (waiter) waiter({ value: item, done: false })
        else queue.push(item)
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
