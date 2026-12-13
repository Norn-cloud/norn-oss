import { currentProcess, exit } from "../../../../tools/norn-ts/src/runtime-process.ts"
import { Effect, Console } from "../../../../tools/norn-ts/src/script-runtime.ts"
import assert from "node:assert/strict"
import { readFileSync } from "../../../../tools/norn-ts/src/file-system.ts";
import { dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { isDeepStrictEqual } from "node:util";

const [pkgDir, nativeDir, conformanceDir] = currentProcess().argv.slice(2);
if (!pkgDir || !nativeDir || !conformanceDir) {
  Effect.runSync(Console.error("usage: node parity.mjs <cell-pkg-dir> <native-out-dir> <cell-conformance-pkg-dir>"));
  exit(2);
}
const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../../../..");
const load = (dir) => Effect.runPromise(Effect.gen(function* () {
    const pkg = (yield* Effect.promise(() => import(`${pathToFileURL(resolve(dir, "norn_cell_wasm.js")).href}?${dir}`)));
    pkg.initSync({ module: readFileSync(resolve(dir, "norn_cell_wasm_bg.wasm")) });
    return pkg;
  }));
const cell = await load(pkgDir);
const tested = await load(conformanceDir);
if ("conformance" in cell) {
  Effect.runSync(Console.error("cell parity: the shipped package exports conformance"));
  exit(1);
}
const read = (path) => JSON.parse(readFileSync(path, "utf8"));

const differ = [];
const manifest = readFileSync(resolve(repoRoot, "fixtures/v2_conformance/manifest.json"), "utf8");
const native = read(resolve(nativeDir, "conformance.json"));
const wasm = JSON.parse(tested.conformance(manifest));
let rows = 0;
for (const section of ["parity", "builtins", "unsupported"]) {
  const cases = JSON.parse(manifest)[section];
  if (!cases.length || native[section].length !== cases.length) assert.fail("Missing cases for " + section);
  if (native[section].length !== wasm[section].length) differ.push({ section, native: native[section].length, wasm: wasm[section].length });
  native[section].forEach((row, index) => {
    rows += 1;
    const field = section === "unsupported" ? "construct" : "value";
    const expected = cases[index][field === "construct" ? "construct" : "want"];
    if (!isDeepStrictEqual(row[field], expected)) differ.push({ section, index, expected, actual: row[field] });
    if (!isDeepStrictEqual(row, wasm[section][index])) differ.push({ section, native: row, wasm: wasm[section][index] });
  });
}
const { definitions, cases } = read(resolve(nativeDir, "cases.json"));
for (const { name, snapshot, msg, token, nowMs, preflight } of cases) {
  const got = JSON.parse(cell.preflight(JSON.stringify(msg), cell.loadSnapshot(definitions, snapshot), BigInt(nowMs), token === null ? undefined : JSON.stringify(token)));
  if (!isDeepStrictEqual(got, preflight)) differ.push({ name, native: preflight, wasm: got });
}
if (differ.length > 0 || rows === 0 || cases.length === 0) {
  Effect.runSync(Console.error(JSON.stringify(differ.slice(0, 5), null, 2)));
  Effect.runSync(Console.error(`cell parity: ${differ.length} differ (${rows} corpus rows, ${cases.length} preflights)`));
  exit(1);
}
Effect.runSync(Console.log(`cell parity: ${rows} conformance rows and ${cases.length} preflights agree (native == wasm32)`));
