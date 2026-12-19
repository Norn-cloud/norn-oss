import type { NornTransport } from "../../../tools/norn-ts/src/client/http.ts"
import { reviewEvidence } from "../../../tools/norn-ts/src/client/review.ts"
import { resolver, sha, type Scope } from "./resolve.ts"

export async function retain(
  adapter: ReturnType<typeof resolver>,
  transport: NornTransport,
  scope: Scope,
  ref: string,
) {
  const plan = adapter.inspect(scope, ref)
  const { source, record, digest, occurredOn, recordedAt, extractor } = plan.source
  const locator = JSON.stringify({ source, record, occurredOn, recordedAt, extractor })
  const receipt = await transport.submit("inbox.observe", {
    ids: { observation: plan.id },
    input: {
      observation_id: plan.id,
      occurred_at: occurredOn,
      observed_at: recordedAt,
      source_system: source,
      digest,
      locator,
    },
    idempotencyKey: sha("observe/" + plan.id),
  })
  if (!receipt.ok) throw Error("Observation refused")
  return { plan, receipt: receipt.receiptHash }
}

export function evidenceInput({ id, graph, selection }: ReturnType<ReturnType<typeof resolver>["select"]>) {
  const input = { id, graph: JSON.stringify(graph), selection: JSON.stringify(selection) }
  for (const value of Object.values(input)) {
    if (Buffer.byteLength(value, "utf8") > 32768) throw Error("Split evidence into smaller anchored chunks")
  }
  return {
    ids: { evidence: id },
    input,
    idempotencyKey: sha("stage/" + id),
  }
}

export async function propose(
  adapter: ReturnType<typeof resolver>,
  transport: NornTransport,
  scope: Scope,
  request: { ref: string; revision: string; target: string; definitionsVersion: number },
) {
  const { ref, revision, target, definitionsVersion } = request
  if (!Number.isSafeInteger(definitionsVersion) || definitionsVersion < 1)
    throw Error("Invalid definitions version")
  const selected = adapter.select(scope, ref, revision, target)
  const inputForStage = evidenceInput(selected)
  await retain(adapter, transport, scope, ref)
  adapter.select(scope, ref, revision, target)
  const receipt = await transport.submit("inbox.stage", inputForStage)
  if (!receipt.ok) return receipt
  const answer = await reviewEvidence(
    transport,
    { actionId: "inbox.acknowledge", reviewSubject: "inbox.Evidence" },
    selected.id,
    1,
    definitionsVersion,
  )
  const staged = { evidenceId: selected.id, receipt: receipt.receiptHash }
  if (!answer.ok) return { ...answer, ...staged }
  const { finding, facts, input } = answer.proposal
  if (finding !== null) return { ok: false as const, finding, ...staged }
  const pin = facts.target
  if (
    pin?.key !== target ||
    pin.objectType !== "inbox.Target" ||
    String(pin.version) !== selected.selection.chosen.revision
  )
    throw Error("Stale target")
  const proposal = input as { ids?: { target?: unknown }; input?: { digest?: unknown } } | null
  if (proposal?.ids?.target !== target || proposal.input?.digest !== selected.digest)
    throw Error("Review mismatch")
  adapter.select(scope, ref, revision, target)
  return { ok: true as const, ...staged, target: pin, digest: proposal.input.digest }
}
