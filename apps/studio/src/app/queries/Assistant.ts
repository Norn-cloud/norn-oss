import { Command, Query } from "@effect/ui"
import { Effect, Option, Schema } from "effect"
import type { HttpClient } from "effect/http"

import { Scope } from "#domain/Account"
import { CellUnavailable } from "#domain/Cell"
import { Proposal, ProposalListing } from "#domain/Dashboard"
import { plainJson, workerExchange } from "#services/CellJson"

const BASE = "/api/agent/dashboards"

export const ProposalsTag = Query.Tag("studio/Proposals")

export class AssistantRefused extends Schema.TaggedError<AssistantRefused>()("AssistantRefused", { message: Schema.String }) {}

const ErrorBody = Schema.Struct({ error: Schema.optionalKey(Schema.String), message: Schema.optionalKey(Schema.String) })

const failureWords = (status: number, text: string): string => {
  const body = Option.getOrElse(Schema.decodeUnknownOption(ErrorBody)(plainJson(text)), (): typeof ErrorBody.Type => ({}))
  return body.error ?? body.message ?? (status === 401 ? "Sign in again." : status === 404 ? "The assistant isn't served here." : `The server did not answer (${status}).`)
}

export const assistantCall = <A>(schema: Schema.Decoder<A>, method: "GET" | "POST", path: string, scope: Scope | null, body?: unknown): Effect.Effect<A, AssistantRefused, HttpClient.HttpClient> =>
  workerExchange(method, `${BASE}${path}`, scope, body).pipe(
    Effect.mapError((error: CellUnavailable) => new AssistantRefused({ message: error.status === 0 ? "The server did not answer." : `The server did not answer (${error.status}).` })),
    Effect.flatMap((answer) =>
      answer.status < 200 || answer.status >= 300
        ? Effect.fail(new AssistantRefused({ message: failureWords(answer.status, answer.text) }))
        : Schema.decodeUnknownEffect(schema)(plainJson(answer.text)).pipe(Effect.mapError(() => new AssistantRefused({ message: "The assistant's answer could not be read." }))),
    ),
  )

export class GetProposals extends Query.Service<GetProposals>()("studio/GetProposals", {
  args: Schema.NullOr(Scope),
  success: ProposalListing,
  error: AssistantRefused,
  staleTime: "30 seconds",
  tags: [ProposalsTag],
}) {
  static readonly layer = this.toLayer((scope) => assistantCall(ProposalListing, "GET", "", scope))
}

export const proposalCall = (scope: Scope | null, path: string, body: unknown): Effect.Effect<Proposal, AssistantRefused, HttpClient.HttpClient> => assistantCall(Proposal, "POST", path, scope, body)

export class RefreshProposals extends Command.Service<RefreshProposals>()("studio/RefreshProposals", {
  invalidates: () => [ProposalsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
