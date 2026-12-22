import { ownedProcess, ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import { expect, test } from "bun:test"
import { generateKeyPairSync, sign, type KeyObject } from "node:crypto"
import { rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { hostedTransport } from "@norn/authoring/client"
import { parseReport } from "../exact/review-input.ts"
import { installedViews } from "../exact/installed-views.ts"
import { presentViews, viewPage } from "../exact/view-present.ts"
import { nativeCli } from "../scripts/native-cli.ts"
import { reportEvidence, reviewChange } from "../exact/view-review.ts"

const cli = nativeCli()
const org = "review-synthetic"
const env = "test"
const source = join(import.meta.dir, "..")

function token(key: KeyObject, issuer: string, subject: string, role: string) {
  const b64 = (value: string | Buffer) => Buffer.from(value).toString("base64url")
  const head = b64(JSON.stringify({ alg: "EdDSA", kid: "review-test" }))
  const now = Math.floor(Date.now() / 1000)
  const claims = b64(JSON.stringify({ iss: issuer, aud: "norn-host", sub: subject, iat: now - 5, exp: now + 240,
    norn: { kind: "user", org, env, role: "member", amr: "password", domainRoles: [role] } }))
  const unsigned = head + "." + claims
  return unsigned + "." + sign(null, Buffer.from(unsigned), key).toString("base64url")
}

function evidence(id: string, digestChar: string, corrected = false) {
  const reportDigest = "sha256:" + digestChar.repeat(64)
  return JSON.stringify({
    caseId: id,
    caseRef: "synthetic-report-1",
    currency: "USD",
    source: { receiptRef: "receipt-" + id, receiptDigest: reportDigest, receiptSchema: "receipt-v1",
      evidenceKey: "evidence-" + id, reportDigest, reportSchema: "report-v1", redactedSourceKey: "source-" + id },
    ...(corrected ? { sourceLocation: { page: 1, line: 1 }, revisionLinkId: "revision-link-2" } : {}),
    diagnostic: {
      status: corrected ? "balanced" : "ambiguous",
      pages: 3,
      rows: 3,
      distinctRows: corrected ? 3 : 2,
      repeatedRows: corrected ? 0 : 1,
      repeatedPairs: corrected ? [] : [{ first: { page: 1, line: 2 }, repeated: { page: 2, line: 2 } }],
      repeatedPairsTruncated: false,
      pageEvidence: ["1", "2", "3"].map((page, index) => ({ page, schema: "report-v1",
        printedTotal: !corrected && index === 1 ? "1410.00" : "1440.00",
        documentDigest: "sha256:" + (corrected && index === 1 ? "4" : String(index + 1)).repeat(64) })),
      traversalStartedAtOne: true,
      reachedEnd: true,
      windowComplete: true,
      exactObservedRowSum: corrected ? "1440.00" : "2160.00",
      singlePrintedTotal: "1440.00",
      delta: corrected ? "0.00" : "720.00",
      ambiguity: corrected ? "none" : "repeated_rows",
    },
  })
}

test("signed V2 report review survives retry and restart, while stale actors and revoked sessions fail closed", async () => {
  const home = ownedScratch(join(tmpdir(), "report-review-"))
  const pair = generateKeyPairSync("ed25519")
  const jwk = { ...pair.publicKey.export({ format: "jwk" }), kid: "review-test", alg: "EdDSA", use: "sig" }
  const issuer = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => Response.json({ keys: [jwk] }) })
  const issuerUrl = issuer.url!.origin
  let cell = ""
  let child: ReturnType<typeof Bun.spawn> | undefined
  const revoked = new Set<string>()
  const identities = new Map<string, { token: string; identity: string; pin: string; role: string }>()

  async function startCell() {
    child = ownedProcess([cli, "serve", "--org", org, "--env", env, "--bind", "127.0.0.1:0", "--data-dir", join(home, "cell"),
      "--source", source, "--base", "foundation", "--issuer", issuerUrl, "--audience", "norn-host", "--jwks-url", issuerUrl + "/jwks"], {
      cwd: home, env: { HOME: home, PATH: process.env.PATH, TMPDIR: home, NORN_REGISTRY: process.env.NORN_REGISTRY },
    })
    const ready = Promise.withResolvers<string>()
    let tail = ""
    const read = async (stream: ReadableStream<Uint8Array>) => {
      for await (const chunk of stream) {
        tail = (tail + new TextDecoder().decode(chunk)).slice(-6000)
        const found = /norn serve listening on (http:\/\/127\.0\.0\.1:\d+)(?=\s)/.exec(tail)
        if (found) ready.resolve(found[1]!)
      }
    }
    const stdout = child.stdout
    const stderr = child.stderr
    if (!stdout || typeof stdout === "number" || !stderr || typeof stderr === "number") throw Error("Missing Norn output streams")
    void Promise.all([read(stdout), read(stderr)]).then(() => ready.reject(Error("Norn cell stopped: " + tail)), ready.reject)
    const timer = setTimeout(() => ready.reject(Error("Norn cell startup timed out: " + tail)), 30000)
    try { cell = await ready.promise } finally { clearTimeout(timer) }
  }

  try {
    await startCell()
    for (const [subject, role] of [["synthetic-opener", "report_reconciliation_opener"], ["synthetic-reviewer", "report_reconciliation_reviewer"], ["synthetic-outsider", "outsider"]] as const) {
      const activeToken = token(pair.privateKey as KeyObject, issuerUrl, subject, role)
      const identity = JSON.stringify([subject, org])
      const revision = subject === "synthetic-reviewer" ? "b".repeat(64) : "a".repeat(64)
      const pin = JSON.stringify({ org, env, user: subject, role: "member", revision })
      identities.set(subject, { token: activeToken, identity, pin, role })
    }

    let attemptedWrites = 0
    let dropDutyAfterPreflight = false
    let retainedDuty = true
    let loseNextCommit = false
    let hideSavedRow = false
    let changeEvidence = false
    let hidePriorEvidence = false
    let changeRevisionLink = false
    let correctionCalls = 0
    const send = (subject: string) => async (path: string, init: RequestInit = {}) => {
      if (path === "/api/me") {
        if (revoked.has(subject)) return new Response(null, { status: 401 })
        const duties = new Headers(init.headers).get("x-norn-session-duties")?.split(",")
        const role = identities.get(subject)!.role
        return Response.json({ ...(duties ? { memberDuties: retainedDuty && duties.includes(role) ? [role] : [] } : {}), user: { id: subject, name: "Synthetic reviewer", email: subject + "@example.invalid" },
          organization: { id: org, name: "Synthetic workspace", role: "member" }, environmentId: env,
          sessionBinding: { revision: subject === "synthetic-reviewer" ? "b".repeat(64) : "a".repeat(64), authMethod: "password" } })
      }
      const item = identities.get(subject)!
      const target = new URL(path.replace(/^\/api\/host/, ""), cell)
      if (target.origin !== cell || !path.startsWith("/api/host/")) throw Error("Unexpected native endpoint")
      const headers = new Headers(init.headers)
      headers.set("authorization", "Bearer " + item.token)
      headers.delete("cookie")
      headers.delete("x-norn-actor")
      headers.delete("x-norn-roles")
      if (init.method === "POST" && /^\/v2\/actions\/[^/]+$/.test(target.pathname)) attemptedWrites++
      if (target.pathname.startsWith("/v2/actions/report_reconciliation.submit_correction")) correctionCalls++
      const response = await fetch(target, { ...init, headers, redirect: "error" })
      if (changeRevisionLink && target.pathname.endsWith("/report_reconciliation.submit_correction") && response.ok) {
        const result = await response.json()
        result.output.revision_link.next_revision = 99
        return Response.json(result)
      }
      if (hidePriorEvidence && path.includes("/objects/report_reconciliation.ReconciliationCase/case-1?"))
        return new Response(null, {status:403})
      if (dropDutyAfterPreflight && target.pathname.endsWith("/preflight")) retainedDuty = false
      if (hideSavedRow && path.includes("/views/report_reconciliation.case_status?") && response.ok) {
        const page = await response.json()
        return Response.json({ ...page, rows: [] })
      }
      if (changeEvidence && path.includes("/objects/report_reconciliation.ReconciliationCase/case-1?") && response.ok)
        return new Response((await response.text()).replace("receipt-case-1","receipt-case-2"))
      if (loseNextCommit && init.method === "POST" && /\/v2\/actions\/report_reconciliation\.open_case\?/.test(path)) {
        loseNextCommit = false
        await response.arrayBuffer()
        throw Error("Synthetic reply loss after native commit")
      }
      return response
    }

    const opener = identities.get("synthetic-opener")!
    const reviewer = identities.get("synthetic-reviewer")!
    const viewPins = new Map<string,string>()
    const catalog = await send("synthetic-opener")("/api/host/v1/definitions?orgId=" + org + "&environmentId=" + env)
    expect(catalog.ok).toBe(true)
    expect((await catalog.json()).artifacts.some((entry: {artifact?: {artifactId:string}, artifactId?:string}) =>
      (entry.artifact ?? entry).artifactId === "receivables.operations.policy")).toBe(true)
    for (const subject of identities.keys()) {
      const [index] = await installedViews(send(subject), "", "", identities.get(subject)!.identity)
      expect(index?.choices.some(choice => choice.id === "report_reconciliation.case_status")).toBe(true)
      viewPins.set(subject,index!.pin)
    }
    const submit = (subject: string, key: string, op: string, text: string, proof?: string) =>
      reviewChange(send(subject), viewPins.get(subject)!, identities.get(subject)!.identity, key, op, text, proof)
    const incomplete = JSON.parse(evidence("case-1", "b"))
    incomplete.diagnostic.windowComplete = false
    incomplete.diagnostic.reachedEnd = false
    const partial = await submit("synthetic-opener", "", "open", JSON.stringify(incomplete))
    expect(partial.status).toBe("invalid")
    expect(partial.message).toContain("incomplete")
    expect(partial.receipt).toBe("")
    const covered = JSON.parse(evidence("case-1", "b"))
    delete covered.diagnostic.singlePrintedTotal
    covered.diagnostic.status = "unknown"
    const unpriced = await submit("synthetic-opener","","open",JSON.stringify(covered))
    expect(unpriced).toMatchObject({status:"invalid",proof:"",receipt:"",checks:[]})
    expect(unpriced.message).toContain("Missing amounts")
    const imprecise = JSON.parse(evidence("case-1", "b"))
    imprecise.currency = "EGP"
    imprecise.diagnostic.exactObservedRowSum = "2160.001"
    const blocked = await submit("synthetic-opener", "", "open", JSON.stringify(imprecise))
    expect(blocked.status).toBe("invalid")
    expect(blocked.message).toContain("Do not round")
    const [empty] = await viewPage(send("synthetic-reviewer"),"report_reconciliation.case_status","",reviewer.pin)
    expect(empty?.rows).toHaveLength(0)
    expect(attemptedWrites).toBe(0)
    const opened = await submit("synthetic-opener", "", "open", evidence("case-1", "b"))
    expect(opened.status).toBe("ready")
    expect(opened.checks.map(entry => [entry.id,entry.value,entry.tone])).toEqual([
      ["printed","1,440.00 USD","neutral"],["lines","2,160.00 USD","neutral"],["difference","720.00 USD","rose"],
      ["conflict","1,410.00 USD","rose"],["repeated","1","amber"],
    ])
    expect(opened.message).toContain("Confirmation is blocked")
    expect(partial.checks).toEqual([])
    expect(attemptedWrites).toBe(0)
    expect(opened.proof).toMatch(/^[a-f0-9]{64}$/)
    const proof = opened.proof!
    dropDutyAfterPreflight = true
    const interrupted = await submit("synthetic-opener", "", "open", evidence("case-1", "b"), proof)
    expect(retainedDuty).toBe(false)
    expect(interrupted.status).toBe("unavailable")
    expect(attemptedWrites).toBe(0)
    dropDutyAfterPreflight = false
    retainedDuty = true
    expect((await submit("synthetic-opener", "", "open", evidence("case-1", "c"), proof)).status).toBe("stale")
    expect((await submit("synthetic-outsider", "", "open", evidence("case-outside", "d"), proof)).status).not.toBe("committed")

    loseNextCommit = true
    const uncertain = await submit("synthetic-opener", "", "open", evidence("case-1", "b"), proof)
    expect(uncertain.status).toBe("unknown")
    const recovered = await submit("synthetic-opener", "", "open", evidence("case-1", "b"), proof)
    expect(recovered.status).toBe("committed")
    const replay = await submit("synthetic-opener", "", "open", evidence("case-1", "b"), proof)
    expect(replay.status).toBe("committed")
    expect(replay.receipt).toBe(recovered.receipt)
    expect(attemptedWrites).toBe(3)

    changeEvidence = true
    expect((await submit("synthetic-opener", "", "open", evidence("case-1", "b"), proof)).status).toBe("unknown")
    changeEvidence = false
    hideSavedRow = true
    const clipped = await submit("synthetic-opener", "", "open", evidence("case-1", "b"), proof)
    expect(clipped).toMatchObject({status:"committed",receipt:recovered.receipt,focus:""})
    expect(clipped.message).toContain("outside the visible list")
    hideSavedRow = false
    const readRows = async (subject: string, identity: string) => {
      const [page] = await installedViews(send(subject), "report_reconciliation.case_status", viewPins.get(subject)!, identity)
      return (await presentViews([page!], identity))[0]!
    }
    const openedByOwner = await readRows("synthetic-opener", opener.identity)
    expect(openedByOwner).toMatchObject({canSubmit:true,canDecide:false})
    expect(openedByOwner.rows).toHaveLength(1)
    const oldKey = openedByOwner.rows[0]!.key
    const view = "report_reconciliation.case_status"
    const direct = await viewPage(send("synthetic-opener"),view,"",opener.pin)
    expect(direct[0]?.rows[0]?.key).toBe(oldKey)
    await expect(viewPage(send("synthetic-opener"),view,"",reviewer.pin)).rejects.toThrow("Workspace changed")
    await expect(viewPage(send("synthetic-opener"),view,"","")).rejects.toThrow("Missing view scope")
    const wrongWorkspace = JSON.stringify({...JSON.parse(opener.pin),org:"other"})
    await expect(viewPage(send("synthetic-opener"),view,"",wrongWorkspace)).rejects.toThrow("Workspace changed")
    expect(await reportEvidence(send("synthetic-opener"), viewPins.get("synthetic-opener")!, opener.identity, oldKey))
      .toMatchObject({ key: oldKey, hasPageTotals:true, pages: [
        {id:"1",total:"1,440.00 USD",differs:false},{id:"2",total:"1,410.00 USD",differs:true},{id:"3",total:"1,440.00 USD",differs:false},
      ], pairs: [{id:"2/2",page:1,line:2,otherPage:2,otherLine:2}] })
    expect((await submit("synthetic-opener", oldKey, "confirmed", "")).status).toBe("refused")

    const reviewPage = await readRows("synthetic-reviewer", reviewer.identity)
    expect(reviewPage).toMatchObject({canSubmit:false,canDecide:true})
    const reviewerRow = reviewPage.rows[0]!
    expect(reviewerRow.key).toBe(oldKey)
    expect(reviewerRow.reports[0]?.disagreement).toBe(true)
    expect((await submit("synthetic-reviewer", oldKey, "confirmed", "")).status).toBe("refused")
    const request = await submit("synthetic-reviewer", reviewerRow.key, "correction_requested", "Recheck the duplicated line")
    expect(request.status).toBe("ready")
    expect((await submit("synthetic-opener", reviewerRow.key, "correction_requested", "Recheck the duplicated line", request.proof)).status).toBe("stale")
    const requested = await submit("synthetic-reviewer", reviewerRow.key, "correction_requested", "Recheck the duplicated line", request.proof)
    expect(requested.status).toBe("committed")
    const beforeCorrection = await readRows("synthetic-opener", opener.identity)
    const returned = beforeCorrection.rows[0]!
    const fingerprint = (n: number) => "sha256:" + String(n).repeat(64)
    const prior = [1,2,3].map(fingerprint)
    const correctedText = evidence("case-2", "e", true)
    const candidate = parseReport(correctedText, {
      id:"case-1", case_ref:"synthetic-report-1", currency:"USD", revision:1, report_digest:"sha256:" + "b".repeat(64),
      rows:3, pages:prior, totals:[144000,141000,144000], pairs:[{page:1,line:2,duplicate_page:2,duplicate_line:2}],
    })
    const directActions = hostedTransport("https://studio.example.invalid", (url, init) =>
      send("synthetic-opener")("/api/host" + new URL(url).pathname + "?orgId=" + org + "&environmentId=" + env, init))
    const invalidCorrection = async (label:string, pages:string[], totals:number[], expected:string) => {
      const file = JSON.parse(correctedText)
      file.diagnostic.pages = pages.length
      file.diagnostic.pageEvidence = pages.map((documentDigest,index) => ({
        page:String(index + 1),schema:"report-v1",documentDigest,...(totals.length ? {printedTotal:"1440.00"} : {}),
      }))
      const before = correctionCalls
      const rejected = await submit("synthetic-opener",returned.key,"correct",JSON.stringify(file))
      expect(rejected).toMatchObject({status:"invalid",proof:"",receipt:""})
      expect(correctionCalls).toBe(before)
      const input = {...candidate.input,page_digests:pages,page_printed_totals_minor:totals}
      const idempotencyKey = "rejected-" + label
      const result = await directActions.submit("report_reconciliation.submit_correction",
        {ids:candidate.ids,input,idempotencyKey},{idempotencyKey})
      expect(result).toMatchObject({ok:false,refusal:{code:"report_reconciliation." + expected}})
      expect(result).not.toHaveProperty("receiptHash")
      expect(correctionCalls).toBe(before + 1)
    }
    const clean = [144000,144000,144000]
    await invalidCorrection("relabelled",prior,[],"missing_evidence")
    await invalidCorrection("same-pages",prior,clean,"reused_evidence")
    await invalidCorrection("unrelated-page",[1,2,5].map(fingerprint),clean,"reused_evidence")
    await invalidCorrection("missing-page",[1,4].map(fingerprint),clean.slice(0,2),"missing_evidence")
    await invalidCorrection("lost-totals",[1,4,3].map(fingerprint),[],"missing_evidence")
    expect(await readRows("synthetic-opener",opener.identity)).toEqual(beforeCorrection)
    const beforeAccessLoss = correctionCalls
    hidePriorEvidence = true
    expect(await submit("synthetic-opener",returned.key,"correct",correctedText))
      .toMatchObject({status:"unavailable",proof:"",receipt:""})
    expect(correctionCalls).toBe(beforeAccessLoss)
    hidePriorEvidence = false
    const correction = await submit("synthetic-opener", returned.key, "correct", evidence("case-2", "e", true))
    expect(correction.status).toBe("ready")
    const corrected = await submit("synthetic-opener", returned.key, "correct", evidence("case-2", "e", true), correction.proof)
    expect(corrected.status).toBe("committed")
    changeRevisionLink = true
    expect(await submit("synthetic-opener",returned.key,"correct",correctedText,correction.proof))
      .toMatchObject({status:"unknown",receipt:""})
    changeRevisionLink = false
    expect(await submit("synthetic-opener",returned.key,"correct",correctedText,correction.proof))
      .toMatchObject({status:"committed",receipt:corrected.receipt})
    expect(await submit("synthetic-reviewer", reviewerRow.key, "confirmed", ""))
      .toMatchObject({status:"refused",message:"This revision changed. Refresh and review it again."})
    const repeatOpen = await submit("synthetic-opener", "", "open", evidence("case-1", "b"))
    expect(repeatOpen).toMatchObject({status:"replay",proof})
    const afterReturn = await submit("synthetic-opener", "", "open", evidence("case-1", "b"), proof)
    expect(afterReturn).toMatchObject({status:"committed",receipt:recovered.receipt})
    expect(afterReturn.message).toContain("requested a correction")
    expect((await submit("synthetic-opener", returned.key, "correct", evidence("case-3", "f", true))).status).toBe("stale")
    const correctedRow = (await readRows("synthetic-reviewer", reviewer.identity)).rows.find(row => row.reports[0]?.id === "case-2")!
    const confirm = await submit("synthetic-reviewer", correctedRow.key, "confirmed", "")
    expect(confirm.status).toBe("ready")
    expect((await submit("synthetic-reviewer",correctedRow.key,"recover_decision","")).status).toBe("refused")
    const confirmed = await submit("synthetic-reviewer", correctedRow.key, "confirmed", "", confirm.proof)
    expect(confirmed.status).toBe("committed")

    child!.kill()
    await child!.exited
    child = undefined
    await startCell()
    const afterRestart = await readRows("synthetic-reviewer", reviewer.identity)
    expect(afterRestart.rows.map(row => [row.reports[0]?.status,row.latest])).toEqual([["confirmed",true],["correction_requested",false]])
    expect(await reportEvidence(send("synthetic-reviewer"),viewPins.get("synthetic-reviewer")!,reviewer.identity,oldKey))
      .toMatchObject({key:oldKey,hasPageTotals:true,pages:[{id:"1"},{id:"2",total:"1,410.00 USD"},{id:"3"}],pairs:[{id:"2/2"}]})
    expect(await reportEvidence(send("synthetic-reviewer"),viewPins.get("synthetic-reviewer")!,reviewer.identity,correctedRow.key))
      .toMatchObject({hasPageTotals:true,pairs:[],pages:[1,4,3].map(n => ({
        digest:fingerprint(n),total:"1,440.00 USD",differs:false,
      }))})
    const afterDecision = await submit("synthetic-opener", returned.key, "correct", evidence("case-2", "e", true), correction.proof)
    expect(afterDecision).toMatchObject({status:"committed",receipt:corrected.receipt})
    expect(afterDecision.message).toContain("confirmed the totals")
    const startWrites = attemptedWrites
    const originalFile = evidence("case-2","e",true)
    const alteredFile = JSON.stringify({...JSON.parse(originalFile),sourceLocation:{page:1,line:2}})
    expect((await submit("synthetic-opener",returned.key,"recover_correction",alteredFile)).status).toBe("stale")
    expect((await submit("synthetic-opener",returned.key,"recover_correction",evidence("case-3","f",true))).status).toBe("stale")
    expect((await submit("synthetic-opener",returned.key,"recover_decision","")).status).toBe("refused")
    expect((await submit("synthetic-reviewer",returned.key,"recover_decision","New reason")).status).toBe("refused")
    expect(attemptedWrites).toBe(startWrites)
    for (const [subject,key,op,value,original] of [
      ["synthetic-opener",returned.key,"recover_correction",originalFile,corrected],
      ["synthetic-reviewer",returned.key,"recover_decision","",requested],
      ["synthetic-reviewer",correctedRow.key,"recover_decision","",confirmed],
    ] as const) {
      const byRecord = await submit(subject,key,op,value)
      expect(byRecord.status).toBe("replay")
      const response = await submit(subject,key,op,value,byRecord.proof)
      expect(response).toMatchObject({status:"committed",receipt:original.receipt})
    }
    const finalRows = await readRows("synthetic-reviewer", reviewer.identity)
    expect(finalRows.rows).toEqual(afterRestart.rows)
    expect(finalRows.snapshot).toBe(afterRestart.snapshot)
    const repeatedLines = Array.from({length:5}, (_,i) => ({
      page:1,line:i + 2,duplicate_page:2,duplicate_line:i + 2,
    }))
    const fivePages = (correctedPage: number) => {
      const file = JSON.parse(evidence(correctedPage ? "five-2" : "five-1",correctedPage ? "9" : "8",!!correctedPage))
      file.caseRef = "five-page-review"
      if (correctedPage) file.revisionLinkId = "link-five-2"
      file.diagnostic.pages = 5
      file.diagnostic.rows = correctedPage ? 5 : 10
      file.diagnostic.distinctRows = 5
      if (!correctedPage) {
        file.diagnostic.repeatedRows = repeatedLines.length
        file.diagnostic.repeatedPairs = repeatedLines.map(pair => ({
          first:{page:pair.page,line:pair.line}, repeated:{page:pair.duplicate_page,line:pair.duplicate_line},
        }))
      }
      file.diagnostic.pageEvidence = [1,2,3,4,5].map(page => ({
        page,schema:"report-v1",documentDigest:fingerprint(correctedPage === page ? 7 : page),
        printedTotal:!correctedPage && page === 2 ? "1410.00" : "1440.00",
      }))
      return JSON.stringify(file)
    }
    const fiveOpen = await submit("synthetic-opener","","open",fivePages(0))
    expect(fiveOpen.status).toBe("ready")
    const fiveSaved = await submit("synthetic-opener","","open",fivePages(0),fiveOpen.proof)
    expect(fiveSaved.status).toBe("committed")
    const reason = "The second page disagrees and repeats an earlier entry."
    const fiveReturn = await submit("synthetic-reviewer",fiveSaved.focus,"correction_requested",reason)
    expect(fiveReturn.status).toBe("ready")
    const fiveReturned = await submit("synthetic-reviewer",fiveSaved.focus,"correction_requested",reason,fiveReturn.proof)
    expect(fiveReturned.status).toBe("committed")
    const returnedFive = fiveReturned.focus
    const priorFive = [1,2,3,4,5].map(fingerprint)
    const wrongPage = await submit("synthetic-opener",returnedFive,"correct",fivePages(5))
    expect(wrongPage).toMatchObject({status:"invalid",proof:"",receipt:""})
    expect(wrongPage.message).toContain("unchanged page")
    const draft = parseReport(fivePages(2),{
      id:"five-1", case_ref:"five-page-review", currency:"USD", revision:1, report_digest:fingerprint(8),
      rows:10, pages:priorFive, totals:[144000,141000,144000,144000,144000], pairs:repeatedLines,
    })
    const wrongInput = {...draft.input,page_digests:[1,2,3,4,7].map(fingerprint)}
    const actionId = "report_reconciliation.submit_correction"
    const refusedFive = await directActions.submit(actionId,
      {ids:draft.ids,input:wrongInput,idempotencyKey:"unchanged-conflict"},{idempotencyKey:"unchanged-conflict"})
    expect(refusedFive).toMatchObject({ok:false,refusal:{code:"report_reconciliation.reused_evidence"}})
    expect(refusedFive).not.toHaveProperty("receiptHash")
    const submittedFive = await submit("synthetic-opener",returnedFive,"correct",fivePages(2))
    expect(submittedFive.status).toBe("ready")
    const fiveResult = await submit("synthetic-opener",returnedFive,"correct",fivePages(2),submittedFive.proof)
    expect(fiveResult.status).toBe("committed")
    expect(await submit("synthetic-opener",returnedFive,"correct",fivePages(2),submittedFive.proof))
      .toMatchObject({status:"committed",receipt:fiveResult.receipt,focus:fiveResult.focus})
    expect(await reportEvidence(send("synthetic-reviewer"),viewPins.get("synthetic-reviewer")!,reviewer.identity,fiveResult.focus))
      .toMatchObject({hasPageTotals:true,pairs:[],pages:[1,7,3,4,5].map(n => ({
        digest:fingerprint(n),total:"1,440.00 USD",differs:false,
      }))})
    const groupSuite: {steps:{actionId:string;idempotencyKey:string;input:{ids:Record<string,string>;input:Record<string,unknown>}}[]} =
      await Bun.file(join(source,"packs/report-reconciliation/scenarios/report-reconciliation.scenario.json")).json()
    const directReviewer = hostedTransport("https://studio.example.invalid", (url, init) =>
      send("synthetic-reviewer")("/api/host" + new URL(url).pathname + "?orgId=" + org + "&environmentId=" + env, init))
    const applyGroup = async (idempotencyKey:string) => {
      const step = groupSuite.steps.find(s => s.idempotencyKey === idempotencyKey)!
      const transport = idempotencyKey === "review-repeat-group" ? directReviewer : directActions
      return transport.submit(step.actionId,{...step.input,idempotencyKey},{idempotencyKey})
    }
    expect((await applyGroup("open-repeat-group")).ok).toBe(true)
    expect((await applyGroup("review-repeat-group")).ok).toBe(true)
    const groupBefore = await readRows("synthetic-reviewer",reviewer.identity)
    for (const key of ["lose-surviving-copies","shrink-unchanged-pages"]) {
      const denied = await applyGroup(key)
      expect(denied).toMatchObject({ok:false,refusal:{code:"report_reconciliation.reused_evidence"}})
      expect(denied).not.toHaveProperty("receiptHash")
    }
    expect(await readRows("synthetic-reviewer",reviewer.identity)).toEqual(groupBefore)
    const grouped = await applyGroup("link-surviving-copies")
    expect(grouped.ok).toBe(true)
    const getGroup = async () => (await readRows("synthetic-reviewer",reviewer.identity)).rows
      .find(row => row.reports[0]?.id === "case-revision-2-triple")!
    const linkedCopies = await getGroup()
    expect(await reportEvidence(send("synthetic-reviewer"),viewPins.get("synthetic-reviewer")!,reviewer.identity,linkedCopies.key))
      .toMatchObject({pairs:[{page:2,line:8,otherPage:3,otherLine:9}]})
    expect((await submit("synthetic-reviewer",linkedCopies.key,"confirmed","")).status).toBe("refused")
    child!.kill()
    await child!.exited
    child = undefined
    await startCell()
    expect(await getGroup()).toEqual(linkedCopies)
    const groupReplay = await applyGroup("link-surviving-copies")
    expect(grouped.ok && grouped.receiptHash).toBeTruthy()
    expect(groupReplay).toMatchObject({ok:true,receiptHash:grouped.ok && grouped.receiptHash})
    revoked.add("synthetic-reviewer")
    await expect(readRows("synthetic-reviewer", reviewer.identity)).rejects.toThrow()
    expect((await submit("synthetic-reviewer", "", "open", evidence("case-revoked", "f"))).status).toBe("unavailable")
  } finally {
    if (child) { child.kill(); await child.exited }
    issuer.stop(true)
    await rm(home, { recursive: true, force: true })
  }
}, { timeout: 120_000 })
