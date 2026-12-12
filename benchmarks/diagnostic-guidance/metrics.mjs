export function overlap({ diagnostic, fix }) {
  const words = text => text.toLowerCase().match(/[a-z]{5,}/g) ?? [];
  const tokens = new Set(words(diagnostic));
  return words(fix).some(word => tokens.has(word)) ? "good" : "bad";
}

export function exact(value, fields) {
  if (!value || Array.isArray(value) || typeof value !== "object" ||
      Object.keys(value).length !== fields.length || fields.some(k => !Object.hasOwn(value, k))) {
    throw new Error("Expected fields " + fields.join(", "));
  }
}

export function evaluate(cases, run) {
  exact(run, ["answers", "costMicrousd"]);
  const { answers, costMicrousd } = run;
  if (costMicrousd !== null && (!Number.isSafeInteger(costMicrousd) || costMicrousd < 0)) {
    throw new Error("Expected nonnegative integer microdollars or null");
  }
  if (!Array.isArray(answers)) throw new Error("Expected answer array");
  const seen = new Set();
  let abstained = 0, timeout = 0, correct = 0, falseFlags = 0, missedBad = 0;
  for (const row of answers) {
    exact(row, ["id", "decision"]);
    const { id, decision } = row;
    if (!cases.has(id) || seen.has(id)) throw new Error("Unknown or duplicate ID");
    if (!["good", "bad", "abstain", "timeout"].includes(decision)) throw new Error("Invalid decision");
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
}
