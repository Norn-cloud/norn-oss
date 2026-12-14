import { Data, Effect, Schema } from "../../tools/norn-ts/src/script-runtime.ts"

class InvalidRun extends Data.TaggedError("InvalidRun") {
  constructor(message) { super({ message }) }
}

export function overlap({ diagnostic, fix }) {
  const words = text => text.toLowerCase().match(/[a-z]{5,}/g) ?? [];
  const tokens = new Set(words(diagnostic));
  return words(fix).some(word => tokens.has(word)) ? "good" : "bad";
}

const fieldsMatch = (value, fields) => Schema.is(Schema.Record(Schema.String, Schema.Unknown))(value) &&
  Object.keys(value).length === fields.length && fields.every(key => Object.hasOwn(value, key))

export function exact(value, fields) {
  return Effect.runSync(checkFields(value, fields))
}

const checkFields = (value, fields) => fieldsMatch(value, fields)
  ? Effect.void
  : Effect.fail(new InvalidRun("Expected fields " + fields.join(", ")))

const isCost = Schema.is(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))))
const isDecision = Schema.is(Schema.Literals(["good", "bad", "abstain", "timeout"]))

export function evaluate(cases, run) {
  return Effect.runSync(score(cases, run))
}

const score = (cases, run) => Effect.gen(function* () {
  yield* checkFields(run, ["answers", "costMicrousd"]);
  const { answers, costMicrousd } = run;
  if (!isCost(costMicrousd)) {
    return yield* new InvalidRun("Expected nonnegative integer microdollars or null");
  }
  if (!Array.isArray(answers)) return yield* new InvalidRun("Expected answer array");
  const seen = new Set();
  let abstained = 0, timeout = 0, correct = 0, falseFlags = 0, missedBad = 0;
  for (const row of answers) {
    yield* checkFields(row, ["id", "decision"]);
    const { id, decision } = row;
    if (!cases.has(id) || seen.has(id)) return yield* new InvalidRun("Unknown or duplicate ID");
    if (!isDecision(decision)) return yield* new InvalidRun("Invalid decision");
    seen.add(id);
    if (decision === "abstain") abstained++;
    else if (decision === "timeout") timeout++;
    else if (decision === cases.get(id).label) correct++;
    else if (decision === "bad") falseFlags++;
    else missedBad++;
  }
  const total = cases.size, missing = total - seen.size;
  const decided = total - missing - abstained - timeout;
  return {
    total, abstained, missing, timeout, coverage: decided / total,
    accuracyDecided: decided ? correct / decided : null,
    correctOverTotal: correct / total, falseFlags, missedBad, costMicrousd,
    falseFlagsPerReview: falseFlags / total, missedBadPerReview: missedBad / total,
    needsReview: total - decided + answers.filter(a => a.decision === "bad").length,
  };
})
