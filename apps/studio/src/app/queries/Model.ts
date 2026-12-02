import { Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Undecodable } from "#domain/Cell"
import { RecordedDefinitions } from "#domain/Model"

export class GetRecordedDefinitions extends Query.Service<GetRecordedDefinitions>()("studio/GetRecordedDefinitions", {
  success: RecordedDefinitions,
  error: Undecodable,
  staleTime: "Infinity",
}) {
  static readonly layer = this.toLayer(() =>
    Effect.tryPromise({
      try: async () => (await import("../../../../../fixtures/demo/explorer/three-systems.definitions.json")).default,
      catch: () => new Undecodable({ what: "The recording", issue: "it could not be loaded" }),
    }).pipe(
      Effect.flatMap((document) => Schema.decodeUnknownEffect(RecordedDefinitions)(document).pipe(Effect.mapError((issue) => new Undecodable({ what: "The recording", issue: String(issue) })))),
    ),
  )
}
