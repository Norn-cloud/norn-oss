import {
  MAX_INDENT_DEPTH,
  MAX_SOURCE_BYTES,
  NornLangError,
  type Diagnostic,
  type Span,
} from "./span.ts"

export type TokenKind =
  | "IDENT"
  | "INT"
  | "DEC"
  | "DATE"
  | "STRING"
  | "PIPE"
  | "PIPE_GT"
  | "ARROW"
  | "EQ"
  | "EQEQ"
  | "NE"
  | "LT"
  | "LE"
  | "GT"
  | "GE"
  | "PLUS"
  | "MINUS"
  | "STAR"
  | "COMMA"
  | "DOT"
  | "QUESTION"
  | "LPAREN"
  | "RPAREN"
  | "LBRACKET"
  | "RBRACKET"
  | "NEWLINE"
  | "INDENT"
  | "DEDENT"
  | "EOF"

export interface Token {
  readonly kind: TokenKind
  readonly text: string
  readonly span: Span
}

export interface LexResult {
  readonly tokens: readonly Token[]
  readonly commentSpans: readonly Span[]
}

export const RESERVED_EXPR_WORDS: ReadonlySet<string> = new Set([
  "and",
  "or",
  "not",
  "is",
  "in",
  "as",
  "where",
  "when",
  "require",
  "else",
])

export const RESERVED_VARIANTS: ReadonlySet<string> = new Set([
  "present",
  "absent",
  "true",
  "false",
  "none",
])

function isIdentStart(ch: string): boolean {
  const c = ch.charCodeAt(0)
  return (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95
}

function isIdentPart(ch: string): boolean {
  const c = ch.charCodeAt(0)
  return isIdentStart(ch) || (c >= 48 && c <= 57)
}

function isDigit(ch: string): boolean {
  const c = ch.charCodeAt(0)
  return c >= 48 && c <= 57
}

export function lexWithMeta(source: string, file = "<input>"): LexResult {
  const byteLen = Buffer.byteLength(source, "utf8")
  if (byteLen > MAX_SOURCE_BYTES) {
    throw new NornLangError([{
      code: "NORN-LANG-LIMIT-SIZE",
      severity: "error",
      message: `source exceeds ${MAX_SOURCE_BYTES} bytes (got ${byteLen})`,
      span: { file, start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 },
    }])
  }

  const normalized = source.replace(/\r\n/g, "\n").replace(/\r/g, "\n")
  const tokens: Token[] = []
  const commentSpans: Span[] = []
  const diagnostics: Diagnostic[] = []
  const indents: number[] = [0]
  const lines = normalized.split("\n")

  let offset = 0
  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const lineNum = lineIdx + 1
    const raw = lines[lineIdx] ?? ""
    const lineStart = offset

    let pos = 0
    while (pos < raw.length && (raw[pos] === " " || raw[pos] === "\t")) {
      if (raw[pos] === "\t") {
        diagnostics.push({
          code: "NORN-LANG-TAB",
          severity: "error",
          message: "tabs are forbidden; use spaces for indentation",
          span: {
            file,
            start: lineStart + pos,
            end: lineStart + pos + 1,
            line: lineNum,
            col: pos + 1,
            endLine: lineNum,
            endCol: pos + 2,
          },
        })
      }
      pos++
    }

    if (pos === raw.length) {
      offset += raw.length + 1
      continue
    }
    if (raw[pos] === "#") {
      commentSpans.push({
        file,
        start: lineStart + pos,
        end: lineStart + raw.length,
        line: lineNum,
        col: pos + 1,
        endLine: lineNum,
        endCol: raw.length + 1,
      })
      offset += raw.length + 1
      continue
    }

    const indent = pos
    const currentIndent = indents[indents.length - 1] ?? 0
    if (indent > currentIndent) {
      if (indents.length >= MAX_INDENT_DEPTH) {
        diagnostics.push({
          code: "NORN-LANG-LIMIT-DEPTH",
          severity: "error",
          message: `indentation depth exceeds ${MAX_INDENT_DEPTH}`,
          span: {
            file,
            start: lineStart,
            end: lineStart + indent,
            line: lineNum,
            col: 1,
            endLine: lineNum,
            endCol: indent + 1,
          },
        })
      } else {
        indents.push(indent)
        tokens.push({
          kind: "INDENT",
          text: "",
          span: {
            file,
            start: lineStart,
            end: lineStart + indent,
            line: lineNum,
            col: 1,
            endLine: lineNum,
            endCol: indent + 1,
          },
        })
      }
    } else if (indent < currentIndent) {
      while (indents.length > 1 && (indents[indents.length - 1] ?? 0) > indent) {
        indents.pop()
        tokens.push({
          kind: "DEDENT",
          text: "",
          span: {
            file,
            start: lineStart,
            end: lineStart + indent,
            line: lineNum,
            col: 1,
            endLine: lineNum,
            endCol: indent + 1,
          },
        })
      }
      if ((indents[indents.length - 1] ?? 0) !== indent) {
        diagnostics.push({
          code: "NORN-LANG-INDENT",
          severity: "error",
          message: `inconsistent dedent to column ${indent + 1}`,
          span: {
            file,
            start: lineStart,
            end: lineStart + indent,
            line: lineNum,
            col: 1,
            endLine: lineNum,
            endCol: indent + 1,
          },
        })
      }
    }

    while (pos < raw.length) {
      const ch = raw[pos]!
      if (ch === " ") {
        pos++
        continue
      }
      if (ch === "\t") {
        diagnostics.push({
          code: "NORN-LANG-TAB",
          severity: "error",
          message: "tabs are forbidden; use spaces",
          span: {
            file,
            start: lineStart + pos,
            end: lineStart + pos + 1,
            line: lineNum,
            col: pos + 1,
            endLine: lineNum,
            endCol: pos + 2,
          },
        })
        pos++
        continue
      }
      if (ch === "#") {
        commentSpans.push({
          file,
          start: lineStart + pos,
          end: lineStart + raw.length,
          line: lineNum,
          col: pos + 1,
          endLine: lineNum,
          endCol: raw.length + 1,
        })
        break
      }

      const startPos = pos
      const mkSpan = (endPos: number): Span => ({
        file,
        start: lineStart + startPos,
        end: lineStart + endPos,
        line: lineNum,
        col: startPos + 1,
        endLine: lineNum,
        endCol: endPos + 1,
      })

      const two = raw.slice(pos, pos + 2)
      if (two === "|>") {
        pos += 2
        tokens.push({ kind: "PIPE_GT", text: "|>", span: mkSpan(pos) })
        continue
      }
      if (two === "->") {
        pos += 2
        tokens.push({ kind: "ARROW", text: "->", span: mkSpan(pos) })
        continue
      }
      if (two === "==") {
        pos += 2
        tokens.push({ kind: "EQEQ", text: "==", span: mkSpan(pos) })
        continue
      }
      if (two === "!=") {
        pos += 2
        tokens.push({ kind: "NE", text: "!=", span: mkSpan(pos) })
        continue
      }
      if (two === "<=") {
        pos += 2
        tokens.push({ kind: "LE", text: "<=", span: mkSpan(pos) })
        continue
      }
      if (two === ">=") {
        pos += 2
        tokens.push({ kind: "GE", text: ">=", span: mkSpan(pos) })
        continue
      }

      if (ch === "|") {
        pos++
        tokens.push({ kind: "PIPE", text: "|", span: mkSpan(pos) })
        continue
      }
      if (ch === "=") {
        pos++
        tokens.push({ kind: "EQ", text: "=", span: mkSpan(pos) })
        continue
      }
      if (ch === "<") {
        pos++
        tokens.push({ kind: "LT", text: "<", span: mkSpan(pos) })
        continue
      }
      if (ch === ">") {
        pos++
        tokens.push({ kind: "GT", text: ">", span: mkSpan(pos) })
        continue
      }
      if (ch === "+") {
        pos++
        tokens.push({ kind: "PLUS", text: "+", span: mkSpan(pos) })
        continue
      }
      if (ch === "-") {
        pos++
        tokens.push({ kind: "MINUS", text: "-", span: mkSpan(pos) })
        continue
      }
      if (ch === "*") {
        pos++
        tokens.push({ kind: "STAR", text: "*", span: mkSpan(pos) })
        continue
      }
      if (ch === ",") {
        pos++
        tokens.push({ kind: "COMMA", text: ",", span: mkSpan(pos) })
        continue
      }
      if (ch === ".") {
        pos++
        tokens.push({ kind: "DOT", text: ".", span: mkSpan(pos) })
        continue
      }
      if (ch === "?") {
        pos++
        tokens.push({ kind: "QUESTION", text: "?", span: mkSpan(pos) })
        continue
      }
      if (ch === "(") {
        pos++
        tokens.push({ kind: "LPAREN", text: "(", span: mkSpan(pos) })
        continue
      }
      if (ch === ")") {
        pos++
        tokens.push({ kind: "RPAREN", text: ")", span: mkSpan(pos) })
        continue
      }
      if (ch === "[") {
        pos++
        tokens.push({ kind: "LBRACKET", text: "[", span: mkSpan(pos) })
        continue
      }
      if (ch === "]") {
        pos++
        tokens.push({ kind: "RBRACKET", text: "]", span: mkSpan(pos) })
        continue
      }

      if (ch === "\"") {
        pos++
        let decoded = ""
        let closed = false
        while (pos < raw.length) {
          const c = raw[pos]!
          if (c === "\"") {
            pos++
            closed = true
            break
          }
          if (c === "\\") {
            pos++
            if (pos >= raw.length) {
              break
            }
            const esc = raw[pos]!
            pos++
            if (esc === "\"") decoded += "\""
            else if (esc === "\\") decoded += "\\"
            else if (esc === "n") decoded += "\n"
            else if (esc === "r") decoded += "\r"
            else if (esc === "t") decoded += "\t"
            else if (esc === "b") decoded += "\b"
            else if (esc === "f") decoded += "\f"
            else if (esc === "u") {
              const hex = raw.slice(pos, pos + 4)
              if (/^[0-9a-fA-F]{4}$/.test(hex)) {
                decoded += String.fromCharCode(Number.parseInt(hex, 16))
                pos += 4
              } else {
                diagnostics.push({
                  code: "NORN-LANG-ESCAPE",
                  severity: "error",
                  message: `invalid unicode escape \\u${hex}`,
                  span: mkSpan(Math.min(pos + 4, raw.length)),
                })
              }
            } else {
              diagnostics.push({
                code: "NORN-LANG-ESCAPE",
                severity: "error",
                message: `unsupported string escape \\${esc}`,
                span: mkSpan(pos),
              })
            }
            continue
          }
          decoded += c
          pos++
        }
        if (!closed) {
          diagnostics.push({
            code: "NORN-LANG-UNTERMINATED-STRING",
            severity: "error",
            message: "unterminated string literal",
            span: mkSpan(pos),
          })
        }
        tokens.push({ kind: "STRING", text: decoded, span: mkSpan(pos) })
        continue
      }

      if (isDigit(ch)) {
        const dateSlice = raw.slice(pos, pos + 10)
        if (/^\d{4}-\d{2}-\d{2}$/.test(dateSlice) && (pos + 10 >= raw.length || !isIdentPart(raw[pos + 10]!))) {
          pos += 10
          tokens.push({ kind: "DATE", text: dateSlice, span: mkSpan(pos) })
          continue
        }
        while (pos < raw.length && isDigit(raw[pos]!)) {
          pos++
        }
        if (pos + 1 < raw.length && raw[pos] === "." && isDigit(raw[pos + 1]!)) {
          pos++
          while (pos < raw.length && isDigit(raw[pos]!)) {
            pos++
          }
          tokens.push({ kind: "DEC", text: raw.slice(startPos, pos), span: mkSpan(pos) })
        } else {
          tokens.push({ kind: "INT", text: raw.slice(startPos, pos), span: mkSpan(pos) })
        }
        continue
      }

      if (isIdentStart(ch)) {
        while (pos < raw.length && isIdentPart(raw[pos]!)) {
          pos++
        }
        tokens.push({ kind: "IDENT", text: raw.slice(startPos, pos), span: mkSpan(pos) })
        continue
      }

      pos++
      diagnostics.push({
        code: "NORN-LANG-CHAR",
        severity: "error",
        message: `unexpected character ${JSON.stringify(ch)}`,
        span: mkSpan(pos),
      })
    }

    tokens.push({
      kind: "NEWLINE",
      text: "\n",
      span: {
        file,
        start: lineStart + raw.length,
        end: lineStart + raw.length,
        line: lineNum,
        col: raw.length + 1,
        endLine: lineNum,
        endCol: raw.length + 1,
      },
    })
    offset += raw.length + 1
  }

  const endLine = lines.length
  const endCol = (lines[lines.length - 1]?.length ?? 0) + 1
  const eofSpan: Span = {
    file,
    start: normalized.length,
    end: normalized.length,
    line: endLine,
    col: endCol,
    endLine,
    endCol,
  }
  while (indents.length > 1) {
    indents.pop()
    tokens.push({ kind: "DEDENT", text: "", span: eofSpan })
  }
  tokens.push({ kind: "EOF", text: "", span: eofSpan })

  if (diagnostics.length > 0) {
    throw new NornLangError(diagnostics)
  }
  return { tokens, commentSpans }
}

export function lex(source: string, file = "<input>"): readonly Token[] {
  return lexWithMeta(source, file).tokens
}
