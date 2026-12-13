import { printLine, decodeJson } from "../../tools/norn-ts/src/script-runtime.ts"
// Frozen, deterministic contrast. This process only receives blinded JSONL.
import { readFileSync } from "../../tools/norn-ts/src/file-system.ts";
import { overlap } from "./metrics.mjs";

const answers = readFileSync(0, "utf8").trim().split("\n").map(line => {
  const { id, rule, diagnostic, fix } = decodeJson(line);
  const number = fix.match(/\d+/g);
  let decision = overlap({ diagnostic, fix });
  if (rule) {
    const cap = diagnostic.match(/at most (\d+)/i);
    if (!cap || number?.length !== 1) decision = "abstain";
    else decision = Number(number[0]) <= Number(cap[1]) ? "good" : "bad";
  }
  return { id, decision };
});
printLine(JSON.stringify({ answers, costMicrousd: 0 }));
