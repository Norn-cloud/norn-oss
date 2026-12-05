import { Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Undecodable } from "#domain/Cell"
import { RecordedGuarantees } from "#domain/Guarantees"

export class GetRecordedGuarantees extends Query.Service<GetRecordedGuarantees>()("studio/GetRecordedGuarantees", {
  success: RecordedGuarantees,
  error: Undecodable,
  staleTime: "Infinity",
}) {
  static readonly layer = this.toLayer(() =>
    Effect.tryPromise({
      try: async () => {
        const [declared, broken] = await Promise.all([
          import("../../../../../fixtures/demo/guarantees/constitution.original.guarantees.json"),
          import("../../../../../fixtures/demo/guarantees/constitution.mutant.guarantees.json"),
        ])
        return { declared: declared.default, broken: broken.default }
      },
      catch: () => new Undecodable({ what: "The recording", issue: "it could not be loaded" }),
    }).pipe(
      Effect.flatMap(Schema.decodeUnknownEffect(RecordedGuarantees)),
      Effect.mapError((error) => (error instanceof Undecodable ? error : new Undecodable({ what: "The recording", issue: String(error) }))),
    ),
  )
}
