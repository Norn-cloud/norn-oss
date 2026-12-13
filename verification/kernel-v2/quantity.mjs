import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const root = new URL(".", import.meta.url);
const spec = fileURLToPath(new URL("models/quantity-ledger.spock", root));
const names = { init: "Ready", snapshot: "Saved", expired: "TooLate" };
const tag = s => s.split("_").map(w => w[0].toUpperCase() + w.slice(1)).join("");
function project({ state, request, outcome, turn }) {
  const { posted, held, versions, reservations, floor, commits } = state;
  const balance = i => ({ posted: posted[i], held: held[i], version: versions[i] });
  const book = i => ({ gross: balance(i + 1), net: balance(i + 2), dst: balance(i + 3) });
  const books = { a: book(0), b: book(4), c: book(8), d: book(12) };
  const [gross, net] = reservations.map(r => ({ ...r, status: tag(r.status) }));
  const data = { books, gross, net, floor, commits };
  const { slot, partition, out, back, dest, now, sourceVersion, destVersion } = request;
  const kind = tag(request.kind);
  const observed = { data, turn, kind, outcome: names[outcome] ?? tag(outcome) };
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
  const input = history.states.map(s => JSON.stringify(project(s))).join("\n") + "\n";
  const result = spawnSync(process.argv[2] ?? "spock",
    ["trace", spec, "-", "--model", "quantity", "--require-all-actions", "--json"],
    { input, encoding: "utf8", timeout: 30000 });
  if (result.error) throw result.error;
  const report = JSON.parse(result.stdout);
  assert.equal(result.status, 0, file + JSON.stringify(report.outcome).slice(0, 1000));
  assert.equal(report.outcome.kind, "matches");
  assert.equal(report.matched, states);
}
