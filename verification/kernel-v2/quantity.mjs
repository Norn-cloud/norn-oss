import { replay } from "./replay.mjs";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = new URL(".", import.meta.url);
const spec = fileURLToPath(new URL("models/quantity-ledger.spock", root));
const names = { init: "Ready", snapshot: "Saved", expired: "TooLate" };
const tag = s => s.split("_").map(w => w[0].toUpperCase() + w.slice(1)).join("");
function project({ state, request, outcome, turn, snapshot: v }) {
  const { posted, held, versions, reservations, floor, commits } = state;
  const balance = i => ({ posted: posted[i], held: held[i], version: versions[i] });
  const book = i => ({ gross: balance(i + 1), net: balance(i + 2), dst: balance(i + 3) });
  const books = { a: book(0), b: book(4), c: book(8), d: book(12) };
  const [gross, net] = reservations.map(r => ({ ...r, status: tag(r.status) }));
  const data = { books, gross, net, floor, commits };
  const { slot, partition, out, back, dest, now, sourceVersion, destVersion } = request;
  const kind = tag(request.kind);
  const saved = i => ({ gross: v[i + 1], net: v[i + 2], dst: v[i + 3] });
  const snapshot = { a: saved(0), b: saved(4), c: saved(8), d: saved(12) };
  const observed = { data, snapshot, turn, kind, outcome: names[outcome] ?? tag(outcome) };
  const args = [kind, slot, partition, out, back, dest, now, sourceVersion, destVersion];
  return turn ? { action: "submit", args, state: observed } : { state: observed };
}
const { traces } = JSON.parse(readFileSync(new URL("traces/index.json", root)));
const histories = traces.filter(t => t.file.startsWith("quantity-ledger-"));
assert.equal(histories.length, 32);
for (const { file, states } of histories) {
  const history = JSON.parse(readFileSync(new URL("traces/" + file, root)), (_, v) => {
    if (v && typeof v === "object" && "#bigint" in v) {
      const n = Number(v["#bigint"]);
      assert.ok(Number.isSafeInteger(n));
      return n;
    }
    return v;
  });
  assert.equal(history.states.length, states);
  const steps = history.states.map(project);
  replay(spec, "quantity", steps);
  steps[1].state.data.commits++;
  replay(spec, "quantity", steps.slice(0, 2), true);

}
