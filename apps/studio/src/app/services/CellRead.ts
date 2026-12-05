import { Cause, Effect, Schema, Stream } from "effect"
import * as Queue from "effect/Queue"

import type { NornClient, RouteResult } from "../../../../../packages/norn-sdk/src/client.ts"
import type { LiveSnapshot } from "../../../../../packages/norn-sdk/src/live.ts"
import { CellUnavailable, Undecodable, type CellError } from "#domain/Cell"
import type { Scope } from "#domain/Account"
import { refusalError, unansweredError, type NornHostShape } from "./NornHost.ts"

export interface CellRead<A> {
  readonly what: string
  readonly schema: Schema.Decoder<A>
  readonly ask: (client: NornClient, signal: AbortSignal) => Promise<RouteResult<unknown>>
  readonly path?: (client: NornClient) => string
}

const decodeWith = <A>(read: CellRead<A>) => (document: unknown): Effect.Effect<A, CellError> =>
  Schema.decodeUnknownEffect(read.schema)(document).pipe(Effect.mapError((issue) => new Undecodable({ what: read.what, issue: String(issue) })))

export const cellGet = <A>(host: NornHostShape, scope: Scope, read: CellRead<A>): Effect.Effect<A, CellError> =>
  Effect.tryPromise({ try: (signal) => read.ask(host.client(scope), signal), catch: unansweredError(read.what) }).pipe(
    Effect.flatMap((result) => result.kind === "refused" ? Effect.fail(refusalError(result)) : decodeWith(read)(result.document)),
  )

const snapshotDocument = <A>(read: CellRead<A>, snapshot: LiveSnapshot): Effect.Effect<A, CellError> =>
  snapshot.refusal !== undefined
    ? Effect.fail(refusalError(snapshot.refusal))
    : snapshot.status >= 200 && snapshot.status < 300
      ? decodeWith(read)(snapshot.exact)
      : Effect.fail(new CellUnavailable({ status: snapshot.status }))

export const cellLive = <A>(host: NornHostShape, scope: Scope, read: CellRead<A>): Stream.Stream<A, CellError> => {
  const first = Stream.fromEffect(cellGet(host, scope, read))
  const socket = host.live(scope)
  const path = read.path
  if (socket === undefined || path === undefined) return first
  const pushed = Stream.callback<LiveSnapshot, CellError>((queue) =>
    Effect.acquireRelease(
      Effect.sync(() =>
        socket.subscribe(path(host.client(scope)), (snapshot) => Queue.offerUnsafe(queue, snapshot), {
          onRefused: () => Queue.failCauseUnsafe(queue, Cause.fail(new CellUnavailable({ status: 0 }))),
        }),
      ),
      (unsubscribe) => Effect.sync(unsubscribe),
    ),
  ).pipe(Stream.mapEffect((snapshot) => snapshotDocument(read, snapshot)))
  return Stream.concat(first, pushed)
}
