import assert from "node:assert/strict"
import { uiLimits } from "../exact/cardinality.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { reportProblem, reportedProblems } from "../exact/work-problems.ts"
import type { Send } from "../exact/work-session.ts"

export async function checkWorkProblems(owner: Send, colleague: Send, receipt: string) {
  const pin = (await studioIdentity(owner)).workPin, other = (await studioIdentity(colleague)).workPin
  const list = async (send: Send, key: string) => (await reportedProblems(send,adapters,key,uiLimits())).rows
  assert.deepEqual(await list(owner,pin),[])
  assert.deepEqual(await reportProblem(owner,adapters,pin,receipt,"tool_garbage"),{status:"reported"})
  assert.deepEqual(await reportProblem(owner,adapters,pin,receipt,"tool_garbage"),{status:"known"})
  const [first,...rest] = await list(owner,pin)
  assert.deepEqual([first?.kind,first?.reports,first?.people,rest.length],["tool_garbage",1,1,0])
  assert.deepEqual(await reportProblem(colleague,adapters,other,receipt,"tool_garbage"),{status:"unavailable"})
  assert.deepEqual(await reportProblem(owner,adapters,pin,"sha256:"+"0".repeat(64),"other"),{status:"unavailable"})
  assert.deepEqual(await reportProblem(owner,adapters,pin,receipt,"invented"),{status:"failed"})
  assert.deepEqual(await reportProblem(owner,adapters,other,receipt,"other"),{status:"stale"})
  assert.deepEqual(await list(colleague,other),[])
}
