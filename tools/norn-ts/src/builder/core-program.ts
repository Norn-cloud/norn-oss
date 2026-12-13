/**
 * Typed `CoreProgram` wire types and constructors for non-law authoring
 * builders (actions, mappings, decisions, widgets, views/transforms, flows).
 *
 * Mirrors `crates/norn-ir/src/v2/core.rs` and `crates/norn-ir/src/v2/ty.rs`
 * (including the seven text/temporal operations and `intervals-overlap`).
 */
import type { CoreRounding, CoreType } from "../v2/core-wire.ts"

export type CoreWireUnOp = "not" | "neg" | "abs" | "is-some" | "len" | "trim"

export type CoreWireBinOp =
  | "add" | "sub" | "mul" | "min" | "max"
  | "eq" | "ne" | "lt" | "le" | "gt" | "ge"
  | "and" | "or"

export type CoreWireScaledOp = "add" | "subtract" | "multiply" | "divide"

export interface CoreWireScaledProfile {
  readonly scale: number
  readonly rounding: CoreRounding
}

export type CoreWireLiteral =
  | { readonly kind: "bool"; readonly value: boolean }
  | { readonly kind: "int"; readonly value: number | `${bigint}` }
  | { readonly kind: "decimal" | "text" | "enum" | "date"; readonly value: string }
  | { readonly kind: "none"; readonly value?: never }

export interface CoreWireReadPath {
  readonly alias: string
  readonly hops?: ReadonlyArray<string>
  readonly property: string
}

export interface CoreWireParam {
  readonly name: string
  readonly ty: CoreType
}

export type CoreWireOp =
  | { readonly kind: "const"; readonly value: CoreWireLiteral }
  | { readonly kind: "param"; readonly param: number }
  | { readonly kind: "read"; readonly path: CoreWireReadPath }
  | { readonly kind: "exists"; readonly path: CoreWireReadPath }
  | { readonly kind: "un"; readonly fun: CoreWireUnOp; readonly arg: number }
  | { readonly kind: "bin"; readonly fun: CoreWireBinOp; readonly lhs: number; readonly rhs: number }
  | { readonly kind: "div"; readonly num: number; readonly den: number; readonly rounding: CoreRounding; readonly scale: number }
  | { readonly kind: "date-add-months"; readonly date: number; readonly months: number; readonly mode: "clamp" | "reject" }
  | { readonly kind: "intervals-overlap"; readonly aStart: number; readonly aEnd: number; readonly bStart: number; readonly bEnd: number }
  | { readonly kind: "starts-with"; readonly text: number; readonly prefix: number }
  | { readonly kind: "take"; readonly text: number; readonly count: number }
  | { readonly kind: "days-between"; readonly from: number; readonly to: number }
  | { readonly kind: "add-days"; readonly date: number; readonly days: number }
  | { readonly kind: "add-seconds"; readonly instant: number; readonly seconds: number }
  | { readonly kind: "resolve-local-timestamp"; readonly local: number; readonly zone: number; readonly policy: number }
  | { readonly kind: "list-concat"; readonly lhs: number; readonly rhs: number }
  | { readonly kind: "scaled-binary"; readonly fun: CoreWireScaledOp; readonly lhs: number; readonly rhs: number; readonly scale: number; readonly rounding: CoreRounding }
  | { readonly kind: "if"; readonly cond: number; readonly then: CoreWireBlock; readonly otherwise: CoreWireBlock }
  | { readonly kind: "match"; readonly table: number; readonly scrutinees: ReadonlyArray<number> }
  | { readonly kind: "fold"; readonly list: number; readonly init: number; readonly acc: number; readonly elem: number; readonly step: CoreWireBlock }
  | { readonly kind: "unwrap"; readonly value: number }
  | { readonly kind: "record"; readonly fields: Readonly<Record<string, number>> }
  | { readonly kind: "list"; readonly items: ReadonlyArray<number> }
  | { readonly kind: "field"; readonly record: number; readonly field: string }
  | { readonly kind: "declassify"; readonly value: number; readonly rule: string }
  | { readonly kind: "endorse"; readonly value: number; readonly rule: string }
  | { readonly kind: "read-setting"; readonly key: string; readonly asOf?: number }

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

/** Parameter-free boolean constant CoreProgram. */
export function coreConstBool(value: boolean): CoreWireProgram {
  return {
    params: [],
    body: {
      lets: [{ id: 0, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value } } }],
      result: 0,
    },
  }
}

/** Parameter-free text constant CoreProgram. */
export function coreConstText(value: string): CoreWireProgram {
  return {
    params: [],
    body: {
      lets: [{ id: 0, ty: { kind: "text", maxBytes: utf8ByteLength(value) }, op: { kind: "const", value: { kind: "text", value } } }],
      result: 0,
    },
  }
}

/** Parameter-free integer constant CoreProgram. */
export function coreConstInt(value: number): CoreWireProgram {
  return {
    params: [],
    body: {
      lets: [{ id: 0, ty: { kind: "int", lo: value, hi: value }, op: { kind: "const", value: { kind: "int", value } } }],
      result: 0,
    },
  }
}

/** Parameter-free enum constant CoreProgram. */
export function coreConstEnum(value: string, values: ReadonlyArray<string> = [value]): CoreWireProgram {
  return {
    params: [],
    body: {
      lets: [{ id: 0, ty: { kind: "enum", values }, op: { kind: "const", value: { kind: "enum", value } } }],
      result: 0,
    },
  }
}

/** Parameter-free typed property read CoreProgram. */
export function coreRead(alias: string, property: string, ty: CoreType, hops?: ReadonlyArray<string>): CoreWireProgram {
  const path: CoreWireReadPath = hops && hops.length > 0 ? { alias, hops, property } : { alias, property }
  return {
    params: [],
    body: {
      lets: [{ id: 0, ty, op: { kind: "read", path } }],
      result: 0,
    },
  }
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
  return {
    params: [],
    body: {
      lets: [{ id: 0, ty: { kind: "list", elem, maxLen: 0 }, op: { kind: "list", items: [] } }],
      result: 0,
    },
  }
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
