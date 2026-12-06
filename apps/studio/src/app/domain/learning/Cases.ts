import { CURATED_CASE_TYPE, EVAL_SET_TYPE } from "./Capabilities.ts"
import { AGREEMENTS, type Agreement } from "./Episode.ts"
import { DecodeError, bool, int, list, obj, oneOf, receipt, recordOf, str, text, type ReceiptRef } from "./Read.ts"

export const CASES_UNAVAILABLE = "This cell doesn't serve curated cases yet."
export const EVAL_SETS_UNAVAILABLE = "This cell doesn't serve eval sets yet."

export interface CuratedCase {
  readonly id: string
  readonly version: number
  readonly episodeId: string
  readonly decisionReceipt: ReceiptRef
  readonly outcomeReceipt: ReceiptRef
  readonly question: string
  readonly expectedChoice: string
  readonly agreement: Agreement
  readonly protected: boolean
  readonly note: string | null
  readonly curatedBy: string
  readonly curatedAtMs: number
  readonly evalSetIds: readonly string[]
}

export interface EvalSetCaseRef {
  readonly caseId: string
  readonly episodeId: string
  readonly receiptHash: string
  readonly protected: boolean
  readonly label: string | null
}

export interface EvalSet {
  readonly id: string
  readonly version: number
  readonly name: string
  readonly splitKey: string
  readonly setVersion: number
  readonly status: "unsealed" | "sealed"
  readonly sealedAtMs: number | null
  readonly sealedBy: string | null
  readonly parentSetId: string | null
  readonly caseRefs: readonly EvalSetCaseRef[]
  readonly createdBy: string
  readonly createdAtMs: number
}

export const decodeCuratedCase = (value: unknown): CuratedCase => {
  const record = recordOf(value, CURATED_CASE_TYPE)
  const v = record.values
  return {
    id: record.id,
    version: record.version,
    episodeId: str(v["episodeId"], "/episodeId"),
    decisionReceipt: receipt(obj(v["decisionReceipt"], "/decisionReceipt"), "/decisionReceipt"),
    outcomeReceipt: receipt(obj(v["outcomeReceipt"], "/outcomeReceipt"), "/outcomeReceipt"),
    question: str(v["question"], "/question"),
    expectedChoice: str(v["expectedChoice"], "/expectedChoice"),
    agreement: oneOf(v["agreement"], "/agreement", AGREEMENTS),
    protected: bool(v["protected"], "/protected"),
    note: text(v["note"], "/note"),
    curatedBy: str(v["curatedBy"], "/curatedBy"),
    curatedAtMs: int(v["curatedAtMs"], "/curatedAtMs"),
    evalSetIds: list(v["evalSetIds"], "/evalSetIds", (x, at) => str(x, at)),
  }
}

export const decodeEvalSet = (value: unknown): EvalSet => {
  const record = recordOf(value, EVAL_SET_TYPE)
  const v = record.values
  const status = oneOf(v["status"], "/status", ["unsealed", "sealed"] as const)
  const sealedAtMs = v["sealedAtMs"] === null || v["sealedAtMs"] === undefined ? null : int(v["sealedAtMs"], "/sealedAtMs")
  const sealedBy = text(v["sealedBy"], "/sealedBy")
  if ((status === "sealed") !== (sealedAtMs !== null)) throw new DecodeError("/sealedAtMs must be present exactly when status is sealed")
  if ((status === "sealed") !== (sealedBy !== null)) throw new DecodeError("/sealedBy must be present exactly when status is sealed")
  const setVersion = int(v["setVersion"], "/setVersion")
  if (setVersion < 1) throw new DecodeError("/setVersion must be at least 1")
  return {
    id: record.id,
    version: record.version,
    name: str(v["name"], "/name"),
    splitKey: str(v["splitKey"], "/splitKey"),
    setVersion,
    status,
    sealedAtMs,
    sealedBy,
    parentSetId: text(v["parentSetId"], "/parentSetId"),
    caseRefs: list(v["caseRefs"], "/caseRefs", (x, at) => {
      const ref = obj(x, at)
      return {
        caseId: str(ref["caseId"], `${at}/caseId`),
        episodeId: str(ref["episodeId"], `${at}/episodeId`),
        receiptHash: str(ref["receiptHash"], `${at}/receiptHash`),
        protected: bool(ref["protected"], `${at}/protected`),
        label: text(ref["label"], `${at}/label`),
      }
    }),
    createdBy: str(v["createdBy"], "/createdBy"),
    createdAtMs: int(v["createdAtMs"], "/createdAtMs"),
  }
}
