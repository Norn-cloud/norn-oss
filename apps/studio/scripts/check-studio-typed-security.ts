import { rm } from "node:fs/promises"
import { login, studioFixture } from "./check-studio-authoring.ts"
import { typedSecurityProof } from "./typed-security-proof.ts"

const { start, home } = await studioFixture(false)
let host: Awaited<ReturnType<typeof start>> | undefined
try {
  host = await start()
  const [alex, sam, kim, pat] = await Promise.all(["alex", "sam", "kim", "pat"].map(id => login(host!, id)))
  const outcomes = await typedSecurityProof({ alex: alex!, sam: sam!, kim: kim!, pat: pat! })
  for (const outcome of outcomes) console.log((outcome.passed ? "pass" : "FAIL") + " · " + outcome.label + " · " + outcome.detail)
  if (outcomes.length < 6 || outcomes.some(outcome => !outcome.passed)) process.exitCode = 1
} finally {
  await host?.close()
  await rm(home, { recursive: true, force: true })
}
