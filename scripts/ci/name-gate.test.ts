import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { dirname, join, resolve } from "node:path"
import {
  Arbitrary,
  Effect,
  Schema,
  between,
  checkContract,
  checkOracle,
  checkProperty,
  literals,
  matching,
  oneOf,
} from "../../tools/norn-ts/test/property.ts"
import { Result, currentEnv, mkdirSync, mkdtempSync, rmSync, runCapture, sha256Bytes, writeFileSync } from "./lib/runtime.ts"
import { RefusedError, Terms, decodeBlob, formatReport, scanPullRequest } from "./name-gate.ts"

const SCRIPT = resolve(import.meta.dir, "name-gate.ts")
const BOOL = Arbitrary.schema(Schema.Boolean)
const digest = (salt: string, kind: "cs" | "ci" | "wcs" | "wci", text: string) =>
  sha256Bytes(`${salt}\0${kind}\0${text}`).slice(0, 16)

function withTempDir<A, E>(prefix: string, use: (dir: string) => Effect.Effect<A, E>): Effect.Effect<A, E> {
  return Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(currentEnv().TMPDIR || "/tmp", prefix))),
    use,
    dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
  )
}

const isAsciiAlnum = (ch: string) => {
  const code = ch.charCodeAt(0)
  return (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122)
}

const lineAt = (text: string, offset: number) => {
  let line = 1
  for (let i = 0; i < offset; i += 1) if (text.charCodeAt(i) === 10) line += 1
  return line
}

const fullwidth = (text: string) =>
  [...text].map(ch => {
    const c = ch.charCodeAt(0)
    return c >= 0x21 && c <= 0x7e ? String.fromCharCode(c + 0xfee0) : ch
  }).join("")

const encodeUtf = (text: string, width: 2 | 4, le: boolean) => {
  const cps = width === 2 ? Array.from({ length: text.length }, (_, i) => text.charCodeAt(i)) : [...text].map(c => c.codePointAt(0)!)
  const out = new Uint8Array(cps.length * width)
  const view = new DataView(out.buffer)
  cps.forEach((cp, i) => (width === 2 ? view.setUint16(i * 2, cp, le) : view.setUint32(i * 4, cp, le)))
  return out
}

interface TermSet {
  readonly salt: string
  readonly ciWord: string
  readonly csWord: string
  readonly phraseA: string
  readonly phraseB: string
  readonly rawSub: string
  readonly rawWord: string
}

const buildTermsDoc = (s: TermSet) => ({
  format: "norn-name-gate/1",
  salt: s.salt,
  word_lengths: [1, 2],
  words: [
    { hash: digest(s.salt, "ci", s.ciWord), id: "W_CI" },
    { hash: digest(s.salt, "cs", s.csWord), id: "W_CS" },
    { hash: digest(s.salt, "ci", `${s.phraseA} ${s.phraseB}`), id: "W_PHRASE" },
  ],
  raw_anchors: [
    { first: s.rawSub[0]!, fold: true, word: false, length: s.rawSub.length },
    { first: s.rawWord[0]!, fold: true, word: true, length: s.rawWord.length },
  ],
  raw: [
    { hash: digest(s.salt, "ci", s.rawSub), id: "R_SUB" },
    { hash: digest(s.salt, "wci", s.rawWord), id: "R_WORD" },
  ],
})

function referenceScan(set: TermSet, rawInput: string): readonly (readonly [number, string])[] {
  const text = rawInput.normalize("NFKC")
  const hits: (readonly [number, string])[] = []
  const tokens = [...text.matchAll(/[a-z0-9]+/gi)].map(m => [m.index, m[0]] as const)
  for (let i = 0; i < tokens.length; i += 1) {
    const [offset, tok] = tokens[i]!
    if (tok.toLowerCase() === set.ciWord) hits.push([offset, "W_CI"])
    if (tok === set.csWord) hits.push([offset, "W_CS"])
    if (i + 1 < tokens.length && `${tok.toLowerCase()} ${tokens[i + 1]![1].toLowerCase()}` === `${set.phraseA} ${set.phraseB}`) {
      hits.push([offset, "W_PHRASE"])
    }
  }
  const lower = text.toLowerCase()
  for (let p = lower.indexOf(set.rawSub); p !== -1; p = lower.indexOf(set.rawSub, p + 1)) hits.push([p, "R_SUB"])
  for (let p = lower.indexOf(set.rawWord); p !== -1; p = lower.indexOf(set.rawWord, p + 1)) {
    const end = p + set.rawWord.length
    if (!(p > 0 && isAsciiAlnum(lower[p - 1]!)) && !(end < lower.length && isAsciiAlnum(lower[end]!))) hits.push([p, "R_WORD"])
  }
  const dedup = new Map<string, readonly [number, string]>()
  for (const [offset, id] of hits) {
    const line = lineAt(text, offset)
    dedup.set(`${line}\0${id}`, [line, id])
  }
  return [...dedup.values()].sort((a, b) => (a[0] !== b[0] ? a[0] - b[0] : a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0))
}

const termSetArb = Arbitrary.all({
  salt: matching(/^[a-z0-9-]{4,10}$/),
  ciWord: matching(/^z[a-z]{4,7}$/),
  csWord: matching(/^Q[A-Z]{2,4}$/),
  phraseA: matching(/^v[a-z]{4,6}$/),
  phraseB: matching(/^h[a-z]{4,6}$/),
  rawSub: matching(/^s[a-z]{3,5}-[a-z]{3,5}$/),
  rawWord: matching(/^o[a-z]{3,5}-[a-z]{3,5}$/),
})

const cleanFiller = matching(/^[a-f]{3,6} [g-m]{3,6}$/)
const fragmentKind = literals([
  "filler", "ci-hit", "ci-fullwidth", "ci-glued", "cs-hit", "cs-wrong-case",
  "phrase-space", "phrase-newline", "phrase-glued", "raw-sub-embedded",
  "raw-word-hit", "raw-word-glued-left", "raw-word-glued-right",
])

function renderFragment(s: TermSet, kind: string, filler: string, upper: boolean): string {
  const up = (v: string) => (upper ? v.toUpperCase() : v)
  const map: Readonly<Record<string, string>> = {
    "ci-hit": `alpha ${up(s.ciWord)} beta`,
    "ci-fullwidth": `alpha ${fullwidth(s.ciWord)} beta`,
    "ci-glued": `${s.ciWord}ian`,
    "cs-hit": `prefix ${s.csWord} suffix`,
    "cs-wrong-case": `prefix ${s.csWord.toLowerCase()} suffix`,
    "phrase-space": `before ${up(s.phraseA)}   ${s.phraseB} after`,
    "phrase-newline": `before ${s.phraseA}\n${up(s.phraseB)} after`,
    "phrase-glued": `${s.phraseA}-${s.phraseB}side`,
    "raw-sub-embedded": `xx${up(s.rawSub)}yy`,
    "raw-word-hit": `see (${up(s.rawWord)})!`,
    "raw-word-glued-left": `x${s.rawWord}`,
    "raw-word-glued-right": `${s.rawWord}s`,
  }
  return map[kind] ?? filler
}

const casing = literals(["as-is", "lower", "upper"])
const footerLead = literals(["", "  ", "\u{1F916} ", "> ", "- "])
const footerVerb = literals(["Generated with", "Generated by", "Generated using", "Created with", "Created by", "Created using"])
const toolName = literals(["Cla" + "ude", "Co" + "dex", "Cur" + "sor", "Cop" + "ilot", "AI"])
const sentenceFooter = literals([
  "Gener" + "ated with Cur" + "sor for this change.", "Gener" + "ated by Cur" + "sor Agent", "Cre" + "ated with Cur" + "sor.",
  "Gener" + "ated by Cur" + "sor with AI assistance.", "Gener" + "ated with Cur" + "sor agent.",
  "Gener" + "ated with Cur" + "sor using the command line.", "Gener" + "ated by cur" + "sor with AI assistance.",
  "gener" + "ated by Cur" + "sor with AI assistance.", "cre" + "ated with Cur" + "sor agent.", "gener" + "ated by cur" + "sor with AI assistance.",
  "Gener" + "ated with cur" + "sor agent.", "Gener" + "ated by Cur" + "sor pagination.",
  "Gener" + "ated by cur" + "sor", "Gener" + "ated with Cla" + "ude via the command line", "Gener" + "ated with AI assistance",
])
const attributionArb = oneOf(sentenceFooter, Arbitrary.map(
  Arbitrary.all({
    casing,
    text: oneOf(
      Arbitrary.map(
        Arbitrary.all({ lead: footerLead, key: literals(["Co-Auth" + "ored-By", "Assis" + "ted-by"]), gap: literals(["", " "]), who: matching(/^[A-Z][a-z]{2,8}$/) }),
        ({ lead, key, gap, who }) => `${lead}${key}${gap}: ${who} <${who}@example.invalid>`,
      ),
      Arbitrary.map(
        Arbitrary.all({ lead: footerLead, verb: footerVerb, tool: toolName, wrap: literals(["plain", "bold", "code", "link", "html", "comment", "after-text"]) }),
        ({ lead, verb, tool, wrap }) => {
          const forms: Readonly<Record<string, string>> = {
            plain: `${verb} ${tool}`, bold: `**${verb} ${tool}**`, code: `${verb} ${tool} Code.`,
            link: `${verb} [${tool} Code](https://example.invalid)`, html: `<sub>${verb} ${tool}</sub>`,
            comment: `<!-- ${verb} ${tool} -->`, "after-text": `see above <!-- ${verb} ${tool} Code -->`,
          }
          return `${lead}${forms[wrap] ?? ""}`
        },
      ),
      literals(["<nore" + "ply@anth" + "ropic.com>", "nore" + "ply@op" + "enai.com"]),
    ),
  }),
  ({ casing, text }) => (casing === "lower" ? text.toLowerCase() : casing === "upper" ? text.toUpperCase() : text),
))

const proseArb = literals([
  "Gener" + "ated by cur" + "sor pagination.", "Cre" + "ated using cur" + "sor positions",
  "generated by scripts/ci/moon-crates.ts", "gener" + "ated with aide", "gener" + "ated by cur" + "sory review",
  "rows gener" + "ated by cur" + "sor", "content gener" + "ated by AI agents", "gener" + "ated by cur" + "sor pagination",
  "a report cre" + "ated with AI", "the row is gener" + "ated using co" + "dex numbers", "names the assis" + "ted-by: field",
  "co-auth" + "ored by two people", "nore" + "ply@example.com", "nore" + "ply@op" + "enai.company",
])

const secretCaseArb = oneOf(
  Arbitrary.map(Arbitrary.all({ p: literals(["AK" + "IA", "AS" + "IA"]), b: matching(/^[A-Z0-9]{16}$/) }), ({ p, b }) => ({
    payload: `${p}${b.endsWith("EXAMPLE") ? `${b.slice(0, 15)}9` : b}`,
    expected: "secret-aws-access-key" as string | null,
  })),
  Arbitrary.map(Arbitrary.all({ k: literals(["p", "o", "u", "s", "r"]), b: matching(/^[A-Za-z0-9]{36,42}$/) }), ({ k, b }) => ({
    payload: `${"gh"}${k}_${b}`,
    expected: "secret-github-token" as string | null,
  })),
  Arbitrary.map(matching(/^[A-Za-z0-9_]{40,46}$/), b => ({ payload: `${"github"}_${"pat"}_${b}`, expected: "secret-github-pat" as string | null })),
  Arbitrary.map(literals(["", "RSA ", "EC ", "OPENSSH "]), k => ({ payload: `${"-----BE"}${"GIN "}${k}${"PRIVATE KEY-----"}`, expected: "secret-private-key" as string | null })),
  Arbitrary.map(Arbitrary.all({ k: literals(["a", "b", "p", "r", "s"]), b: matching(/^[A-Za-z0-9-]{12,18}$/) }), ({ k, b }) => ({
    payload: `${"xox"}${k}-${b}`,
    expected: "secret-slack-token" as string | null,
  })),
  Arbitrary.map(matching(/^[A-Za-z0-9_-]{22,28}$/), b => ({ payload: `${"sk-"}${"ant-"}${b}`, expected: "secret-anthropic-key" as string | null })),
  Arbitrary.map(Arbitrary.all({ p: literals(["", "proj-"]), b: matching(/^[A-Za-z0-9]{32,38}$/) }), ({ p, b }) => ({
    payload: `${"sk-"}${p}${b}`,
    expected: "secret-openai-key" as string | null,
  })),
  Arbitrary.map(matching(/^[A-Za-z0-9_-]{35}$/), b => ({ payload: `${"AI"}${"za"}${b}`, expected: "secret-google-api-key" as string | null })),
  Arbitrary.map(Arbitrary.all({ p: literals(["sk", "rk"]), b: matching(/^[A-Za-z0-9]{18,24}$/) }), ({ p, b }) => ({
    payload: `${p}_${"li"}${"ve"}_${b}`,
    expected: "secret-stripe-live-key" as string | null,
  })),
  Arbitrary.map(Arbitrary.all({ h: matching(/^[A-Za-z0-9_-]{10,14}$/), p: matching(/^[A-Za-z0-9_-]{10,14}$/), s: matching(/^[A-Za-z0-9_-]{32,36}$/) }), ({ h, p, s }) => ({
    payload: `${"ey"}${"J"}${h}.${"ey"}${"J"}${p}.${s}`,
    expected: "secret-bearer-jwt" as string | null,
  })),
  Arbitrary.map(Arbitrary.all({ a: literals(["lead", "owner", "coordinator"]), n: literals(["rul" + "ing", "dec" + "ision", "quo" + "te"]) }), ({ a, n }) => ({
    payload: `${a} ${n}`,
    expected: "residue-ruling" as string | null,
  })),
  Arbitrary.map(literals(["Code" + "Rabbit", "Gre" + "ptile"]), payload => ({
    payload, expected: "residue-reviewer" as string | null,
  })),
  Arbitrary.map(oneOf(matching(/^[A-Z][A-Z0-9]{0,5}$/), matching(/^D[0-9]{2,3}$/)), tag => ({
    payload: "la" + "ne-" + tag, expected: "residue-lane" as string | null,
  })),
  Arbitrary.map(proseArb, payload => ({ payload, expected: null as string | null })),
  Arbitrary.map(literals(["this", "next", "a later"]), prefix => ({
    payload: prefix + " slice", expected: "residue-slice" as string | null,
  })),
  Arbitrary.map(between(10, 999), n => ({ payload: "D" + n, expected: "residue-decision-id" as string | null })),
  Arbitrary.map(between(1, 99), n => ({ payload: `${"r"}${"ound"} ${n}`, expected: "residue-round" as string | null })),
  Arbitrary.map(Arbitrary.all({ n: between(1, 9), tag: matching(/^[A-Z]{2,4}$/), k: between(1, 9) }), ({ n, tag, k }) => ({
    payload: `${"T"}${n}-${tag}-${k}`,
    expected: "residue-task-id" as string | null,
  })),
  Arbitrary.map(matching(/^[0-9a-f]{32}$/), hex => ({ payload: `${"acc"}${"ounts/"}${hex}`, expected: "residue-cloudflare-account" as string | null })),
  Arbitrary.map(matching(/^[A-Z0-9]{9}$/), mid => ({ payload: `${"AK"}${"IA"}${mid}${"EXAMPLE"}`, expected: null as string | null })),
  Arbitrary.map(between(10, 99), n => ({ payload: `const ${"D"}${n}: Decimal = dec!(${n});`, expected: null as string | null })),
  Arbitrary.map(cleanFiller, text => ({ payload: text, expected: null as string | null })),
)

const malformedDocArb = oneOf<unknown>(
  Arbitrary.Constant({}),
  Arbitrary.Constant(null),
  Arbitrary.schema(Schema.Finite),
  Arbitrary.map(matching(/^[a-z]{1,8}$/), fmt => ({ format: fmt, salt: "s" })),
  Arbitrary.Constant({ format: "norn-name-gate/1", salt: "" }),
  Arbitrary.Constant({ format: "norn-name-gate/1", salt: 42 }),
  Arbitrary.map(literals([0, -1, 1.5, "bad"]), badLen => ({ format: "norn-name-gate/1", salt: "s", word_lengths: [badLen] })),
  Arbitrary.Constant({ format: "norn-name-gate/1", salt: "s", words: [{ hash: "abcd" }] }),
  Arbitrary.Constant({ format: "norn-name-gate/1", salt: "s", raw: [{ id: "R1" }] }),
  Arbitrary.map(literals([0, -3, 2.5]), badLen => ({ format: "norn-name-gate/1", salt: "s", raw_anchors: [{ first: "a", fold: true, word: false, length: badLen }] })),
  Arbitrary.Constant({ format: "norn-name-gate/1", salt: "s", raw_anchors: [{ fold: true, word: false, length: 4 }] }),
)

describe("name-gate", () => {
  test("only the exact trailing review summary framing is metadata", async () => {
    const terms = await Effect.runPromise(Terms.parse({ format: "norn-name-gate/1", salt: "test" }))
    const brand = "Code" + "Rabbit"
    const service = brand.toLowerCase()
    const start = `<!-- This is an auto-generated comment: release notes by ${service}.ai -->`
    const stamp = `<!-- ${service}-ai-generated:v1 -->`
    const heading = `## Summary by ${brand}`
    const entry = "* Added scoped retrieval."
    const end = `<!-- end of auto-generated comment: release notes by ${service}.ai -->`
    for (const newline of ["\n", "\r\n"]) {
      for (let mask = 0; mask < 16; mask++) {
        const block = [start, stamp, heading, entry, end]
          .map((line, i) => mask & (1 << i) ? line + newline : line).join(newline)
        const body = "Description" + newline + block
        const row = body.split(newline).indexOf(entry) + 2
        assert.equal(terms.scan(body).length, 4)
        assert.deepEqual(scanPullRequest(terms, "Title", body), [])
        assert.deepEqual(scanPullRequest(terms, brand, body), [[1, "residue-reviewer"]])
        assert.deepEqual(scanPullRequest(terms, "Title", body.replace("Description", brand)), [[2, "residue-reviewer"]])
        assert.deepEqual(scanPullRequest(terms, "Title", body.replace("Added", brand)), [[row, "residue-reviewer"]])
        assert.deepEqual(scanPullRequest(terms, "Title", body.replace("Added", "D" + "123")), [[row, "residue-decision-id"]])
        for (const broken of [
          body + " extra", body.replace(":v1", ":v2"), body + newline + block, body.slice(0, -4),
          body.replace(entry, ""), body.replace(stamp, "extra" + newline + stamp), body.replace(heading, heading + " extra"),
        ]) {
          assert.deepEqual(scanPullRequest(terms, "Title", broken), terms.scan(`Title\n${broken}\n`))
        }
      }
    }
  })

  test("attribution is refused in titles, bodies and commit messages", () =>
    Effect.runPromise(checkProperty(
      "an attribution line is reported on its own line, and prose that names a tool is not",
      Arbitrary.all({ mark: attributionArb, before: Arbitrary.array(oneOf(cleanFiller, proseArb), { minLength: 0, maxLength: 3 }), title: oneOf(cleanFiller, proseArb) }),
      ({ mark, before, title }) =>
        Effect.gen(function* () {
          const terms = yield* Terms.parse({ format: "norn-name-gate/1", salt: "test" })
          const body = [...before, mark].join("\n")
          assert.deepEqual(terms.scan(body), [[before.length + 1, "residue-attribution"]])
          assert.deepEqual(scanPullRequest(terms, title, body), [[before.length + 2, "residue-attribution"]])
          assert.deepEqual(scanPullRequest(terms, mark, before.join("\n")), [[1, "residue-attribution"]])
          assert.deepEqual(scanPullRequest(terms, title, before.join("\n")), [])
        }),
      { runs: 300 },
    )))

  test("long filler never hides a secret or an attribution line", () =>
    Effect.runPromise(checkProperty(
      "a key and a trailer after a long run of separators are both reported, and eight times the filler never costs like a quadratic scan",
      [["\r", 5_000], ["\u2028", 5_000], ["-", 50_000]] as const,
      ([filler, count]) =>
        Effect.gen(function* () {
          const terms = yield* Terms.parse({ format: "norn-name-gate/1", salt: "test" })
          const key = "AK" + "IA" + "Q3EGRIJ7ZK2MNB4X"
          const trailer = "Co-Auth" + "ored-By: Someone <someone@example.invalid>"
          const cost = (size: number) => {
            const lead = filler.repeat(size)
            const started = performance.now()
            assert.deepEqual(terms.scan(lead + key), [[1, "secret-aws-access-key"]])
            assert.deepEqual(terms.scan([lead, key, trailer].join("\n")), [[2, "secret-aws-access-key"], [3, "residue-attribution"]])
            return performance.now() - started
          }
          const rounds = Array.from({ length: 7 }, () => [cost(count), cost(count * 8)] as const)
          const growth = Math.min(...rounds.map(([, large]) => large)) / Math.min(...rounds.map(([small]) => small))
          assert(growth < 24, `eight times the filler took ${growth.toFixed(1)} times as long`)
        }),
    )))

  test("word phrases and raw anchors follow the reference matcher without leaking text", () =>
    Effect.runPromise(checkOracle(
      "hashed term scanning matches direct reference scanning across case, boundaries, separators and NFKC",
      Arbitrary.all({
        set: termSetArb,
        lines: Arbitrary.array(Arbitrary.all({ kind: fragmentKind, filler: cleanFiller, upper: BOOL }), { minLength: 1, maxLength: 6 }),
      }),
      {
        oracle: ({ set, lines }) => Effect.sync(() => referenceScan(set, lines.map(l => renderFragment(set, l.kind, l.filler, l.upper)).join("\n"))),
        subject: ({ set, lines }) =>
          Effect.gen(function* () {
            const terms = yield* Terms.parse(buildTermsDoc(set))
            const hits = terms.scan(lines.map(l => renderFragment(set, l.kind, l.filler, l.upper)).join("\n"))
            const report = formatReport("text", hits).join("\n").toLowerCase()
            for (const secret of [set.ciWord, set.csWord, set.phraseA, set.phraseB, set.rawSub, set.rawWord]) {
              assert(!report.includes(secret.toLowerCase()))
            }
            return hits
          }),
      },
      { runs: 120 },
    )))

  test("built-in secret and residue detectors catch generated classes and spare clean controls", () =>
    Effect.runPromise(checkProperty(
      "every secret or residue class is caught on its exact line without leaking matched content",
      Arbitrary.all({
        salt: matching(/^[a-z0-9]{4,8}$/),
        beforeLines: Arbitrary.array(cleanFiller, { minLength: 0, maxLength: 3 }),
        afterLines: Arbitrary.array(cleanFiller, { minLength: 0, maxLength: 2 }),
        sample: secretCaseArb,
      }),
      ({ salt, beforeLines, afterLines, sample }) =>
        Effect.gen(function* () {
          const terms = yield* Terms.parse({ format: "norn-name-gate/1", salt })
          const hits = terms.scan([...beforeLines, `prefix ${sample.payload} suffix`, ...afterLines].join("\n"))
          if (sample.expected === null) {
            assert.deepEqual(hits, [])
          } else {
            const expected = new Set([sample.expected])
            if (/\bD[0-9]{2,3}\b/.test(sample.payload)) expected.add("residue-decision-id")
            assert.deepEqual(hits, [...expected].sort().map(id => [beforeLines.length + 1, id]))
            assert(!formatReport("text", hits).join("\n").includes(sample.payload))
          }
        }),
      { runs: 150 },
    )))

  test("decodeBlob recovers embedded terms across Unicode BOMs and binary runs", () =>
    Effect.runPromise(checkProperty(
      "private terms survive UTF-8/16/32 BOMs and binary Latin-1 or UTF-16LE/BE embedding",
      Arbitrary.all({
        salt: matching(/^[a-z0-9]{4,8}$/),
        wordA: matching(/^z[a-z]{4,7}$/),
        wordB: matching(/^v[a-z]{4,7}$/),
        encoding: literals(["utf8", "utf8-bom", "utf16le-bom", "utf16be-bom", "utf32le-bom", "utf32be-bom", "bin-latin1", "bin-utf16le", "bin-utf16be"]),
        padLen: between(2, 6),
      }),
      ({ salt, wordA, wordB, encoding, padLen }) =>
        Effect.gen(function* () {
          const phrase = `${wordA} ${wordB}`
          const terms = yield* Terms.parse({
            format: "norn-name-gate/1",
            salt,
            word_lengths: [2],
            words: [{ hash: digest(salt, "ci", phrase), id: "BIN_TERM" }],
          })
          const utf8 = new TextEncoder().encode(phrase)
          const nul = new Uint8Array(padLen).fill(0)
          const hi = new Uint8Array(padLen).fill(0xff)
          const encoded: Readonly<Record<typeof encoding, Uint8Array>> = {
            utf8,
            "utf8-bom": new Uint8Array([0xef, 0xbb, 0xbf, ...utf8]),
            "utf16le-bom": new Uint8Array([0xff, 0xfe, ...encodeUtf(phrase, 2, true)]),
            "utf16be-bom": new Uint8Array([0xfe, 0xff, ...encodeUtf(phrase, 2, false)]),
            "utf32le-bom": new Uint8Array([0xff, 0xfe, 0x00, 0x00, ...encodeUtf(phrase, 4, true)]),
            "utf32be-bom": new Uint8Array([0x00, 0x00, 0xfe, 0xff, ...encodeUtf(phrase, 4, false)]),
            "bin-latin1": new Uint8Array([...nul, 0x01, ...utf8, 0x00, ...hi]),
            "bin-utf16le": new Uint8Array([...hi, 0x00, ...encodeUtf(phrase, 2, true), 0x00, ...hi]),
            "bin-utf16be": new Uint8Array([...hi, 0x00, ...encodeUtf(phrase, 2, false), 0x00, ...hi]),
          }
          assert(terms.scan(decodeBlob(encoded[encoding])).some(([, id]) => id === "BIN_TERM"))
        }),
      { runs: 100 },
    )))

  test("Terms.parse fails closed on malformed terms documents", () =>
    Effect.runPromise(checkProperty(
      "any invalid format, missing salt or malformed entry yields RefusedError",
      malformedDocArb,
      doc =>
        Effect.gen(function* () {
          const outcome = yield* Effect.result(Terms.parse(doc))
          assert(Result.isFailure(outcome) && outcome.failure instanceof RefusedError)
        }),
      { runs: 100 },
    )))

  test("changed and tree enforce committed path and blob screening without leaking matched text", () =>
    Effect.runPromise(checkContract(
      "changed flags only dirty committed paths and blobs in range and tree refuses corrupt terms",
      Arbitrary.all({
        salt: matching(/^[a-z0-9]{4,8}$/),
        pathWord: matching(/^z[a-z]{5,8}$/),
        bodyWord: matching(/^q[a-z]{5,8}$/),
        dirtyPath: BOOL,
        dirtyText: BOOL,
        dirtyBin: BOOL,
        mode: literals(["changed", "empty-range", "tree", "corrupt-tree"]),
      }),
      input =>
        withTempDir("norn-name-gate-prop-", root =>
          Effect.gen(function* () {
            const doc = {
              format: "norn-name-gate/1",
              salt: input.salt,
              word_lengths: [1],
              words: [
                { hash: digest(input.salt, "ci", input.pathWord), id: "T_PATH" },
                { hash: digest(input.salt, "ci", input.bodyWord), id: "T_BODY" },
              ],
            }
            mkdirSync(join(root, ".github"), { recursive: true })
            writeFileSync(join(root, ".github/name-gate.json"), JSON.stringify(doc), "utf8")
            const git = (args: readonly string[]) =>
              runCapture(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { cwd: root })
            assert.equal((yield* git(["init", "-q", "-b", "main"])).exitCode, 0)
            writeFileSync(join(root, "README.md"), "clean\n", "utf8")
            assert.equal((yield* git(["add", "-A"])).exitCode, 0)
            assert.equal((yield* git(["commit", "-q", "-m", "base"])).exitCode, 0)
            const base = (yield* git(["rev-parse", "HEAD"])).stdout.trim()

            const files: (readonly [string, string | Uint8Array])[] = [["crates/clean.rs", "// clean\n"]]
            if (input.dirtyPath) files.push([`docs/${input.pathWord}.md`, "clean\n"])
            if (input.dirtyText) files.push(["notes/body.txt", `line1\n${input.bodyWord.toUpperCase()}\n`])
            if (input.dirtyBin) files.push(["assets/blob.bin", new Uint8Array([0x00, 0x01, ...new TextEncoder().encode(input.bodyWord), 0x00, 0xff])])
            for (const [rel, body] of files) {
              const target = join(root, rel)
              mkdirSync(dirname(target), { recursive: true })
              writeFileSync(target, body)
            }
            assert.equal((yield* git(["add", "-A"])).exitCode, 0)
            assert.equal((yield* git(["commit", "-q", "-m", "head"])).exitCode, 0)
            const head = (yield* git(["rev-parse", "HEAD"])).stdout.trim()

            if (input.mode === "corrupt-tree") writeFileSync(join(root, ".github/name-gate.json"), "{}", "utf8")
            const args =
              input.mode === "changed" ? ["changed", "--base", base, "--rev", head]
                : input.mode === "empty-range" ? ["changed", "--base", head, "--rev", head]
                  : ["tree"]
            return yield* runCapture(["bun", SCRIPT, "--root", root, ...args], { cwd: root })
          }),
        ),
      (input, out) =>
        Effect.sync(() => {
          const anyDirty = input.dirtyPath || input.dirtyText || input.dirtyBin
          if (input.mode === "corrupt-tree") {
            assert.equal(out.exitCode, 2)
            return
          }
          if (input.mode === "empty-range") {
            assert.equal(out.exitCode, 0)
            return
          }
          assert.equal(out.exitCode, anyDirty ? 1 : 0)
          assert(!out.stderr.toLowerCase().includes(input.bodyWord))
          assert(!out.stderr.includes("crates/clean.rs"))
          assert.equal(out.stderr.includes(`docs/${input.pathWord}.md (path):0: matches private term T_PATH`), input.dirtyPath)
          assert.equal(out.stderr.includes("notes/body.txt:2: matches private term T_BODY"), input.dirtyText)
          assert.equal(out.stderr.includes("assets/blob.bin:1: matches private term T_BODY"), input.dirtyBin)
        }),
      { runs: 12 },
    )))
})
