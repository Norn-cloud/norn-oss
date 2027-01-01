export const MAX_SOURCE_BYTES = 1_048_576
export const MAX_INDENT_DEPTH = 32
export const MAX_EXPR_DEPTH = 64

export interface Span {
  readonly file: string
  readonly start: number
  readonly end: number
  readonly line: number
  readonly col: number
  readonly endLine: number
  readonly endCol: number
}

export type DiagnosticSeverity = "error" | "warning"

export interface Diagnostic {
  readonly code: string
  readonly severity: DiagnosticSeverity
  readonly message: string
  readonly span: Span
  readonly artifactId?: string
  readonly pointer?: string
}

export class NornLangError extends Error {
  readonly diagnostics: readonly Diagnostic[]

  constructor(diagnostics: readonly Diagnostic[]) {
    super(diagnostics.map((d) => `${d.span.file}:${d.span.line}:${d.span.col} [${d.code}] ${d.message}`).join("\n"))
    this.name = "NornLangError"
    this.diagnostics = diagnostics
  }
}

export function mergeSpans(a: Span, b: Span): Span {
  return {
    file: a.file,
    start: Math.min(a.start, b.start),
    end: Math.max(a.end, b.end),
    line: a.line,
    col: a.col,
    endLine: b.endLine,
    endCol: b.endCol,
  }
}
