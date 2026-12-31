export interface RustByteRange {
  readonly start: number
  readonly end: number
}

export interface RustLineColSpan {
  readonly startLine: number
  readonly startCol: number
  readonly endLine: number
  readonly endCol: number
}

type TriState = "true" | "false" | "unknown"

const IDENT_CONTINUE_RE = /^[\p{XID_Continue}]/u
const IDENT_RE = /^[\p{XID_Start}_][\p{XID_Continue}]*/u

function isIdentContinueBefore(text: string, index: number): boolean {
  if (index <= 0) return false
  const prevUnit = text.charCodeAt(index - 1)
  const start = prevUnit >= 0xdc00 && prevUnit <= 0xdfff && index >= 2 ? index - 2 : index - 1
  return IDENT_CONTINUE_RE.test(text.slice(start, index))
}

function isIdentContinueAt(text: string, index: number): boolean {
  if (index < 0 || index >= text.length) return false
  const cp = text.codePointAt(index)
  if (cp === undefined) return false
  return IDENT_CONTINUE_RE.test(String.fromCodePoint(cp))
}

function blankExceptNewlines(text: string): string {
  return text.replace(/[^\n]/g, " ")
}

function escapeRegExp(literal: string): string {
  return literal.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
}

export function scanRust(source: string): { readonly noComments: string; readonly codeOnly: string } {
  let noComments = ""
  let codeOnly = ""
  let i = 0
  while (i < source.length) {
    const ch = source[i]!
    const next = source[i + 1]
    if (ch === "/" && next === "/") {
      const start = i
      while (i < source.length && source[i] !== "\n") i += 1
      const blanks = blankExceptNewlines(source.slice(start, i))
      noComments += blanks
      codeOnly += blanks
      continue
    }
    if (ch === "/" && next === "*") {
      const start = i
      let depth = 1
      i += 2
      while (i < source.length && depth > 0) {
        if (source[i] === "/" && source[i + 1] === "*") {
          depth += 1
          i += 2
        } else if (source[i] === "*" && source[i + 1] === "/") {
          depth -= 1
          i += 2
        } else {
          i += 1
        }
      }
      const blanks = blankExceptNewlines(source.slice(start, i))
      noComments += blanks
      codeOnly += blanks
      continue
    }
    if (
      (ch === "r" || (ch === "b" && next === "r") || (ch === "c" && next === "r")) &&
      !isIdentContinueBefore(source, i)
    ) {
      const start = i
      let j = ch === "r" ? i + 1 : i + 2
      let hashes = 0
      while (j < source.length && source[j] === "#") {
        hashes += 1
        j += 1
      }
      if (source[j] === '"') {
        j += 1
        const closing = `"${"#".repeat(hashes)}`
        const end = source.indexOf(closing, j)
        const stop = end === -1 ? source.length : end + closing.length
        const rawLit = source.slice(start, stop)
        noComments += rawLit
        codeOnly += blankExceptNewlines(rawLit)
        i = stop
        continue
      }
    }
    if (ch === "'" || (ch === "b" && next === "'")) {
      const charMatch = /^b?'(?:[^'\\\n]|\\(?:.|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}))'/u.exec(source.slice(i))
      if (charMatch) {
        noComments += charMatch[0]
        codeOnly += blankExceptNewlines(charMatch[0])
        i += charMatch[0].length
        continue
      }
    }
    if (ch === '"') {
      const start = i
      i += 1
      while (i < source.length) {
        const c = source[i]!
        i += 1
        if (c === "\\" && i < source.length) {
          i += 1
        } else if (c === '"') {
          break
        }
      }
      const lit = source.slice(start, i)
      noComments += lit
      codeOnly += blankExceptNewlines(lit)
      continue
    }
    noComments += ch
    codeOnly += ch
    i += 1
  }
  return { noComments, codeOnly }
}

function extractWrappedCall(expr: string): { readonly name: string; readonly inner: string } | null {
  const trimmed = expr.trim()
  const head = /^([A-Za-z_][A-Za-z0-9_]*)\s*\(/.exec(trimmed)
  if (!head) return null
  const openIdx = head[0].length - 1
  let depth = 0
  let inString = false
  for (let i = openIdx; i < trimmed.length; i += 1) {
    const ch = trimmed[i]!
    if (inString) {
      if (ch === "\\" && i + 1 < trimmed.length) {
        i += 1
      } else if (ch === '"') {
        inString = false
      }
      continue
    }
    if (ch === '"') {
      inString = true
    } else if (ch === "(") {
      depth += 1
    } else if (ch === ")") {
      depth -= 1
      if (depth === 0) {
        if (i !== trimmed.length - 1) return null
        return { name: head[1]!, inner: trimmed.slice(openIdx + 1, i) }
      }
    }
  }
  return null
}

function splitTopLevelArgsStrict(argList: string): readonly string[] | null {
  const parts: string[] = []
  let current = ""
  let depth = 0
  let inString = false
  let sawTrailingComma = false
  for (let i = 0; i < argList.length; i += 1) {
    const ch = argList[i]!
    if (inString) {
      current += ch
      if (ch === "\\" && i + 1 < argList.length) {
        i += 1
        current += argList[i]!
      } else if (ch === '"') {
        inString = false
      }
      continue
    }
    if (ch === '"') {
      inString = true
      sawTrailingComma = false
      current += ch
    } else if (ch === "(" || ch === "[" || ch === "{") {
      depth += 1
      sawTrailingComma = false
      current += ch
    } else if (ch === ")" || ch === "]" || ch === "}") {
      if (depth === 0) return null
      depth -= 1
      sawTrailingComma = false
      current += ch
    } else if (ch === "," && depth === 0) {
      const piece = current.trim()
      if (piece.length === 0) return null
      parts.push(piece)
      current = ""
      sawTrailingComma = true
    } else {
      if (!/\s/.test(ch)) sawTrailingComma = false
      current += ch
    }
  }
  if (inString || depth !== 0) return null
  const tail = current.trim()
  if (tail.length > 0) {
    parts.push(tail)
  } else if (sawTrailingComma && parts.length === 0) {
    return null
  }
  return parts
}

function evalCfgPredicate(expr: string, testEnabled: boolean): TriState {
  const trimmed = expr.trim()
  if (trimmed.length === 0) return "unknown"
  if (trimmed === "test") return testEnabled ? "true" : "false"
  const call = extractWrappedCall(trimmed)
  if (call) {
    const args = splitTopLevelArgsStrict(call.inner)
    if (args === null) return "unknown"
    if (call.name === "not") {
      if (args.length !== 1) return "unknown"
      const inner = evalCfgPredicate(args[0]!, testEnabled)
      if (inner === "true") return "false"
      if (inner === "false") return "true"
      return "unknown"
    }
    if (call.name === "all") {
      let hasUnknown = false
      for (const arg of args) {
        const val = evalCfgPredicate(arg, testEnabled)
        if (val === "false") return "false"
        if (val === "unknown") hasUnknown = true
      }
      return hasUnknown ? "unknown" : "true"
    }
    if (call.name === "any") {
      let hasUnknown = false
      for (const arg of args) {
        const val = evalCfgPredicate(arg, testEnabled)
        if (val === "true") return "true"
        if (val === "unknown") hasUnknown = true
      }
      return hasUnknown ? "unknown" : "false"
    }
    return "unknown"
  }
  return "unknown"
}

export function isTestOnlyCfgPredicate(expr: string): boolean {
  return evalCfgPredicate(expr, false) === "false" && evalCfgPredicate(expr, true) !== "false"
}

function findMatchingCloseBrace(codeOnly: string, openBrace: number): number {
  let depth = 0
  for (let i = openBrace; i < codeOnly.length; i += 1) {
    if (codeOnly[i] === "{") depth += 1
    else if (codeOnly[i] === "}") {
      depth -= 1
      if (depth === 0) return i
    }
  }
  return -1
}

function skipWhitespace(codeOnly: string, start: number): number {
  let i = start
  while (i < codeOnly.length && /\s/.test(codeOnly[i]!)) i += 1
  return i
}

function isKeywordAt(codeOnly: string, index: number, word: string): boolean {
  if (!codeOnly.startsWith(word, index)) return false
  if (isIdentContinueBefore(codeOnly, index) || isIdentContinueAt(codeOnly, index + word.length)) return false
  return true
}

function findMatchingDelim(codeOnly: string, openIdx: number): number {
  const open = codeOnly[openIdx]!
  const close = open === "(" ? ")" : open === "[" ? "]" : "}"
  let depth = 0
  for (let i = openIdx; i < codeOnly.length; i += 1) {
    if (codeOnly[i] === open) depth += 1
    else if (codeOnly[i] === close) {
      depth -= 1
      if (depth === 0) return i
    }
  }
  return -1
}

function hasOnlyInnerAttrsAndWhitespace(codeOnly: string, start: number, end: number): boolean {
  let i = start
  while (i < end) {
    i = skipWhitespace(codeOnly, i)
    if (i >= end) return true
    if (codeOnly[i] === "#") {
      let j = skipWhitespace(codeOnly, i + 1)
      if (codeOnly[j] !== "!") return false
      j = skipWhitespace(codeOnly, j + 1)
      if (codeOnly[j] !== "[") return false
      const closeBracket = findMatchingDelim(codeOnly, j)
      if (closeBracket === -1 || closeBracket >= end) return false
      i = closeBracket + 1
      continue
    }
    return false
  }
  return true
}

const GUARDED_ITEM_OR_BLOCK_RE =
  /^(?:(?:pub(?:\s*\([^)]*\))?|default|const|async|unsafe|extern)\s+)*(?:(?:mod|fn|impl|trait|struct|enum|const|static|type|use|let|if|match|for|while|loop)(?![\p{XID_Continue}])|union\s+(?!if(?![\p{XID_Continue}]))[\p{XID_Start}_][\p{XID_Continue}]*\s*(?:<|\{|where(?![\p{XID_Continue}]))|\{)/u

const ALLOW_ANGLES_RE =
  /^(?:(?:pub(?:\s*\([^)]*\))?|default|const|async|unsafe|extern)\s+)*(?:(?:fn|impl|trait|mod|struct|enum)(?![\p{XID_Continue}])|union\s+(?!if(?![\p{XID_Continue}]))[\p{XID_Start}_][\p{XID_Continue}]*\s*(?:<|\{|where(?![\p{XID_Continue}])))/u

function findGuardedItemSpan(codeOnly: string, attrEnd: number): RustByteRange | null {
  let i = attrEnd
  while (i < codeOnly.length) {
    i = skipWhitespace(codeOnly, i)
    if (codeOnly[i] === "#" && codeOnly[i + 1] === "[") {
      const closeBracket = findMatchingDelim(codeOnly, i + 1)
      if (closeBracket === -1) return null
      i = closeBracket + 1
      continue
    }
    break
  }
  if (i >= codeOnly.length) return null
  const itemStart = i
  const tail = codeOnly.slice(itemStart)
  if (!GUARDED_ITEM_OR_BLOCK_RE.test(tail)) return null
  const isIfStmt = isKeywordAt(codeOnly, itemStart, "if")
  const allowAngles = ALLOW_ANGLES_RE.test(tail)
  let parenDepth = 0
  let bracketDepth = 0
  let angleDepth = 0
  let innerBraceDepth = 0
  while (i < codeOnly.length) {
    const ch = codeOnly[i]!
    const prev = i > 0 ? codeOnly[i - 1]! : ""
    if (ch === "(") parenDepth += 1
    else if (ch === ")") {
      if (parenDepth === 0) return null
      parenDepth -= 1
    } else if (ch === "[") bracketDepth += 1
    else if (ch === "]") {
      if (bracketDepth === 0) return null
      bracketDepth -= 1
    } else if (ch === "{") {
      if (parenDepth === 0 && bracketDepth === 0 && angleDepth === 0 && innerBraceDepth === 0) {
        const closeBrace = findMatchingCloseBrace(codeOnly, i)
        if (closeBrace === -1) return null
        let finalEnd = closeBrace + 1
        if (isIfStmt) {
          let cursor = skipWhitespace(codeOnly, finalEnd)
          while (isKeywordAt(codeOnly, cursor, "else")) {
            cursor = skipWhitespace(codeOnly, cursor + 4)
            if (isKeywordAt(codeOnly, cursor, "if")) {
              const branchSpan = findGuardedItemSpan(codeOnly, cursor)
              if (!branchSpan) break
              finalEnd = branchSpan.end
              break
            }
            if (codeOnly[cursor] === "{") {
              const elseClose = findMatchingCloseBrace(codeOnly, cursor)
              if (elseClose === -1) break
              finalEnd = elseClose + 1
            }
            break
          }
        }
        return { start: itemStart, end: finalEnd }
      }
      innerBraceDepth += 1
    } else if (ch === "}") {
      if (innerBraceDepth > 0) innerBraceDepth -= 1
      else if (parenDepth === 0 && bracketDepth === 0 && angleDepth === 0) return null
    } else if (ch === ";" && parenDepth === 0 && bracketDepth === 0 && angleDepth === 0 && innerBraceDepth === 0) {
      return { start: itemStart, end: i + 1 }
    } else if (
      allowAngles &&
      parenDepth === 0 &&
      bracketDepth === 0 &&
      innerBraceDepth === 0 &&
      ch === "<"
    ) {
      angleDepth += 1
    } else if (
      allowAngles &&
      parenDepth === 0 &&
      bracketDepth === 0 &&
      innerBraceDepth === 0 &&
      ch === ">" &&
      prev !== "-" &&
      prev !== "=" &&
      angleDepth > 0
    ) {
      angleDepth -= 1
    }
    i += 1
  }
  return null
}

function mergeByteRanges(ranges: readonly RustByteRange[]): readonly RustByteRange[] {
  if (ranges.length === 0) return []
  const sorted = [...ranges].sort((a, b) => (a.start !== b.start ? a.start - b.start : a.end - b.end))
  const merged: RustByteRange[] = [sorted[0]!]
  for (let i = 1; i < sorted.length; i += 1) {
    const next = sorted[i]!
    const prev = merged[merged.length - 1]!
    if (next.start <= prev.end) {
      merged[merged.length - 1] = { start: prev.start, end: Math.max(prev.end, next.end) }
    } else {
      merged.push(next)
    }
  }
  return merged
}

export function findRustCfgTestByteRanges(source: string): readonly RustByteRange[] {
  const { noComments, codeOnly } = scanRust(source)
  const ranges: RustByteRange[] = []
  const delimStack: { readonly kind: "(" | "[" | "{"; readonly index: number }[] = []
  let atItemBoundary = true
  let i = 0
  while (i < codeOnly.length) {
    const ch = codeOnly[i]!
    if (/\s/.test(ch)) {
      i += 1
      continue
    }
    if (ch === "{") {
      delimStack.push({ kind: "{", index: i })
      atItemBoundary = true
      i += 1
      continue
    }
    if (ch === "(" || ch === "[") {
      delimStack.push({ kind: ch, index: i })
      atItemBoundary = false
      i += 1
      continue
    }
    if (ch === "}" || ch === ")" || ch === "]") {
      const expected = ch === "}" ? "{" : ch === ")" ? "(" : "["
      if (delimStack.length > 0 && delimStack[delimStack.length - 1]!.kind === expected) {
        delimStack.pop()
      }
      atItemBoundary = ch === "}"
      i += 1
      continue
    }
    if (ch === ";") {
      atItemBoundary = true
      i += 1
      continue
    }
    const identMatch = IDENT_RE.exec(codeOnly.slice(i))
    if (identMatch) {
      const ident = identMatch[0]!
      const endIdent = i + ident.length
      const afterIdent = skipWhitespace(codeOnly, endIdent)
      if (codeOnly[afterIdent] === "!" && codeOnly[afterIdent + 1] !== "=") {
        let macroBody = skipWhitespace(codeOnly, afterIdent + 1)
        if (ident === "macro_rules") {
          const nameMatch = IDENT_RE.exec(codeOnly.slice(macroBody))
          if (nameMatch) {
            macroBody = skipWhitespace(codeOnly, macroBody + nameMatch[0]!.length)
          }
        }
        const open = codeOnly[macroBody]
        if (open === "(" || open === "[" || open === "{") {
          const close = findMatchingDelim(codeOnly, macroBody)
          if (close !== -1) {
            atItemBoundary = open === "{"
            i = close + 1
            continue
          }
        }
      }
      atItemBoundary = false
      i = endIdent
      continue
    }
    if (ch === "#") {
      let j = skipWhitespace(codeOnly, i + 1)
      let isInner = false
      if (codeOnly[j] === "!") {
        isInner = true
        j = skipWhitespace(codeOnly, j + 1)
      }
      if (codeOnly[j] === "[") {
        const openBracket = j
        const closeBracket = findMatchingDelim(codeOnly, openBracket)
        if (closeBracket !== -1) {
          const topDelim = delimStack[delimStack.length - 1]
          const inBlockOrRoot = topDelim === undefined || topDelim.kind === "{"
          const rawAttr = noComments.slice(openBracket + 1, closeBracket).trim()
          const cfgCall = extractWrappedCall(rawAttr)
          if (inBlockOrRoot && cfgCall && cfgCall.name === "cfg" && isTestOnlyCfgPredicate(cfgCall.inner)) {
            if (isInner) {
              const prefixStart = topDelim === undefined ? 0 : topDelim.index + 1
              if (hasOnlyInnerAttrsAndWhitespace(codeOnly, prefixStart, i)) {
                if (topDelim === undefined) {
                  ranges.push({ start: 0, end: source.length })
                } else {
                  const enclosingClose = findMatchingCloseBrace(codeOnly, topDelim.index)
                  if (enclosingClose !== -1) {
                    ranges.push({ start: closeBracket + 1, end: enclosingClose + 1 })
                  }
                }
              }
            } else if (atItemBoundary) {
              const span = findGuardedItemSpan(codeOnly, closeBracket + 1)
              if (span) {
                ranges.push(span)
              }
            }
          }
          i = closeBracket + 1
          continue
        }
      }
    }
    atItemBoundary = false
    i += 1
  }
  return mergeByteRanges(ranges)
}

function buildLineStarts(source: string): readonly number[] {
  const starts: number[] = [0]
  for (let i = 0; i < source.length; i += 1) {
    if (source[i] === "\n") starts.push(i + 1)
  }
  return starts
}

function offsetToLineCol(source: string, lineStarts: readonly number[], offset: number): {
  readonly line: number
  readonly col: number
} {
  const clamped = Math.max(0, Math.min(offset, source.length))
  let lo = 0
  let hi = lineStarts.length - 1
  while (lo < hi) {
    const mid = Math.floor((lo + hi + 1) / 2)
    if (lineStarts[mid]! <= clamped) lo = mid
    else hi = mid - 1
  }
  const lineStart = lineStarts[lo]!
  const col = [...source.slice(lineStart, clamped)].length + 1
  return { line: lo + 1, col }
}

export function findRustTestOnlySpans(source: string): readonly RustLineColSpan[] {
  const ranges = findRustCfgTestByteRanges(source)
  if (ranges.length === 0) return []
  const lineStarts = buildLineStarts(source)
  const spans: RustLineColSpan[] = []
  for (const range of ranges) {
    if (range.end <= range.start) continue
    const startPos = offsetToLineCol(source, lineStarts, range.start)
    const endPos = offsetToLineCol(source, lineStarts, range.end - 1)
    spans.push({
      startLine: startPos.line,
      startCol: startPos.col,
      endLine: endPos.line,
      endCol: endPos.col,
    })
  }
  return spans
}

function rangeBlockPattern(start: number, end: number): string {
  const s = String(start)
  const e = String(end)
  let out = ""
  let wildcardCount = 0
  for (let i = 0; i < s.length; i += 1) {
    const a = s[i]!
    const b = e[i]!
    if (a === b) {
      if (wildcardCount > 0) {
        out += wildcardCount === 1 ? "[0-9]" : `[0-9]{${wildcardCount}}`
        wildcardCount = 0
      }
      out += a
    } else if (a === "0" && b === "9") {
      wildcardCount += 1
    } else {
      if (wildcardCount > 0) {
        out += wildcardCount === 1 ? "[0-9]" : `[0-9]{${wildcardCount}}`
        wildcardCount = 0
      }
      out += `[${a}-${b}]`
    }
  }
  if (wildcardCount > 0) {
    out += wildcardCount === 1 ? "[0-9]" : `[0-9]{${wildcardCount}}`
  }
  return out
}

function sameWidthRangePatterns(lo: number, hi: number, out: string[]): void {
  const s = String(lo)
  const e = String(hi)
  if (s === e) {
    out.push(s)
    return
  }
  let k = 0
  while (k < s.length && s[k] === e[k]) k += 1
  const rem = s.length - 1 - k
  const pow = 10 ** rem
  const loTailAllZero = lo % pow === 0
  const hiTailAllNine = (hi + 1) % pow === 0
  if (loTailAllZero && hiTailAllNine) {
    out.push(rangeBlockPattern(lo, hi))
    return
  }
  const loHead = Math.floor(lo / pow)
  const hiHead = Math.floor(hi / pow)
  let midStart = loHead
  if (!loTailAllZero) {
    sameWidthRangePatterns(lo, (loHead + 1) * pow - 1, out)
    midStart = loHead + 1
  }
  let midEnd = hiHead
  if (!hiTailAllNine) {
    midEnd = hiHead - 1
  }
  if (midStart <= midEnd) {
    out.push(rangeBlockPattern(midStart * pow, (midEnd + 1) * pow - 1))
  }
  if (!hiTailAllNine) {
    sameWidthRangePatterns(hiHead * pow, hi, out)
  }
}

export function intRangeRegex(low: number, high: number): string {
  if (!Number.isSafeInteger(low) || !Number.isSafeInteger(high) || low < 0 || high < low) {
    throw new Error(`invalid integer range [${low}, ${high}]`)
  }
  const patterns: string[] = []
  let cursor = low
  while (cursor <= high) {
    const digits = String(cursor).length
    const maxForWidth = 10 ** digits - 1
    const stop = Math.min(high, maxForWidth)
    sameWidthRangePatterns(cursor, stop, patterns)
    cursor = stop + 1
  }
  return patterns.length === 1 ? patterns[0]! : `(?:${patterns.join("|")})`
}

export function buildTestCodeExcludeRegexes(file: string, source: string): readonly string[] {
  const ranges = findRustCfgTestByteRanges(source)
  if (ranges.length === 0) return []
  const { codeOnly } = scanRust(source)
  const lineStarts = buildLineStarts(source)
  const lineCount = lineStarts.length
  const lineBounds = (lineOneBased: number): { readonly start: number; readonly end: number } => {
    const start = lineStarts[lineOneBased - 1]!
    const nextStart = lineOneBased < lineCount ? lineStarts[lineOneBased]! : source.length
    const end = nextStart > start && source[nextStart - 1] === "\n" ? nextStart - 1 : nextStart
    return { start, end }
  }

  const clauses: string[] = []
  for (const range of ranges) {
    if (range.end <= range.start) continue
    const startPos = offsetToLineCol(source, lineStarts, range.start)
    const endPos = offsetToLineCol(source, lineStarts, range.end - 1)
    const startBounds = lineBounds(startPos.line)
    const endBounds = lineBounds(endPos.line)
    const hasCodeBeforeStart = codeOnly.slice(startBounds.start, range.start).trim().length > 0
    const hasCodeAfterEnd = codeOnly.slice(range.end, endBounds.end).trim().length > 0

    if (startPos.line === endPos.line) {
      if (!hasCodeBeforeStart && !hasCodeAfterEnd) {
        clauses.push(`${startPos.line}:[0-9]+`)
      } else {
        clauses.push(`${startPos.line}:${intRangeRegex(startPos.col, endPos.col)}`)
      }
      continue
    }

    let fullStart = startPos.line
    let fullEnd = endPos.line
    if (hasCodeBeforeStart) {
      const startLineChars = [...source.slice(startBounds.start, startBounds.end)].length
      clauses.push(`${startPos.line}:${intRangeRegex(startPos.col, Math.max(startPos.col, startLineChars + 1))}`)
      fullStart = startPos.line + 1
    }
    if (hasCodeAfterEnd) {
      fullEnd = endPos.line - 1
    }
    if (fullStart <= fullEnd) {
      clauses.push(`${intRangeRegex(fullStart, fullEnd)}:[0-9]+`)
    }
    if (hasCodeAfterEnd) {
      clauses.push(`${endPos.line}:${intRangeRegex(1, endPos.col)}`)
    }
  }
  if (clauses.length === 0) return []
  const body = clauses.length === 1 ? clauses[0]! : `(?:${clauses.join("|")})`
  return [`^${escapeRegExp(file)}:${body}: `]
}

export interface CompoundCfgTestAttr {
  readonly line: number
  readonly predicate: string
}

export function findCompoundCfgTestAttrs(source: string): readonly CompoundCfgTestAttr[] {
  const { noComments, codeOnly } = scanRust(source)
  const lineStarts = buildLineStarts(source)
  const found: CompoundCfgTestAttr[] = []
  let i = 0
  while (i < codeOnly.length) {
    if (codeOnly[i] === "#") {
      let j = skipWhitespace(codeOnly, i + 1)
      if (codeOnly[j] === "!") j = skipWhitespace(codeOnly, j + 1)
      if (codeOnly[j] === "[") {
        const closeBracket = findMatchingDelim(codeOnly, j)
        if (closeBracket !== -1) {
          const rawAttr = noComments.slice(j + 1, closeBracket).trim()
          const cfgCall = extractWrappedCall(rawAttr)
          if (cfgCall && cfgCall.name === "cfg" && isTestOnlyCfgPredicate(cfgCall.inner)) {
            const predicate = cfgCall.inner.trim()
            if (predicate !== "test") {
              found.push({
                line: offsetToLineCol(source, lineStarts, i).line,
                predicate,
              })
            }
          }
          i = closeBracket + 1
          continue
        }
      }
    }
    i += 1
  }
  return found
}
