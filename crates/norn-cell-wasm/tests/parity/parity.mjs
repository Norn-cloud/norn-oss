import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { isDeepStrictEqual } from "node:util";

const [pkgDir, nativeDir] = process.argv.slice(2);
if (!pkgDir || !nativeDir) {
  console.error("usage: node parity.mjs <cell-pkg-dir> <native-out-dir>");
  process.exit(2);
}
const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../../../..");
const cell = await import(pathToFileURL(resolve(pkgDir, "norn_cell_wasm.js")).href);
cell.initSync({ module: readFileSync(resolve(pkgDir, "norn_cell_wasm_bg.wasm")) });
const read = (path) => JSON.parse(readFileSync(path, "utf8"));

const differ = [];
const manifest = readFileSync(resolve(repoRoot, "fixtures/v2_conformance/manifest.json"), "utf8");
const native = read(resolve(nativeDir, "conformance.json"));
const wasm = JSON.parse(cell.conformance(manifest));
let rows = 0;
for (const section of ["parity", "unsupported"]) {
  if (native[section].length !== wasm[section].length) differ.push({ section, native: native[section].length, wasm: wasm[section].length });
  native[section].forEach((row, index) => {
    rows += 1;
    if (!isDeepStrictEqual(row, wasm[section][index])) differ.push({ section, native: row, wasm: wasm[section][index] });
  });
}
const { definitions, cases } = read(resolve(nativeDir, "cases.json"));
for (const { name, snapshot, msg, token, preflight } of cases) {
  const got = JSON.parse(cell.preflight(JSON.stringify(msg), cell.loadSnapshot(definitions, snapshot), token === null ? undefined : JSON.stringify(token)));
  if (!isDeepStrictEqual(got, preflight)) differ.push({ name, native: preflight, wasm: got });
}
if (differ.length > 0 || rows === 0 || cases.length === 0) {
  console.error(JSON.stringify(differ.slice(0, 5), null, 2));
  console.error(`cell parity: ${differ.length} differ (${rows} corpus rows, ${cases.length} preflights)`);
  process.exit(1);
}
console.log(`cell parity: ${rows} conformance rows and ${cases.length} preflights agree (native == wasm32)`);
