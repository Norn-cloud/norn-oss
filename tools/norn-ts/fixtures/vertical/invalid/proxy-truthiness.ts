// expect: NORN-FLOW-EXPRESSION at line containing: if (classified.intent)







import { Effect, Schedule } from "effect"
import { Norn } from "@norn/authoring"
import { classifyIntent } from "../support/classifier.source.ts"

export default Norn.flow(
  { id: "crm.route_message", version: "1.0.0" },
  Effect.gen(function* () {
    const classified = yield* Norn.perform("classify", classifyIntent, {
      channel: "whatsapp",
      locale: "en",
      messageText: "Hi, can I change my order to 3 boxes instead of 2?",
    }).pipe(Effect.retry(Schedule.max([Schedule.spaced("2 seconds"), Schedule.recurs(1)])))
    if (classified.intent) {
      return { route: "orders", intent: classified.intent }
    }
    return { route: "inbox", intent: classified.intent }
  }).pipe(Effect.catchTag("UnsupportedLanguage", (unsupported) => Effect.gen(function* () {
    return { route: "human", intent: unsupported.locale }
  }))),
)
