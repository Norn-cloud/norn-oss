import { Schema } from "effect"

export class CellRefused extends Schema.TaggedError<CellRefused>()("CellRefused", {
  status: Schema.Number,
  code: Schema.String,
  message: Schema.String,
}) {}

export class CellUnavailable extends Schema.TaggedError<CellUnavailable>()("CellUnavailable", {
  status: Schema.Number,
}) {}

export class NotServed extends Schema.TaggedError<NotServed>()("NotServed", {
  what: Schema.String,
}) {}

export class Undecodable extends Schema.TaggedError<Undecodable>()("Undecodable", {
  what: Schema.String,
  issue: Schema.String,
}) {}

export const CellError = Schema.Union([CellRefused, CellUnavailable, NotServed, Undecodable])
export type CellError = typeof CellError.Type

export const cellErrorWords = (error: CellError): string => {
  switch (error._tag) {
    case "CellRefused":
      return error.message === "" ? `The cell refused this read (${error.code}).` : error.message
    case "CellUnavailable":
      return error.status === 0 ? "The cell did not answer." : `The cell did not answer (${error.status}).`
    case "NotServed":
      return `${error.what} not served by this cell yet.`
    case "Undecodable":
      return `The cell's answer for ${error.what} was not the document Studio reads.`
  }
}
