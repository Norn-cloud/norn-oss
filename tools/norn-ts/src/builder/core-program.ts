/**
 * Typed `CoreProgram` wire types and constructors for non-law authoring
 * builders (actions, mappings, decisions, widgets, views/transforms, flows).
 *
 * Mirrors `crates/norn-ir/src/v2/core.rs` and `crates/norn-ir/src/v2/ty.rs`
 * (including the seven text/temporal operations and `intervals-overlap`).
 */
import type { CoreBinOp, CoreOp, CoreRounding, CoreScaledOp, CoreType, CoreUnOp } from "../v2/core-wire.ts"

export type CoreWireUnOp = CoreUnOp
export type CoreWireBinOp = CoreBinOp
export type CoreWireScaledOp = CoreScaledOp

export interface CoreWireScaledProfile {
  readonly scale: number
  readonly rounding: CoreRounding
}

export type CoreWireLiteral = Extract<CoreOp, { readonly kind: "const" }>["value"]

export interface CoreWireReadPath {
  readonly alias: string
  readonly hops?: ReadonlyArray<string>
  readonly property: string
}

export interface CoreWireParam {
  readonly name: string
  readonly ty: CoreType
}

type CoreWireSharedOp = Exclude<CoreOp, { readonly kind: "read" | "exists" | "if" | "fold" }>

export type CoreWireOp =
  | CoreWireSharedOp
  | { readonly kind: "param"; readonly param: number }
  | { readonly kind: "read"; readonly path: CoreWireReadPath }
  | { readonly kind: "exists"; readonly path: CoreWireReadPath }
  | { readonly kind: "if"; readonly cond: number; readonly then: CoreWireBlock; readonly otherwise: CoreWireBlock }
  | { readonly kind: "match"; readonly table: number; readonly scrutinees: ReadonlyArray<number> }
  | { readonly kind: "fold"; readonly list: number; readonly init: number; readonly acc: number; readonly elem: number; readonly step: CoreWireBlock }
  | { readonly kind: "declassify"; readonly value: number; readonly rule: string }
  | { readonly kind: "endorse"; readonly value: number; readonly rule: string }

export interface CoreWireLet {
  readonly id: number
  readonly ty: CoreType
  readonly op: CoreWireOp
}

export interface CoreWireBlock {
  readonly lets: ReadonlyArray<CoreWireLet>
  readonly result: number
}

export interface CoreWireProgram {
  readonly params: ReadonlyArray<CoreWireParam>
  readonly tables?: ReadonlyArray<unknown>
  readonly body: CoreWireBlock
}

export const DEFAULT_TEXT_MAX_BYTES = 65_536
export const DEFAULT_LIST_MAX_LEN = 1_000
export const I64_MIN_TEXT = "-9223372036854775808" as const
export const I64_MAX_TEXT = "9223372036854775807" as const

const utf8ByteLength = (text: string): number => new TextEncoder().encode(text).length

const singleLet = (ty: CoreType, op: CoreWireOp): CoreWireProgram => ({ params: [], body: { lets: [{ id: 0, ty, op }], result: 0 } })

/** Parameter-free boolean constant CoreProgram. */
export function coreConstBool(value: boolean): CoreWireProgram {
  return singleLet({ kind: "bool" }, { kind: "const", value: { kind: "bool", value } })
}

/** Parameter-free text constant CoreProgram. */
export function coreConstText(value: string): CoreWireProgram {
  return singleLet({ kind: "text", maxBytes: utf8ByteLength(value) }, { kind: "const", value: { kind: "text", value } })
}

/** Parameter-free integer constant CoreProgram. */
export function coreConstInt(value: number): CoreWireProgram {
  return singleLet({ kind: "int", lo: value, hi: value }, { kind: "const", value: { kind: "int", value } })
}

/** Parameter-free enum constant CoreProgram. */
export function coreConstEnum(value: string, values: ReadonlyArray<string> = [value]): CoreWireProgram {
  return singleLet({ kind: "enum", values }, { kind: "const", value: { kind: "enum", value } })
}

/** Parameter-free typed property read CoreProgram. */
export function coreRead(alias: string, property: string, ty: CoreType, hops?: ReadonlyArray<string>): CoreWireProgram {
  const path: CoreWireReadPath = hops && hops.length > 0 ? { alias, hops, property } : { alias, property }
  return singleLet(ty, { kind: "read", path })
}

/**
 * Exact direct passthrough projection (`input.<column>`) matching
 * `norn_ir::direct_input_column`: one `Read` on alias `"input"`, no hops,
 * `id: 0`, `result: 0`, no params or tables.
 */
export function coreDirectInputColumn(column: string, ty: CoreType = { kind: "text", maxBytes: DEFAULT_TEXT_MAX_BYTES }): CoreWireProgram {
  return coreRead("input", column, ty)
}

/**
 * Exact 2-let trusted action stamp CoreProgram for authenticated principal
 * (`actor.subjectId`) or host commit clock (`clock.nowIso` / `clock.nowMillis`).
 */
export function coreActionStamp(
  root: "actor" | "clock",
  field: "subjectId" | "nowIso" | "nowMillis",
  ty?: CoreType,
): CoreWireProgram {
  const fieldTy: CoreType = ty ?? (
    field === "nowMillis"
      ? { kind: "int", lo: I64_MIN_TEXT, hi: I64_MAX_TEXT }
      : { kind: "text", maxBytes: DEFAULT_TEXT_MAX_BYTES }
  )
  return {
    params: [],
    body: {
      lets: [
        {
          id: 0,
          ty: { kind: "record", members: { [field]: fieldTy } },
          op: { kind: "read", path: { alias: "self", property: root } },
        },
        {
          id: 1,
          ty: fieldTy,
          op: { kind: "field", record: 0, field },
        },
      ],
      result: 1,
    },
  }
}

/** Parameter-free empty list CoreProgram with element type `elem`. */
export function coreEmptyList(elem: CoreType): CoreWireProgram {
  return singleLet({ kind: "list", elem, maxLen: 0 }, { kind: "list", items: [] })
}

/** Structural runtime check for a typed `CoreProgram` wire object. */
export function isCoreProgram(value: unknown): value is CoreWireProgram {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  const obj = value as Record<string, unknown>
  if (!Array.isArray(obj.params)) return false
  if (obj.tables !== undefined && !Array.isArray(obj.tables)) return false
  const body = obj.body
  if (typeof body !== "object" || body === null || Array.isArray(body)) return false
  const block = body as Record<string, unknown>
  return Array.isArray(block.lets) && typeof block.result === "number" && Number.isInteger(block.result)
}
