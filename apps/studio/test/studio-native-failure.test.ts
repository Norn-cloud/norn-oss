import { test } from "bun:test"
import assert from "node:assert/strict"
import { environment } from "../../../tools/norn-ts/src/environment.ts"
import { Arbitrary, Effect, between, checkProperty, literals } from "../../../tools/norn-ts/test/property.ts"
import { nativeFailure } from "../scripts/studio-native-failure.ts"
import { DefinitionsBusy, cellRefusal, publicationFailure, recheckReview } from "../scripts/studio-release-refusal.ts"
import type { Preview } from "../scripts/studio-store.ts"

const raisedCases = Math.max(0, Number.parseInt(environment("NORN_TS_PROPERTY_CASES").NORN_TS_PROPERTY_CASES ?? "", 10) || 0)
const bytes = (text: string) => new TextEncoder().encode(text)
const detail = (failure: Error) => failure.cause instanceof Error ? failure.cause.message : ""
const tagged = (tag: string) => Arbitrary.map(between(100_000_000, 999_999_999), n => tag + n + tag)
const word = tagged("w")
const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, check: (value: A) => void | Promise<void>, runs = 100) =>
  checkProperty(name, inputs, value => Effect.promise(async () => check(value)), { runs, seed: name })
const named = ["defs.live_data_refused", "defs.migration_refused", "defs.stale", "defs.busy", "defs.set_too_large"]
const preview = (snapshot: string, version: number): Preview => ({ digest: snapshot, groups: [], details: [], binding: snapshot, impactContext: snapshot, artifacts: "[]",
  plan: { baseVersion: version, nextVersion: version + 1, unchanged: false, added: [], changed: [], newObjectTypes: [], receiptSha256: snapshot, impactSnapshot: snapshot, diagnostics: [] } })

test("a failed native command says how it ended and what it printed, and hides secrets", () => Effect.runPromise(Effect.all([
  law("a process ending is told apart from a refusal", Arbitrary.all({ end: literals(["timeout", "signal", "exit"]), exit: between(1, 125),
    signal: literals(["TERM", "KILL"]), out: word, err: word }), ({ end, exit, signal, out, err }) => {
      const script = "printf %s " + out + "; printf %s " + err + " >&2; " +
        (end === "timeout" ? "exec sleep 5" : end === "signal" ? "kill -" + signal + " $$" : "exit " + exit)
      const limit = end === "timeout" ? 500 : 4000
      const failure = nativeFailure("check", Bun.spawnSync(["sh", "-c", script], { timeout: limit }), limit, {})
      assert.equal(failure.message, end === "timeout" ? "Native admission timed out after 0.5 s"
        : end === "signal" ? "Native admission stopped by SIG" + signal : "Native admission refused")
      assert.equal(detail(failure), "norn check: exit " + (end === "exit" ? exit : "none") + ", signal " +
        (end === "exit" ? "none" : end === "signal" ? "SIG" + signal : "SIGTERM") + "\nstderr: " + err + "\nstdout: " + out)
    }, 24),
  law("a refusal keeps its code in the message wherever it is printed", Arbitrary.all({ status: between(400, 599), code: word, text: word,
    before: between(0, 5000), after: between(0, 5000), stream: literals(["stdout", "stderr"]) }), ({ status, code, text, before, after, stream }) => {
      const refusal = "refused (" + status + ") studio." + code + ": " + text
      const output = ".".repeat(before) + refusal + ".".repeat(after)
      const failure = nativeFailure("perform", { exitCode: 1, stdout: bytes(""), stderr: bytes(""), [stream]: bytes(output) }, 1, {})
      assert.equal(failure.message, "Native admission refused (studio." + code + ")")
      if (output.length <= 2000) {
        assert(detail(failure).endsWith(stream + ": " + output))
        assert(Bun.inspect(failure).includes(output))
      }
    }),
  law("secrets never appear, other values stay and long output keeps both ends", Arbitrary.all({ secret: tagged("s"), open: tagged("o"), first: tagged("f"), last: tagged("l"),
    name: literals(["GH_TOKEN", "ADMIN_PASSWORD", "client_secret", "SERVICE_API_KEY", "SERVICE_API_KEYS", "API_KEY2", "PRIVATE_KEYS", "ACCESS_KEY3", "APIKEY", "NORN_CHECKPOINT_KEY", "GITHUB_PAT", "SIGNING_PASSPHRASE",
      "DATABASE_URL", "SESSION_COOKIE", "Bearer", "bearer"]),
    plain: literals(["HOME", "PATH", "KEYBOARD", "NORN_PATH"]), split: between(0, 11), code: literals(["", "\x1b[31m", "\x1b[0;1m", "\x1b[38:5:1m", "\x1b]8;;x\x07", "\x07"]),
    size: literals([0, 6000]), at: between(0, 6000) }),
    ({ secret, open, first, last, name, plain, split, code, size, at }) => {
      const inline = name.toLowerCase() === "bearer"
      const gap = Math.min(at, size)
      const output = first + " " + open + " " + ".".repeat(gap) + (inline ? " " + name + " " : "") + secret.slice(0, split) + code + secret.slice(split) +
        " " + ".".repeat(size - gap) + last
      const failure = nativeFailure("check", { exitCode: 1, stdout: bytes(output), stderr: bytes(output) }, 1,
        { [plain]: open, ...(inline ? {} : { [name]: secret }) })
      const shown = failure.message + detail(failure)
      assert(!shown.includes(secret))
      assert(!/[\x00-\x09\x0b-\x1f\x7f]/.test(shown))
      assert(shown.length < 4300)
      for (const kept of [first, open, last]) assert.equal(shown.split(kept).length, 3)
      if (!size) assert.equal(shown.split("[hidden]").length, 3)
    }, 300),
  law("overlapping and repeated secrets hide every part and keep the text around them", Arbitrary.all({ head: tagged("h"), shared: tagged("m"), tail: tagged("t"),
    first: tagged("f"), last: tagged("l"), extra: between(0, 20), swapped: literals([true, false]), repeats: between(1, 3) }),
    ({ head, shared, tail, first, last, extra, swapped, repeats }) => {
      const left = "x".repeat(extra) + head + shared, right = shared + tail
      const output = Array(repeats).fill(first + " " + left + tail + " " + last).join("\n")
      const failure = nativeFailure("check", { exitCode: 1, stdout: bytes(output), stderr: bytes(output) }, 1,
        swapped ? { FIRST_TOKEN: right, SECOND_TOKEN: left } : { FIRST_TOKEN: left, SECOND_TOKEN: right })
      const kept = Array(repeats).fill(first + " [hidden] " + last).join("\n")
      assert.equal(detail(failure), "norn check: exit 1, signal none\nstderr: " + kept + "\nstdout: " + kept)
    }),
  law("repeated bearer words hide every token and long gaps stay fast", Arbitrary.all({ secret: tagged("s"), first: tagged("f"), last: tagged("l"),
    words: Arbitrary.array(literals(["Bearer", "bearer", "BEARER"]), { minLength: 1, maxLength: 4 }), gap: literals([1, 80_000]) }),
    ({ secret, first, last, words, gap }) => {
      const output = first + " ".repeat(gap) + words.join(" ") + " ".repeat(gap) + secret + " " + last
      const began = performance.now()
      const shown = detail(nativeFailure("check", { exitCode: 1, stdout: bytes(output), stderr: bytes("") }, 1, {}))
      const elapsed = performance.now() - began
      assert(elapsed < 200, "Hiding secrets took " + Math.round(elapsed) + " ms")
      assert(!shown.includes(secret))
      assert(shown.endsWith(" [hidden] " + last))
      if (gap === 1) assert(shown.endsWith(first + " " + words[0] + " [hidden]".repeat(words.length) + " " + last))
    }, 20),
])), 30_000 + raisedCases * 1000)

test("a refused definition change says why and only a busy cell keeps the review", () => Effect.runPromise(Effect.all([
  law("each named refusal has one sentence of its own and other refusals show the cell's words only outside a review",
    Arbitrary.all({ code: literals(named), other: literals(named), unknown: word, text: word, reviewed: literals([true, false]) }),
    ({ code, other, unknown, text, reviewed }) => {
      const known = cellRefusal({ code, message: text }, reviewed)
      assert.equal(known.message, cellRefusal({ code }, !reviewed).message)
      assert.equal(known.message === cellRefusal({ code: other }, reviewed).message, code === other)
      assert.equal(known instanceof DefinitionsBusy, code === "defs.busy")
      const rest = cellRefusal({ code: unknown, message: text }, reviewed)
      assert.equal(rest.message.includes(text), !reviewed)
      assert.equal(rest instanceof DefinitionsBusy, false)
      assert.notEqual(rest.message, known.message)
    }),
  law("a review stays after the same plan or a busy cell and goes after any other answer",
    Arbitrary.all({ actor: word, other: word, snapshot: word, version: between(1, 1000), change: between(1, 9), replaced: literals([true, false]),
      answer: literals(["same", "changed", "offline", ...named]) }),
    async ({ actor, other, snapshot, version, change, replaced, answer }) => {
      const held = preview(snapshot, version), newer = preview(snapshot, version), untouched = preview(snapshot, version)
      const previews = new Map([[actor, held], [other + "x", untouched]])
      await recheckReview(previews, actor, held, async (operation, artifacts, base, pin) => {
        assert.deepEqual([operation, artifacts, base, pin], ["plan", held.artifacts, version, { impactContext: snapshot, expectedSnapshot: snapshot }])
        if (replaced) previews.set(actor, newer)
        if (answer === "offline") throw Error(answer)
        if (named.includes(answer)) throw cellRefusal({ code: answer }, true)
        return { ...structuredClone(held.plan), nextVersion: held.plan.nextVersion + (answer === "changed" ? change : 0) }
      })
      assert.equal(previews.get(actor), replaced ? newer : answer === "same" || answer === "defs.busy" ? held : undefined)
      assert.equal(previews.get(other + "x"), untouched)
    }, 300),
  law("a failed publication keeps the review and names the reason only for a busy cell or too large definitions",
    Arbitrary.all({ actor: word, snapshot: word, version: between(1, 1000), code: literals([...named, "offline"]) }),
    ({ actor, snapshot, version, code }) => {
      const held = preview(snapshot, version), untouched = preview(snapshot, version)
      const previews = new Map([[actor, held], [actor + "x", untouched]])
      const error = code === "offline" ? Error(snapshot) : cellRefusal({ code }, true)
      const failure = publicationFailure(previews, actor, error), busy = code === "defs.busy"
      const named = busy || code === "defs.set_too_large"
      assert.equal(previews.get(actor), busy ? held : undefined)
      assert.equal(previews.get(actor + "x"), untouched)
      assert.equal(failure === error, named)
      assert(named || !failure.message.includes(error.message))
      assert.match(failure.message, /draft is (?:saved|still available)/)
    }),
])), 30_000 + raisedCases * 1000)
