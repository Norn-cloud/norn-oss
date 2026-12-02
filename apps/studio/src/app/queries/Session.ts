import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"
import { HttpClient } from "effect/http"

import { Account, Session, SessionUnavailable } from "#domain/Account"

export const SessionTag = Query.Tag("studio/Session")

export class GetSession extends Query.Service<GetSession>()("studio/GetSession", {
  success: Session,
  error: SessionUnavailable,
  staleTime: "1 minute",
  tags: [SessionTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const http = yield* HttpClient.HttpClient
      const unavailable = (status: number) => () => new SessionUnavailable({ status })
      return (): Effect.Effect<Session, SessionUnavailable> =>
        http.get("/api/me", { headers: { accept: "application/json" } }).pipe(
          Effect.mapError(unavailable(0)),
          Effect.flatMap((response): Effect.Effect<Session, SessionUnavailable> => {
            if (response.status === 401) return Effect.succeed(Session.cases.SignedOut.make({}))
            if (response.status < 200 || response.status >= 300) return Effect.fail(new SessionUnavailable({ status: response.status }))
            return response.json.pipe(
              Effect.flatMap(Schema.decodeUnknownEffect(Account)),
              Effect.map((account) => Session.cases.SignedIn.make({ account })),
              Effect.mapError(unavailable(response.status)),
            )
          }),
        )
    }),
  )
}

export class RetrySession extends Command.Service<RetrySession>()("studio/RetrySession", {
  invalidates: () => [SessionTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
