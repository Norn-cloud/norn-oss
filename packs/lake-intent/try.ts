import { createInterface } from "node:readline/promises"
import { message, preview, scope, transfers } from "./inbox.ts"
import { resolver, scopedReader, eligible } from "./adapter/resolve.ts"

async function run() {
  const consoleInput = createInterface({ input: process.stdin, output: process.stdout })
  try {
    const source = message(Bun.argv.slice(2).join(" ") || "I sent Ahmed 5k for site expenses")
    const plan = preview(source)
    for (const [name, value] of Object.entries(plan.decisions)) {
      if (value.choice) console.log(name, value.choice)
    }
    if (plan.dates) {
      console.log("Which weekend did you mean?")
      plan.dates.forEach(({ start, end }, i) => console.log(i + 1, start, "to", end))
      const choice = await consoleInput.question("Choose a date range or press Enter to skip. ")
      const dates = ["1", "2"].includes(choice) ? plan.dates[Number(choice) - 1] : undefined
      if (dates) console.log("Draft only", { intent: "leave", ...dates })
      return
    }
    if (plan.reason !== "review" && plan.reason !== "ambiguous") {
      console.log("No selection available.", plan.reason)
      return
    }
    console.log("Which record did you mean?")
    const candidates = plan.options.filter(eligible)
    candidates.forEach((item, i) =>
      console.log(
        i + 1,
        item.label,
        item.hits.map((hit) => source.segments[hit.segment]!.text.slice(hit.start, hit.end)).join(" · "),
      ),
    )
    const choice = await consoleInput.question(
      "Choose a record to preview a review proposal or press Enter to skip. ",
    )
    const item = candidates.find((_, i) => String(i + 1) === choice)
    if (!item) return
    const adapter = resolver(scopedReader(scope, new Map([["m1", source]]), new Map([["m1", transfers]]), true))
    adapter.select(scope, "m1", plan.revision, item.id)
    const { cell } = await import("./cell.ts")
    const { propose } = await import("./adapter/review.ts")
    await cell(async (request, transport) => {
      const { version } = await request("/v1/definitions")
      if (typeof version !== "number") throw Error("Definitions unavailable")
      for (const { id, label } of transfers) {
        const row = await request("/v2/actions/inbox.register", {
          ids: { target: id },
          input: { id, title: label },
          idempotencyKey: "register-" + id,
        })
        if (!row.ok) throw Error("Sample unavailable")
      }
      const answer = await propose(adapter, transport, scope, {
        definitionsVersion: version,
        ref: "m1",
        revision: plan.revision,
        target: item.id,
      })
      if (!answer.ok) throw Error("Review unavailable")
      console.log("Proposed for review", item.label, "version", answer.target.version)
      console.log("No link or business action was committed.")
    })
  } finally {
    consoleInput.close()
  }
}
await run()
