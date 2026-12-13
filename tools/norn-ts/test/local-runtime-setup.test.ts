import { spawnSync } from "../src/runtime-process.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { existsSync, readFileSync, mkdtempSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { gzipSync } from "node:zlib"
import { detectPlatform } from "../src/runtime-cache.ts"
import { extractArchive, fetchBounded, isFetchableUrl, setupLocalRuntime } from "../src/setup.ts"
import { credentialsAllowed, normalizeTargetUrl } from "../src/apply.ts"
import { Arbitrary, Effect, Schema, between, checkProperty, constantFrom, literals, matching, oneOf } from "./property.ts"
const enc = new TextEncoder()
const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex")

function withScratch<T>(fn: (root: string) => Promise<T> | T): Promise<T> { return Effect.runPromise(Effect.gen(function* () {
    const root = mkdtempSync(join(tmpdir(), "norn-local-runtime-"))
    return (yield* Effect.ensuring(Effect.gen(function* () { return (yield* Effect.promise(() => Promise.resolve(fn(root)))) }), Effect.sync(() => { rmSync(root, { recursive: true, force: true }) })))
  })) }

function makeTarGz(files: Record<string, string | Uint8Array>): Uint8Array {
  const dir = mkdtempSync(join(tmpdir(), "norn-tar-"))
  return Effect.runSync(Effect.ensuring(Effect.sync(() => {
    const names = Object.entries(files).map(([name, content]) => { writeFileSync(join(dir, name), content); return name })
    const out = join(dir, "archive.tar.gz")
    const run = spawnSync("tar", ["-czf", out, "-C", dir, ...names], { encoding: "utf8" })
    if (run.status !== 0) assert.fail(`tar failed: ${run.stderr}`)
    return readFileSync(out)
  }), Effect.sync(() => { rmSync(dir, { recursive: true, force: true }) })))
}

function finalizeTarChecksum(header: Uint8Array): void {
  header.fill(0x20, 148, 156)
  let sum = 0
  for (let i = 0; i < 512; i++) sum += header[i]!
  header.set(enc.encode(`${sum.toString(8).padStart(6, "0")}\0 `), 148)
}

type RawEntry = { readonly name: string; readonly typeflag: string; readonly content?: Uint8Array; readonly declaredSize?: number; readonly linkname?: string }

function makeRawTarGz(entries: ReadonlyArray<RawEntry>): Uint8Array {
  const blocks: Uint8Array[] = []
  const writeAscii = (target: Uint8Array, offset: number, text: string, maxLen: number) => target.set(enc.encode(text).subarray(0, maxLen), offset)
  for (const entry of entries) {
    const header = new Uint8Array(512)
    const content = entry.content ?? new Uint8Array(0)
    const size = entry.declaredSize ?? content.length
    writeAscii(header, 0, entry.name, 100)
    writeAscii(header, 100, "0000644\0", 8)
    writeAscii(header, 108, "0000000\0", 8)
    writeAscii(header, 116, "0000000\0", 8)
    writeAscii(header, 124, `${size.toString(8).padStart(11, "0")}\0`, 12)
    writeAscii(header, 136, "00000000000\0", 12)
    header[156] = entry.typeflag.charCodeAt(0)
    if (entry.linkname) writeAscii(header, 157, entry.linkname, 100)
    writeAscii(header, 257, "ustar\0", 6)
    writeAscii(header, 263, "00", 2)
    finalizeTarChecksum(header)
    blocks.push(header)
    if (content.length > 0) {
      const data = new Uint8Array(Math.ceil(content.length / 512) * 512)
      data.set(content, 0)
      blocks.push(data)
    }
  }
  blocks.push(new Uint8Array(1024))
  return gzipSync(Buffer.concat(blocks))
}

function encodePax(records: ReadonlyArray<readonly [string, string]>): Uint8Array {
  const parts = records.map(([k, v]) => {
    const body = ` ${k}=${v}\n`
    const bodyLen = enc.encode(body).length
    let len = bodyLen + 1
    while (String(len).length + bodyLen !== len) len = String(len).length + bodyLen
    return enc.encode(`${len}${body}`)
  })
  return Buffer.concat(parts)
}

interface FixtureRelease { readonly baseUrl: string; readonly close: () => void; readonly digests: Record<string, string> }

function startReleaseServer(platform: string, overrides: {
  readonly fixtureTag?: string; readonly corruptAsset?: string; readonly omitSumFor?: string
  readonly extraFiles?: Record<string, Uint8Array>; readonly replaceAsset?: Record<string, Uint8Array>
} = {}): FixtureRelease {
  const fixtureTag = overrides.fixtureTag ?? "cached-runtime"
  const files: Record<string, Uint8Array> = {
    "norn-checker-wasm.tar.gz": makeTarGz({
      "norn_checker_wasm.js":
        'export function initSync() {}\n'
        + 'export function checkArtifactSet() { return JSON.stringify({ format: "norn-check/1", admitted: true, diagnostics: { diagnostics: [] }, receipt: null, receiptSha256: null }) }\n'
        + `export function version() { return JSON.stringify({ abi: "norn-checker-abi/2", fixture: ${JSON.stringify(fixtureTag)} }) }\n`,
      "norn_checker_wasm_bg.wasm": new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]),
      "package.json": '{"name":"@norn/checker-wasm","version":"0.1.0"}\n',
      LICENSE: "Apache-2.0\n",
      NOTICE: "Norn\n",
    }),
    [`norn-dev-host-${platform}.tar.gz`]: makeTarGz({
      "norn-dev-host": `#!/bin/sh\necho ${fixtureTag}-dev-host\n`,
      LICENSE: "Apache-2.0\n",
      NOTICE: "Norn\n",
    }),
    [`norn-${platform}.tar.gz`]: makeTarGz({
      norn: `#!/bin/sh\necho ${fixtureTag}-norn-cli\n`,
      LICENSE: "Apache-2.0\n",
      NOTICE: "Norn\n",
    }),
    ...overrides.extraFiles,
    ...overrides.replaceAsset,
  }
  const digests: Record<string, string> = {}
  const sumLines: string[] = []
  for (const [name, body] of Object.entries(files)) {
    const digest = sha256(body)
    digests[name] = digest
    if (name !== overrides.omitSumFor) sumLines.push(`${digest}  ${name}`)
  }
  if (overrides.corruptAsset && files[overrides.corruptAsset]) {
    const tampered = new Uint8Array(files[overrides.corruptAsset]!)
    tampered[tampered.length - 1] = (tampered[tampered.length - 1] ?? 0) ^ 0xff
    files[overrides.corruptAsset] = tampered
  }
  const sumsBytes = enc.encode(`${sumLines.join("\n")}\n`)
  const server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch(request) {
    const name = new URL(request.url).pathname.replace(/^\/+/, "")
    if (name === "SHA256SUMS") return new Response(sumsBytes)
    return files[name] ? new Response(files[name]) : new Response("not found", { status: 404 })
  } })
  return { baseUrl: `http://127.0.0.1:${server.port}`, close: () => server.stop(true), digests }
}

const LOOPBACK = ["localhost", "[::1]", "127.0.0.1"]
const destinations = Arbitrary.all({
  host: oneOf(literals(LOOPBACK), matching(/^[a-z][a-z0-9-]{0,10}\.example$/)),
  protocol: literals(["https", "http", "ftp"]),
  auth: oneOf(Arbitrary.Constant(""), Arbitrary.map(matching(/^[a-z]{1,8}:pwsecret[a-z0-9]{0,6}$/), user => `${user}@`)),
  suffix: oneOf(literals(["", "?", "#", "?querysecret#fragsecret"]), matching(/^\?querysecret[a-z0-9=&]{0,10}(#fragsecret[a-z]{0,4})?$/)),
  hops: between(1, 4),
})

test("every redirect and credential destination preserves transport policy and secret redaction", () => Effect.runPromise(checkProperty(
  "only credential-free https or loopback http destinations are fetchable and no error echoes a secret",
  destinations,
  ({ host, protocol, auth, suffix, hops }) => Effect.gen(function* () {
    const url = `${protocol}://${auth}${host}/path`
    const safe = !auth && (protocol === "https" || (protocol === "http" && LOOPBACK.includes(host)))
    assert(isFetchableUrl(url) === safe, url)
    assert.equal(credentialsAllowed(url + suffix), safe && !suffix)
    if (auth || suffix || protocol === "ftp") assert.throws(() => normalizeTargetUrl(url + suffix), error =>
      error instanceof Error && !/pwsecret|querysecret|fragsecret/.test(error.message))
    let calls = 0
    const result = fetchBounded("https://mirror.example/", 1024, 5000, () => Promise.resolve().then(() => {
      calls++
      return calls > hops ? new Response("ok") : new Response(null, { status: 302, headers: { location: calls === hops ? url : "/next" } })
    }))
    if (protocol === "https" && safe) assert.equal(new TextDecoder().decode(yield* Effect.promise(() => result)), "ok")
    else {
      yield* Effect.promise(() => assert.rejects(result, error => error instanceof Error && /refusing redirect/.test(error.message) && !error.message.includes("pwsecret")))
      assert.equal(calls, hops)
    }
  }),
  { runs: 150 },
)))

test("corruption or missing integrity for any release member prevents cache publication", () => withScratch(root => Effect.runPromise(checkProperty(
  "a release with any corrupt or unsummed member never reaches the cache",
  ["norn-checker-wasm.tar.gz", `norn-dev-host-${detectPlatform()}.tar.gz`, `norn-${detectPlatform()}.tar.gz`]
    .flatMap(asset => ["corruptAsset", "omitSumFor"].map(fault => ({ asset, fault }))),
  ({ asset, fault }) => Effect.acquireUseRelease(
    Effect.sync(() => startReleaseServer(detectPlatform(), { [fault]: asset })),
    server => Effect.promise(() => {
      const cacheDir = join(root, asset + fault)
      return assert.rejects(setupLocalRuntime({ baseUrl: server.baseUrl, cacheDir, platform: detectPlatform() }), /checksum/)
        .then(() => assert(!existsSync(cacheDir)))
    }),
    server => Effect.sync(() => server.close()),
  ),
))), 30_000)

const file = { name: "safe.txt", typeflag: "0", content: enc.encode("ok") }
const pax = { name: "PaxHeaders/a", typeflag: "x", content: encodePax([["path", file.name]]) }
const gnu = { name: "././@LongLink", typeflag: "L", content: enc.encode("../escape.txt\0") }
const KNOWN: RawEntry[][] = [
  [pax, gnu, file], [gnu, pax, file], [gnu, gnu, file], [pax, pax, file],
  [{ ...pax, content: encodePax([["path", "a"], ["path", "b"]]) }, file],
  [{ ...pax, typeflag: "g" }, file], [pax],
  [{ ...pax, content: encodePax([["size", "1024"]]) }, file],
]
const segment = matching(/^[a-z][a-z0-9._-]{0,8}$/)
const escaping = oneOf(
  Arbitrary.map(Arbitrary.all({ depth: between(1, 4), name: segment }), ({ depth, name }) => "../".repeat(depth) + name),
  Arbitrary.map(segment, name => "/" + name),
  Arbitrary.map(Arbitrary.all({ inner: segment, name: segment, depth: between(2, 4) }), ({ inner, name, depth }) => `${inner}/${"../".repeat(depth)}${name}`),
)
const attacks = oneOf<RawEntry[]>(
  constantFrom(KNOWN),
  Arbitrary.map(Arbitrary.all({ name: escaping, wrapped: Arbitrary.schema(Schema.Boolean) }), ({ name, wrapped }) => wrapped ? [pax, { ...file, name }] : [{ ...file, name }]),
  Arbitrary.map(Arbitrary.all({ typeflag: literals(["1", "2", "6"]), linkname: oneOf(Arbitrary.Constant(file.name), escaping) }), ({ typeflag, linkname }) => [{ name: "link", typeflag, linkname }]),
  Arbitrary.map(between(300, 4000), megabytes => [{ ...file, declaredSize: megabytes * 1024 * 1024 }]),
)

test("unsafe entries and ambiguous headers fail before any file is extracted", () => withScratch(root => Effect.runPromise(checkProperty(
  "an archive holding any unsafe entry extracts nothing",
  Arbitrary.all({ prefix: Arbitrary.schema(Schema.Boolean), attack: attacks }),
  ({ prefix, attack }) => Effect.sync(() => {
    const path = join(root, "attack.tar.gz")
    const dest = join(root, "dest")
    writeFileSync(path, makeRawTarGz([...(prefix ? [file] : []), ...attack]))
    assert.throws(() => extractArchive(path, dest, "attack.tar.gz"), /refusing|exceeds|PAX|GNU|orphaned/)
    assert(!existsSync(dest))
  }),
  { runs: 120 },
))))
