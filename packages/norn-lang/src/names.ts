import { NornLangError, type Span } from "./span.ts"

const SAFE_IDENT_RE = /^[A-Za-z_][A-Za-z0-9_]*$/
const SAFE_INT_RE = /^-?\d+$/

export const TS_RESERVED_WORDS: ReadonlySet<string> = new Set([
  "break",
  "case",
  "catch",
  "class",
  "const",
  "continue",
  "debugger",
  "default",
  "delete",
  "do",
  "else",
  "enum",
  "export",
  "extends",
  "false",
  "finally",
  "for",
  "function",
  "if",
  "import",
  "in",
  "instanceof",
  "new",
  "null",
  "return",
  "super",
  "switch",
  "this",
  "throw",
  "true",
  "try",
  "typeof",
  "var",
  "void",
  "while",
  "with",
  "yield",
  "let",
  "static",
  "implements",
  "interface",
  "package",
  "private",
  "protected",
  "public",
  "await",
  "eval",
  "arguments",
  "E",
  "T",
  "Norn",
  "Agg",
  "marking",
  "__domain",
])

export type DeclNamespaceKind =
  | "object"
  | "action"
  | "view"
  | "goal"
  | "permissions"
  | "labels"
  | "refusal"
  | "ledger"
  | "noOverlap"
  | "law"

export function assertSafeIdent(name: string, context: string, span: Span): string {
  if (typeof name !== "string" || !SAFE_IDENT_RE.test(name)) {
    throw new NornLangError([
      {
        code: "NORN-LANG-UNSAFE-IDENT",
        severity: "error",
        message: `unsafe identifier '${String(name)}' in ${context}`,
        span,
      },
    ])
  }
  return name
}

export function assertSafeIntegerLiteral(raw: string, context: string, span: Span): string {
  if (typeof raw !== "string" || !SAFE_INT_RE.test(raw)) {
    throw new NornLangError([
      {
        code: "NORN-LANG-UNSAFE-LITERAL",
        severity: "error",
        message: `unsafe integer literal '${String(raw)}' in ${context}`,
        span,
      },
    ])
  }
  return BigInt(raw).toString(10)
}

export function assertSafeFiniteNumber(value: number, context: string, span: Span): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new NornLangError([
      {
        code: "NORN-LANG-UNSAFE-LITERAL",
        severity: "error",
        message: `non-finite numeric value '${String(value)}' in ${context}`,
        span,
      },
    ])
  }
  return value
}

export function safeParamIdent(name: string, context: string, span: Span): string {
  assertSafeIdent(name, context, span)
  return TS_RESERVED_WORDS.has(name) ? `p_${name}` : name
}

export class TsNameScope {
  private readonly used = new Set<string>(TS_RESERVED_WORDS)
  private readonly bindings = new Map<string, string>()

  private key(kind: DeclNamespaceKind, rawName: string): string {
    return `${kind}:${rawName}`
  }

  private preferredName(kind: DeclNamespaceKind, rawName: string): string {
    switch (kind) {
      case "refusal":
        return `Refusal_${rawName}`
      case "ledger":
        return `Ledger_${rawName}`
      case "noOverlap":
        return `NoOverlap_${rawName}`
      case "law":
        return `Law_${rawName}`
      default:
        return rawName
    }
  }

  declare(kind: DeclNamespaceKind, rawName: string, span: Span): string {
    assertSafeIdent(rawName, `${kind} declaration`, span)
    const k = this.key(kind, rawName)
    const existing = this.bindings.get(k)
    if (existing !== undefined) {
      return existing
    }
    const preferred = this.preferredName(kind, rawName)
    let candidate = !this.used.has(preferred) ? preferred : `norn_${kind}_${rawName}`
    let suffix = 2
    while (this.used.has(candidate)) {
      candidate = `norn_${kind}_${rawName}_${suffix}`
      suffix += 1
    }
    this.used.add(candidate)
    this.bindings.set(k, candidate)
    return candidate
  }

  ref(kind: DeclNamespaceKind, rawName: string, span: Span): string {
    assertSafeIdent(rawName, `${kind} reference`, span)
    const existing = this.bindings.get(this.key(kind, rawName))
    if (existing !== undefined) {
      return existing
    }
    return this.preferredName(kind, rawName)
  }

  has(kind: DeclNamespaceKind, rawName: string): boolean {
    return this.bindings.has(this.key(kind, rawName))
  }
}
