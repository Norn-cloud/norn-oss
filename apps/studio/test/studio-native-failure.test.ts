import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, between, checkProperty, literals } from "../../../tools/norn-ts/test/property.ts"
import { nativeFailure } from "../scripts/studio-native-failure.ts"

const bytes = (text: string) => new TextEncoder().encode(text)
const detail = (failure: Error) => failure.cause instanceof Error ? failure.cause.message : ""
const word = Arbitrary.map(between(100_000_000, 999_999_999), n => "w" + n + "w")
const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, check: (value: A) => void, runs = 100) =>
  checkProperty(name, inputs, value => Effect.sync(() => check(value)), { runs, seed: name })

test("a failed native command says how it ended and what it printed, and hides secrets", () => Effect.runPromise(Effect.all([
  law("a process ending is told apart from a refusal", Arbitrary.all({ end: literals(["timeout", "signal", "exit"]), exit: between(1, 125),
    signal: literals(["TERM", "KILL"]), out: word, err: word }), ({ end, exit, signal, out, err }) => {
      const script = "printf %s " + out + "; printf %s " + err + " >&2; " +
        (end === "timeout" ? "exec sleep 5" : end === "signal" ? "kill -" + signal + " $$" : "exit " + exit)
      const limit = end === "timeout" ? 150 : 4000
      const failure = nativeFailure("check", Bun.spawnSync(["sh", "-c", script], { timeout: limit }), limit, {})
      assert.equal(failure.message, end === "timeout" ? "Native admission timed out after 0.15 s"
        : end === "signal" ? "Native admission stopped by SIG" + signal : "Native admission refused")
      assert.equal(detail(failure), "norn check: exit " + (end === "exit" ? exit : "none") + ", signal " +
        (end === "exit" ? "none" : end === "signal" ? "SIG" + signal : "SIGTERM") + "\nstderr: " + err + "\nstdout: " + out)
    }, 24),
  law("a refusal keeps its code in the message and its text in the cause", Arbitrary.all({ status: between(400, 599), code: word, text: word,
    stream: literals(["stdout", "stderr"]) }), ({ status, code, text, stream }) => {
      const output = "refused (" + status + ") studio." + code + ": " + text
      const failure = nativeFailure("perform", { exitCode: 1, stdout: bytes(""), stderr: bytes(""), [stream]: bytes(output) }, 1, {})
      assert.equal(failure.message, "Native admission refused (studio." + code + ")")
      assert(detail(failure).endsWith(stream + ": " + output))
      assert(Bun.inspect(failure).includes(output))
    }),
  law("secret variables never appear and long output keeps both ends", Arbitrary.all({ secret: word, open: word, first: word, last: word,
    name: literals(["GH_TOKEN", "ADMIN_PASSWORD", "client_secret", "SERVICE_API_KEY"]), at: between(0, 6000) }),
    ({ secret, open, first, last, name, at }) => {
      const output = first + ".".repeat(at) + secret + open + "\x1b[31m\x07" + ".".repeat(6000 - at) + last
      const failure = nativeFailure("check", { exitCode: 1, stdout: bytes(output), stderr: bytes(output) }, 1, { [name]: secret, HOME: open })
      const shown = failure.message + detail(failure)
      assert(!shown.includes(secret))
      assert(!/[\x00-\x09\x0b-\x1f\x7f]/.test(shown))
      assert(shown.length < 4300)
      assert.equal(shown.split(first).length, 3)
      assert.equal(shown.split(last).length, 3)
    }),
])), 30000)
