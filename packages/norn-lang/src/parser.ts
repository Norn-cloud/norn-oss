import { MAX_VIEW_LIMIT } from "./ast.ts"
import type {
  ActionBindingNode,
  ActionInputNode,
  ActionNode,
  ActionOwnedRowNode,
  ActionReversesNode,
  AdditivityKind,
  BindingMode,
  CommandNode,
  ConsumptionKind,
  DomainNode,
  ExprNode,
  GoalNode,
  GoalObjectiveNode,
  GuardNode,
  LabelEntryNode,
  LabelsNode,
  LedgerClauseNode,
  LifecycleNode,
  LinkCardinality,
  LinkNode,
  NoOverlapNode,
  NornFile,
  NumericSign,
  ObjectLawNode,
  ObjectNode,
  OwnedRowsNode,
  PermissionsNode,
  PropertyNode,
  ReceiptNode,
  RefusalCategory,
  RefusalEntry,
  RefusalsNode,
  ReversibleNode,
  RoleGrantNode,
  StateEndingNode,
  TimerNode,
  TopLevelDecl,
  TransferNode,
  TransitionNode,
  TypeNode,
  UnitSpec,
  ViewNode,
  ViewOrderItem,
  ViewSelectExpr,
  ViewSelectItem,
  WriteNode,
} from "./ast.ts"
import { lex, RESERVED_EXPR_WORDS, RESERVED_VARIANTS, type Token, type TokenKind } from "./lexer.ts"
import { MAX_EXPR_DEPTH, mergeSpans, NornLangError, type Diagnostic, type Span } from "./span.ts"

const MAX_DECIMAL_SCALE = 18
const MAX_SAFE_INT_BIG = 9_007_199_254_740_991n

const REFUSAL_CATEGORIES: ReadonlySet<string> = new Set([
  "precondition",
  "permission",
  "conflict",
  "invalid",
  "limit",
])

const ADDITIVITY_KINDS: ReadonlySet<string> = new Set([
  "additive",
  "semi_additive",
  "non_additive",
])

class Parser {
  private readonly tokens: readonly Token[]
  private readonly file: string
  private pos = 0
  private readonly diagnostics: Diagnostic[] = []

  constructor(tokens: readonly Token[], file: string) {
    this.tokens = tokens
    this.file = file
  }

  private peek(offset = 0): Token {
    const idx = Math.min(this.pos + offset, this.tokens.length - 1)
    return this.tokens[idx]!
  }

  private advance(): Token {
    const tok = this.peek()
    if (tok.kind !== "EOF") {
      this.pos++
    }
    return tok
  }

  private at(kind: TokenKind, text?: string): boolean {
    const tok = this.peek()
    return tok.kind === kind && (text === undefined || tok.text === text)
  }

  private match(kind: TokenKind, text?: string): Token | null {
    if (this.at(kind, text)) {
      return this.advance()
    }
    return null
  }

  private expect(kind: TokenKind, text?: string): Token {
    const tok = this.peek()
    if (tok.kind === kind && (text === undefined || tok.text === text)) {
      return this.advance()
    }
    const wanted = text !== undefined ? `'${text}'` : kind
    this.fail("NORN-LANG-SYNTAX", `expected ${wanted}, found '${tok.text || tok.kind}'`, tok.span)
  }

  private fail(code: string, message: string, span: Span): never {
    this.diagnostics.push({ code, severity: "error", message, span })
    throw new NornLangError(this.diagnostics)
  }

  private assertDecimalLiteralScale(raw: string, span: Span): void {
    const dot = raw.indexOf(".")
    const scale = dot < 0 ? 0 : raw.length - dot - 1
    if (scale > MAX_DECIMAL_SCALE) {
      this.fail(
        "NORN-LANG-DECIMAL-SCALE",
        `decimal literal scale ${scale} must be at most ${MAX_DECIMAL_SCALE}`,
        span,
      )
    }
  }

  private skipNewlines(): void {
    while (this.at("NEWLINE")) {
      this.advance()
    }
  }

  private expectNewlineOrEof(): void {
    if (this.at("NEWLINE")) {
      this.advance()
      return
    }
    if (this.at("EOF") || this.at("DEDENT")) {
      return
    }
    const tok = this.peek()
    this.fail("NORN-LANG-SYNTAX", `unexpected trailing token '${tok.text || tok.kind}'`, tok.span)
  }

  private parseDottedName(): { readonly text: string; readonly span: Span } {
    const first = this.expect("IDENT")
    let text = first.text
    let span = first.span
    while (this.match("DOT")) {
      const next = this.expect("IDENT")
      text = `${text}.${next.text}`
      span = mergeSpans(span, next.span)
    }
    return { text, span }
  }

  private parseName(): Token {
    const tok = this.expect("IDENT")
    if (RESERVED_EXPR_WORDS.has(tok.text)) {
      this.fail("NORN-LANG-RESERVED", `'${tok.text}' is a reserved expression keyword and cannot be used as an identifier`, tok.span)
    }
    return tok
  }

  private parseSafeInt(
    raw: string,
    span: Span,
    label: string,
    opts?: { readonly min?: number; readonly max?: number; readonly code?: string },
  ): number {
    let big: bigint
    try {
      big = BigInt(raw)
    } catch {
      this.fail(opts?.code ?? "NORN-LANG-INT-RANGE", `invalid integer ${label} '${raw}'`, span)
    }
    if (big < -MAX_SAFE_INT_BIG || big > MAX_SAFE_INT_BIG) {
      this.fail(
        opts?.code ?? "NORN-LANG-INT-RANGE",
        `integer ${label} '${raw}' exceeds safe integer range (-9007199254740991..9007199254740991)`,
        span,
      )
    }
    const n = Number(big)
    if (opts?.min !== undefined && n < opts.min) {
      this.fail(
        opts?.code ?? "NORN-LANG-INT-RANGE",
        `integer ${label} '${raw}' must be at least ${opts.min}`,
        span,
      )
    }
    if (opts?.max !== undefined && n > opts.max) {
      this.fail(
        opts?.code ?? "NORN-LANG-INT-RANGE",
        `integer ${label} '${raw}' must be at most ${opts.max}`,
        span,
      )
    }
    return n
  }

  private parseSemver(): { readonly text: string; readonly span: Span } {
    const head = this.peek()
    if (head.kind === "DEC") {
      this.advance()
      if (!this.match("DOT")) {
        this.fail("NORN-LANG-VERSION", "domain version must use three-part semver (for example 1.0.0)", head.span)
      }
      const patch = this.expect("INT")
      return {
        text: `${head.text}.${patch.text}`,
        span: mergeSpans(head.span, patch.span),
      }
    }
    this.fail("NORN-LANG-VERSION", `domain version must use three-part semver (for example 1.0.0), found '${head.text || head.kind}'`, head.span)
  }

  parseFile(): NornFile {
    this.skipNewlines()
    const first = this.peek()
    let domain: DomainNode | null = null
    const declarations: TopLevelDecl[] = []

    while (!this.at("EOF")) {
      this.skipNewlines()
      if (this.at("EOF")) break

      const head = this.peek()
      if (head.kind !== "IDENT") {
        this.fail("NORN-LANG-SYNTAX", `expected top-level declaration, found '${head.text || head.kind}'`, head.span)
      }

      if (head.text === "workflow") {
        this.fail(
          "NORN-LANG-TIER2-WORKFLOW",
          "top-level 'workflow' requires Tier-2 durable workflow runtime support not yet enabled in v1.0",
          head.span,
        )
      }
      if (head.text === "law") {
        this.fail(
          "NORN-LANG-TIER2-MULTI-INSTANCE-LAW",
          "top-level cross-instance or grouped-sum 'law' requires Tier-2 engine support; place single-object laws inside 'object'",
          head.span,
        )
      }

      if (head.text === "domain") {
        if (domain !== null) {
          this.fail("NORN-LANG-DUP-DOMAIN", "a .norn file may declare at most one domain header", head.span)
        }
        domain = this.parseDomain()
      } else if (head.text === "refusals") {
        declarations.push(this.parseRefusals())
      } else if (head.text === "object") {
        declarations.push(this.parseObject())
      } else if (head.text === "action") {
        declarations.push(this.parseAction())
      } else if (head.text === "view") {
        declarations.push(this.parseView())
      } else if (head.text === "goal") {
        declarations.push(this.parseGoal())
      } else if (head.text === "permissions") {
        declarations.push(this.parsePermissions())
      } else if (head.text === "labels") {
        declarations.push(this.parseLabels())
      } else {
        this.fail("NORN-LANG-TOP-LEVEL", `unknown top-level declaration '${head.text}'`, head.span)
      }
    }

    if (domain === null) {
      this.fail("NORN-LANG-NO-DOMAIN", "every .norn module must begin with a 'domain' declaration", first.span)
    }

    const endSpan = declarations.length > 0 ? declarations[declarations.length - 1]!.span : domain.span
    return {
      file: this.file,
      domain,
      declarations,
      span: mergeSpans(domain.span, endSpan),
    }
  }

  private parseDomain(): DomainNode {
    const start = this.expect("IDENT", "domain")
    const ns = this.parseDottedName()
    this.expect("IDENT", "version")
    const ver = this.parseSemver()
    this.expectNewlineOrEof()

    const scope: string[] = []
    let access: string | null = null
    let timezone: string | undefined
    let endSpan = ver.span

    if (this.match("INDENT")) {
      while (!this.at("DEDENT") && !this.at("EOF")) {
        this.skipNewlines()
        if (this.at("DEDENT") || this.at("EOF")) break
        const kw = this.expect("IDENT")
        if (kw.text === "scoped_by") {
          const first = this.parseName()
          scope.push(first.text)
          endSpan = first.span
          while (this.match("COMMA")) {
            const next = this.parseName()
            scope.push(next.text)
            endSpan = next.span
          }
          this.expectNewlineOrEof()
        } else if (kw.text === "access") {
          const target = this.parseDottedName()
          access = target.text
          endSpan = target.span
          this.expectNewlineOrEof()
        } else if (kw.text === "timezone") {
          if (this.at("STRING")) {
            const tz = this.advance()
            timezone = tz.text
            endSpan = tz.span
          } else {
            const tz = this.parseDottedName()
            timezone = tz.text
            endSpan = tz.span
          }
          this.expectNewlineOrEof()
        } else {
          this.fail("NORN-LANG-DOMAIN-CLAUSE", `unknown domain clause '${kw.text}'`, kw.span)
        }
      }
      this.expect("DEDENT")
    }

    if (access === null) {
      this.fail("NORN-LANG-DOMAIN-ACCESS", "domain declaration requires an 'access' policy clause", start.span)
    }

    return {
      kind: "domain",
      namespace: ns.text,
      version: ver.text,
      scope,
      access,
      ...(timezone !== undefined ? { timezone } : {}),
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseRefusals(): RefusalsNode {
    const start = this.expect("IDENT", "refusals")
    this.expectNewlineOrEof()
    this.expect("INDENT")
    const entries: RefusalEntry[] = []
    let endSpan = start.span

    while (!this.at("DEDENT") && !this.at("EOF")) {
      this.skipNewlines()
      if (this.at("DEDENT") || this.at("EOF")) break
      const pipe = this.expect("PIPE")
      const code = this.parseName()
      let category: RefusalCategory | undefined
      let rowEnd = code.span
      if (this.match("IDENT", "as")) {
        const cat = this.expect("IDENT")
        if (!REFUSAL_CATEGORIES.has(cat.text)) {
          this.fail("NORN-LANG-REFUSAL-CATEGORY", `unknown refusal category '${cat.text}'`, cat.span)
        }
        category = cat.text as RefusalCategory
        rowEnd = cat.span
      }
      this.expectNewlineOrEof()
      entries.push({
        code: code.text,
        ...(category !== undefined ? { category } : {}),
        span: mergeSpans(pipe.span, rowEnd),
      })
      endSpan = rowEnd
    }
    this.expect("DEDENT")
    return { kind: "refusals", entries, span: mergeSpans(start.span, endSpan) }
  }

  private parseObject(): ObjectNode {
    const start = this.expect("IDENT", "object")
    const name = this.parseName()
    let endSpan = name.span
    const implementsList: string[] = []
    let extendsName: string | undefined
    let consumption: ConsumptionKind = "unrestricted"
    const markings: string[] = []

    if (this.match("IDENT", "formerly")) {
      this.fail("NORN-LANG-TIER2-RENAME", "'formerly' checked renames require Tier-2 migration engine support", this.peek().span)
    }

    if (this.match("IDENT", "extends")) {
      const parent = this.parseDottedName()
      extendsName = parent.text
      endSpan = parent.span
    }

    if (this.match("LBRACKET")) {
      const first = this.parseDottedName()
      implementsList.push(first.text)
      while (this.match("COMMA")) {
        implementsList.push(this.parseDottedName().text)
      }
      endSpan = this.expect("RBRACKET").span
    }

    if (this.at("IDENT", "affine") || this.at("IDENT", "linear") || this.at("IDENT", "one_time")) {
      const mode = this.advance()
      consumption = mode.text === "linear" ? "linear" : "affine"
      endSpan = mode.span
      if (this.at("IDENT", "affine") || this.at("IDENT", "linear") || this.at("IDENT", "one_time")) {
        this.fail(
          "NORN-LANG-DUPLICATE-CONSUMPTION",
          "an object may declare at most one consumption modifier ('affine', 'linear', or 'one_time')",
          this.peek().span,
        )
      }
    }

    if (this.match("IDENT", "restricted")) {
      this.expect("IDENT", "to")
      const m = this.parseDottedName()
      markings.push(m.text)
      endSpan = m.span
      while (this.match("COMMA")) {
        const next = this.parseDottedName()
        markings.push(next.text)
        endSpan = next.span
      }
    }

    this.expectNewlineOrEof()

    let immutable = false
    let reversible: ReversibleNode | undefined
    const properties: PropertyNode[] = []
    const links: LinkNode[] = []
    const ownedRows: OwnedRowsNode[] = []
    const unique: string[][] = []
    let lifecycle: LifecycleNode | undefined
    const ledgers: LedgerClauseNode[] = []
    const noOverlaps: NoOverlapNode[] = []
    const laws: ObjectLawNode[] = []

    if (this.match("INDENT")) {
      while (!this.at("DEDENT") && !this.at("EOF")) {
        this.skipNewlines()
        if (this.at("DEDENT") || this.at("EOF")) break

        if (
          this.at("IDENT", "immutable") &&
          (this.peek(1).kind === "NEWLINE" || this.peek(1).kind === "DEDENT" || this.peek(1).kind === "EOF")
        ) {
          if (immutable) {
            this.fail("NORN-LANG-DUP-IMMUTABLE", "an object may declare 'immutable' at most once", this.peek().span)
          }
          const immTok = this.advance()
          immutable = true
          endSpan = immTok.span
          this.expectNewlineOrEof()
        } else if (this.at("IDENT", "reversible") && this.peek(1).text !== "as") {
          if (reversible !== undefined) {
            this.fail("NORN-LANG-DUP-REVERSIBLE", "an object may declare at most one 'reversible' clause", this.peek().span)
          }
          reversible = this.parseReversibleClause()
          endSpan = reversible.span
        } else if (this.at("IDENT", "states")) {
          if (lifecycle !== undefined) {
            this.fail("NORN-LANG-DUP-STATES", "an object may declare at most one 'states' block", this.peek().span)
          }
          lifecycle = this.parseLifecycle()
          endSpan = lifecycle.span
        } else if (this.at("IDENT", "unique")) {
          const u = this.parseUniqueClause()
          unique.push(u.fields)
          endSpan = u.span
        } else if (this.at("IDENT", "ledger")) {
          const l = this.parseLedgerClause()
          ledgers.push(l)
          endSpan = l.span
        } else if (this.at("IDENT", "no") && this.peek(1).text === "overlap") {
          const no = this.parseNoOverlapClause()
          noOverlaps.push(no)
          endSpan = no.span
        } else if (this.at("IDENT", "owns")) {
          const owned = this.parseOwnedRowsClause()
          ownedRows.push(owned)
          endSpan = owned.span
        } else if (this.at("IDENT", "law")) {
          const law = this.parseObjectLaw()
          laws.push(law)
          endSpan = law.span
        } else if (this.at("IDENT", "link")) {
          const link = this.parseLinkLine()
          links.push(link)
          endSpan = link.span
        } else if (this.at("IDENT", "formerly")) {
          this.fail("NORN-LANG-TIER2-RENAME", "'formerly' checked renames require Tier-2 migration engine support", this.peek().span)
        } else {
          const prop = this.parsePropertyLine()
          if (prop.unique) {
            unique.push([prop.node.name])
          }
          properties.push(prop.node)
          endSpan = prop.node.span
        }
      }
      this.expect("DEDENT")
    }

    if (lifecycle !== undefined) {
      const statusProp = properties.find((p) => p.name === "status" && p.createOnly === true)
      if (statusProp !== undefined) {
        this.fail(
          "NORN-LANG-PROP-MOD",
          "'create_only' cannot be declared on the lifecycle 'status' property",
          statusProp.span,
        )
      }
    }

    return {
      kind: "object",
      name: name.text,
      implements: implementsList,
      ...(extendsName !== undefined ? { extends: extendsName } : {}),
      consumption,
      ...(immutable ? { immutable: true } : {}),
      ...(reversible !== undefined ? { reversible } : {}),
      markings,
      properties,
      links,
      ownedRows,
      unique,
      ...(lifecycle !== undefined ? { lifecycle } : {}),
      ledgers,
      noOverlaps,
      laws,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseReversibleClause(): ReversibleNode {
    const start = this.expect("IDENT", "reversible")
    const orderTok = this.expect("IDENT")
    if (orderTok.text === "any") {
      this.expectNewlineOrEof()
      return { order: "any", span: mergeSpans(start.span, orderTok.span) }
    }
    if (orderTok.text === "latest_first") {
      this.expect("IDENT", "by")
      const parent = this.parseName()
      this.expectNewlineOrEof()
      return { order: "latest_first", parent: parent.text, span: mergeSpans(start.span, parent.span) }
    }
    this.fail(
      "NORN-LANG-REVERSIBLE",
      `reversible order '${orderTok.text}' must be 'any' or 'latest_first by <parentLink>'`,
      orderTok.span,
    )
  }

  private parseOwnedRowsClause(): OwnedRowsNode {
    const start = this.expect("IDENT", "owns")
    const name = this.parseName()
    this.expect("IDENT", "of")
    const target = this.parseDottedName()
    this.expect("IDENT", "max")
    const maxTok = this.expect("INT")
    let cascade = true
    let endSpan = maxTok.span
    if (this.match("COMMA")) {
      const mod = this.expect("IDENT")
      if (mod.text === "no_cascade") {
        cascade = false
        endSpan = mod.span
      } else {
        this.fail("NORN-LANG-OWNED-ROWS", `unknown owned rows modifier '${mod.text}'`, mod.span)
      }
    } else if (this.match("IDENT", "no_cascade")) {
      cascade = false
      endSpan = this.tokens[this.pos - 1]!.span
    }
    this.expectNewlineOrEof()
    return {
      name: name.text,
      of: target.text,
      max: this.parseSafeInt(maxTok.text, maxTok.span, "owned rows max", { min: 1 }),
      cascade,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseNoOverlapClause(): NoOverlapNode {
    const start = this.expect("IDENT", "no")
    this.expect("IDENT", "overlap")
    const id = this.parseName()
    this.expect("IDENT", "on")
    const startProp = this.parseName()
    this.expect("IDENT", "to")
    const endProp = this.parseName()
    const groupBy: string[] = []
    let endSpan = endProp.span
    if (this.match("IDENT", "per")) {
      const first = this.parseName()
      groupBy.push(first.text)
      endSpan = first.span
      while (this.match("COMMA")) {
        const next = this.parseName()
        groupBy.push(next.text)
        endSpan = next.span
      }
    }
    this.expectNewlineOrEof()
    return {
      id: id.text,
      start: startProp.text,
      end: endProp.text,
      groupBy,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseUniqueClause(): { readonly fields: string[]; readonly span: Span } {
    const start = this.expect("IDENT", "unique")
    const fields: string[] = []
    let endSpan = start.span
    if (this.match("LPAREN")) {
      fields.push(this.parseName().text)
      while (this.match("COMMA")) {
        fields.push(this.parseName().text)
      }
      endSpan = this.expect("RPAREN").span
    } else {
      const first = this.parseName()
      fields.push(first.text)
      endSpan = first.span
      while (this.match("COMMA")) {
        const next = this.parseName()
        fields.push(next.text)
        endSpan = next.span
      }
    }
    this.expectNewlineOrEof()
    return { fields, span: mergeSpans(start.span, endSpan) }
  }

  private parseLedgerClause(): LedgerClauseNode {
    const start = this.expect("IDENT", "ledger")
    const id = this.parseName()
    this.expect("IDENT", "on")
    const prop = this.parseName()
    let unit: string | undefined
    let negative = false
    let endSpan = prop.span
    while (this.match("COMMA")) {
      if (this.match("IDENT", "unit")) {
        const u = this.parseDottedName()
        unit = u.text
        endSpan = u.span
      } else if (this.match("IDENT", "allow_negative")) {
        negative = true
        endSpan = this.tokens[this.pos - 1]!.span
      } else {
        const tok = this.peek()
        this.fail("NORN-LANG-LEDGER", `unexpected ledger modifier '${tok.text || tok.kind}'`, tok.span)
      }
    }
    this.expectNewlineOrEof()
    return {
      id: id.text,
      property: prop.text,
      ...(unit !== undefined ? { unit } : {}),
      negative,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseLinkLine(): LinkNode {
    const start = this.expect("IDENT", "link")
    const name = this.parseName()
    this.expect("IDENT", "to")
    const target = this.parseDottedName()
    let cardinality: LinkCardinality = "one"
    let endSpan = target.span
    if (this.match("LPAREN")) {
      const card = this.expect("IDENT")
      if (card.text === "one" || card.text === "optional" || card.text === "many" || card.text === "oneOrMore") {
        cardinality = card.text
      } else {
        this.fail("NORN-LANG-CARDINALITY", `unknown link cardinality '${card.text}'`, card.span)
      }
      endSpan = this.expect("RPAREN").span
    }
    this.expectNewlineOrEof()
    return {
      name: name.text,
      target: target.text,
      cardinality,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parsePropertyLine(): { readonly node: PropertyNode; readonly unique: boolean } {
    const name = this.parseName()
    this.expect("IDENT", "as")
    let ty = this.parseType(true)
    const markings: string[] = []
    let protectedBy: string | undefined
    let createOnly = false
    let createOnlySpan: Span | undefined
    let unique = false
    let uniqueSpan: Span | undefined
    let endSpan = ty.span

    while (this.match("COMMA")) {
      if (this.match("IDENT", "unique")) {
        unique = true
        uniqueSpan = this.tokens[this.pos - 1]!.span
        endSpan = uniqueSpan
      } else if (this.match("IDENT", "create_only")) {
        const modTok = this.tokens[this.pos - 1]!
        if (createOnly) {
          this.fail("NORN-LANG-PROP-MOD", "duplicate 'create_only' modifier on property", modTok.span)
        }
        createOnly = true
        createOnlySpan = modTok.span
        endSpan = modTok.span
      } else if (this.match("IDENT", "non_blank")) {
        const modTok = this.tokens[this.pos - 1]!
        ty = this.attachNonBlank(ty, modTok.span)
        endSpan = modTok.span
      } else if (this.at("IDENT") && ADDITIVITY_KINDS.has(this.peek().text)) {
        const addTok = this.advance()
        ty = this.attachAdditivity(ty, addTok.text as AdditivityKind, addTok.span)
        endSpan = addTok.span
      } else if (this.match("IDENT", "restricted")) {
        this.expect("IDENT", "to")
        const m = this.parseDottedName()
        markings.push(m.text)
        endSpan = m.span
      } else if (this.match("IDENT", "protected")) {
        this.expect("IDENT", "by")
        const m = this.parseDottedName()
        protectedBy = m.text
        endSpan = m.span
      } else {
        const tok = this.peek()
        this.fail("NORN-LANG-PROP-MOD", `unexpected property modifier '${tok.text || tok.kind}'`, tok.span)
      }
    }

    if (ty.kind === "through") {
      if (createOnly) {
        this.fail("NORN-LANG-PROP-MOD", "'create_only' is not valid on 'through' properties", createOnlySpan ?? ty.span)
      }
      if (markings.length > 0 || protectedBy !== undefined) {
        this.fail(
          "NORN-LANG-PROP-MOD",
          "'through' properties inherit markings from the target property; do not specify 'restricted to' or 'protected by'",
          ty.span,
        )
      }
      if (unique) {
        this.fail("NORN-LANG-PROP-MOD", "'unique' is not valid on virtual 'through' properties", uniqueSpan ?? ty.span)
      }
    } else if (ty.kind === "snapshot") {
      if (createOnly) {
        this.fail(
          "NORN-LANG-PROP-MOD",
          "'create_only' is redundant on 'snapshot' properties; snapshots are implicitly create-only",
          createOnlySpan ?? ty.span,
        )
      }
    } else if (ty.kind === "derivedCount" || ty.kind === "derivedSum") {
      if (createOnly) {
        this.fail(
          "NORN-LANG-PROP-MOD",
          "'create_only' is not valid on kernel-maintained derived aggregate properties",
          createOnlySpan ?? ty.span,
        )
      }
    }

    this.expectNewlineOrEof()

    if ((ty.kind === "derivedCount" || ty.kind === "derivedSum") && this.match("INDENT")) {
      let hi: number | undefined
      let where: ExprNode | undefined
      let negateWhen: ExprNode | undefined
      while (!this.at("DEDENT") && !this.at("EOF")) {
        this.skipNewlines()
        if (this.at("DEDENT") || this.at("EOF")) break
        this.expect("PIPE")
        const kw = this.expect("IDENT")
        if (kw.text === "hi") {
          if (ty.kind !== "derivedCount") {
            this.fail("NORN-LANG-DERIVED-RAIL", "'hi' rail is only valid on 'derived_count' properties", kw.span)
          }
          if (hi !== undefined) {
            this.fail("NORN-LANG-DERIVED-RAIL", "duplicate 'hi' rail on 'derived_count' property", kw.span)
          }
          const n = this.expect("INT")
          hi = this.parseSafeInt(n.text, n.span, "derived_count hi", { min: 1 })
          endSpan = n.span
          this.expectNewlineOrEof()
        } else if (kw.text === "where") {
          if (where !== undefined) {
            this.fail("NORN-LANG-DERIVED-RAIL", "duplicate 'where' rail on derived property", kw.span)
          }
          where = this.parseExpr(0)
          endSpan = where.span
          this.expectNewlineOrEof()
        } else if (kw.text === "negate_when") {
          if (ty.kind !== "derivedSum") {
            this.fail("NORN-LANG-DERIVED-RAIL", "'negate_when' rail is only valid on 'derived_sum' properties", kw.span)
          }
          if (negateWhen !== undefined) {
            this.fail("NORN-LANG-DERIVED-RAIL", "duplicate 'negate_when' rail on 'derived_sum' property", kw.span)
          }
          negateWhen = this.parseExpr(0)
          endSpan = negateWhen.span
          this.expectNewlineOrEof()
        } else {
          this.fail("NORN-LANG-DERIVED-RAIL", `unknown derived aggregate rail '${kw.text}'`, kw.span)
        }
      }
      this.expect("DEDENT")
      if (ty.kind === "derivedCount") {
        ty = {
          ...ty,
          ...(hi !== undefined ? { hi } : {}),
          ...(where !== undefined ? { where } : {}),
          span: mergeSpans(ty.span, endSpan),
        }
      } else {
        ty = {
          ...ty,
          ...(where !== undefined ? { where } : {}),
          ...(negateWhen !== undefined ? { negateWhen } : {}),
          span: mergeSpans(ty.span, endSpan),
        }
      }
    }

    return {
      unique,
      node: {
        name: name.text,
        ty,
        ...(createOnly ? { createOnly: true } : {}),
        markings,
        ...(protectedBy !== undefined ? { protectedBy } : {}),
        span: mergeSpans(name.span, endSpan),
      },
    }
  }

  private attachNonBlank(ty: TypeNode, span: Span): TypeNode {
    if (ty.kind === "option") {
      return {
        ...ty,
        inner: this.attachNonBlank(ty.inner, span),
        span: mergeSpans(ty.span, span),
      }
    }
    if (ty.kind === "text") {
      return { ...ty, nonBlank: true, span: mergeSpans(ty.span, span) }
    }
    this.fail("NORN-LANG-PROP-MOD", "'non_blank' is only valid on Text types", span)
  }

  private attachAdditivity(ty: TypeNode, additivity: AdditivityKind, span: Span): TypeNode {
    if (ty.kind === "derivedSum") {
      return {
        ...ty,
        sumType: this.attachAdditivity(ty.sumType, additivity, span),
        span: mergeSpans(ty.span, span),
      }
    }
    if (ty.kind === "option") {
      return {
        ...ty,
        inner: this.attachAdditivity(ty.inner, additivity, span),
        span: mergeSpans(ty.span, span),
      }
    }
    if (ty.kind === "decimal") {
      return { ...ty, additivity, span: mergeSpans(ty.span, span) }
    }
    if (ty.kind === "namedDecimal") {
      return { ...ty, additivity, span: mergeSpans(ty.span, span) }
    }
    if (ty.kind === "int") {
      return {
        kind: "decimal",
        scale: 0,
        lo: ty.lo,
        hi: ty.hi,
        additivity,
        span: mergeSpans(ty.span, span),
      }
    }
    this.fail("NORN-LANG-PROP-MOD", `'${additivity}' is only valid on numeric/decimal types`, span)
  }

  private parseType(allowPropertyOnly = false): TypeNode {
    const tok = this.peek()
    let base: TypeNode

    if (
      tok.kind === "IDENT" &&
      (tok.text === "through" || tok.text === "snapshot" || tok.text === "derived_count" || tok.text === "derived_sum") &&
      this.peek(1).kind === "IDENT"
    ) {
      if (!allowPropertyOnly) {
        this.fail(
          "NORN-LANG-PROP-ONLY-TYPE",
          `'${tok.text}' is only valid as a top-level object property type`,
          tok.span,
        )
      }
      if (tok.text === "through" || tok.text === "snapshot") {
        const kw = this.advance()
        const path = this.parseDottedName()
        const segments = path.text.split(".")
        if (segments.length < 2) {
          this.fail(
            "NORN-LANG-LINK-PATH",
            `'${kw.text}' requires at least one link hop and a property (for example '${kw.text} order.name')`,
            path.span,
          )
        }
        const hops = segments.slice(0, -1)
        const property = segments[segments.length - 1]!
        if (hops.length > 8) {
          this.fail("NORN-LANG-LINK-PATH", `'${kw.text}' link path must contain at most 8 hops`, path.span)
        }
        for (const seg of segments) {
          if (RESERVED_EXPR_WORDS.has(seg)) {
            this.fail("NORN-LANG-RESERVED", `'${seg}' is a reserved expression keyword and cannot be used in a '${kw.text}' path`, path.span)
          }
        }
        if (this.at("QUESTION")) {
          this.fail("NORN-LANG-PROP-ONLY-TYPE", `cannot wrap '${kw.text}' in '?'`, this.peek().span)
        }
        return {
          kind: kw.text === "through" ? "through" : "snapshot",
          hops,
          property,
          span: mergeSpans(kw.span, path.span),
        }
      }
      if (tok.text === "derived_count") {
        const kw = this.advance()
        const from = this.parseDottedName()
        this.expect("IDENT", "via")
        const via = this.parseName()
        if (this.at("QUESTION")) {
          this.fail("NORN-LANG-PROP-ONLY-TYPE", "cannot wrap 'derived_count' in '?'", this.peek().span)
        }
        return {
          kind: "derivedCount",
          from: from.text,
          via: via.text,
          span: mergeSpans(kw.span, via.span),
        }
      }
      const kw = this.advance()
      const target = this.parseDottedName()
      const lastDot = target.text.lastIndexOf(".")
      if (lastDot <= 0 || lastDot === target.text.length - 1) {
        this.fail(
          "NORN-LANG-DERIVED",
          "'derived_sum' requires '<Object>.<field>' (for example 'derived_sum Entry.amount via account as 0.00 to 1000.00')",
          target.span,
        )
      }
      const from = target.text.slice(0, lastDot)
      const field = target.text.slice(lastDot + 1)
      if (RESERVED_EXPR_WORDS.has(field)) {
        this.fail("NORN-LANG-RESERVED", `'${field}' is a reserved expression keyword`, target.span)
      }
      this.expect("IDENT", "via")
      const via = this.parseName()
      this.expect("IDENT", "as")
      const sumType = this.parseType(false)
      if (
        sumType.kind !== "int" &&
        sumType.kind !== "namedInt" &&
        sumType.kind !== "decimal" &&
        sumType.kind !== "namedDecimal"
      ) {
        this.fail(
          "NORN-LANG-DERIVED",
          "'derived_sum' target type must be a non-optional integer or decimal type",
          sumType.span,
        )
      }
      if (this.at("QUESTION")) {
        this.fail("NORN-LANG-PROP-ONLY-TYPE", "cannot wrap 'derived_sum' in '?'", this.peek().span)
      }
      return {
        kind: "derivedSum",
        from,
        field,
        via: via.text,
        sumType,
        span: mergeSpans(kw.span, sumType.span),
      }
    }

    if (tok.kind === "IDENT" && tok.text === "Bool") {
      this.advance()
      base = { kind: "bool", span: tok.span }
    } else if (tok.kind === "IDENT" && tok.text === "Date") {
      this.advance()
      base = { kind: "date", span: tok.span }
    } else if (tok.kind === "IDENT" && tok.text === "Instant") {
      this.advance()
      base = { kind: "instant", span: tok.span }
    } else if (tok.kind === "IDENT" && tok.text === "Text") {
      this.advance()
      this.expect("IDENT", "up")
      this.expect("IDENT", "to")
      const n = this.expect("INT")
      const bytes = this.expect("IDENT", "bytes")
      base = {
        kind: "text",
        maxBytes: this.parseSafeInt(n.text, n.span, "text maxBytes", { min: 1 }),
        span: mergeSpans(tok.span, bytes.span),
      }
    } else if (
      tok.kind === "IDENT" &&
      (tok.text === "Integer" || tok.text === "Decimal" || tok.text === "Money" || tok.text === "Positive" || tok.text === "NonNegative")
    ) {
      base = this.parseNamedNumericType()
    } else if (tok.kind === "INT" || tok.kind === "DEC" || tok.kind === "MINUS") {
      const lo = this.parseSignedNumber()
      this.expect("IDENT", "to")
      const hi = this.parseSignedNumber()
      let isDec = lo.isDec || hi.isDec
      let unit: UnitSpec | undefined
      let currencySource: string | undefined
      let endSpan = hi.span

      if (this.match("IDENT", "unit")) {
        const u = this.parseDottedName()
        const dotIdx = u.text.indexOf(".")
        if (dotIdx > 0) {
          unit = { kind: "qualified", system: u.text.slice(0, dotIdx), code: u.text.slice(dotIdx + 1) }
        } else {
          unit = { kind: "simple", name: u.text }
        }
        isDec = true
        endSpan = u.span
      } else if (this.match("IDENT", "in")) {
        const prop = this.parseDottedName()
        for (const seg of prop.text.split(".")) {
          if (RESERVED_EXPR_WORDS.has(seg)) {
            this.fail("NORN-LANG-RESERVED", `'${seg}' is a reserved expression keyword`, prop.span)
          }
        }
        currencySource = prop.text
        isDec = true
        endSpan = prop.span
      } else if (this.at("IDENT") && !RESERVED_EXPR_WORDS.has(this.peek().text)) {
        const u = this.parseDottedName()
        unit = { kind: "simple", name: u.text }
        isDec = true
        endSpan = u.span
      }

      if (isDec) {
        const loScale = lo.text.includes(".") ? (lo.text.split(".")[1]?.length ?? 0) : 0
        const hiScale = hi.text.includes(".") ? (hi.text.split(".")[1]?.length ?? 0) : 0
        if (loScale > MAX_DECIMAL_SCALE) {
          this.fail(
            "NORN-LANG-DECIMAL-SCALE",
            `decimal range scale ${loScale} must be at most ${MAX_DECIMAL_SCALE}`,
            lo.span,
          )
        }
        if (hiScale > MAX_DECIMAL_SCALE) {
          this.fail(
            "NORN-LANG-DECIMAL-SCALE",
            `decimal range scale ${hiScale} must be at most ${MAX_DECIMAL_SCALE}`,
            hi.span,
          )
        }
        base = {
          kind: "decimal",
          scale: Math.max(loScale, hiScale),
          lo: lo.text,
          hi: hi.text,
          ...(unit !== undefined ? { unit } : {}),
          ...(currencySource !== undefined ? { currencySource } : {}),
          span: mergeSpans(lo.span, endSpan),
        }
      } else {
        this.parseSafeInt(lo.text, lo.span, "integer lower bound")
        this.parseSafeInt(hi.text, hi.span, "integer upper bound")
        base = {
          kind: "int",
          lo: lo.text,
          hi: hi.text,
          span: mergeSpans(lo.span, endSpan),
        }
      }
    } else if (tok.kind === "IDENT" && this.peek(1).kind === "DOT") {
      const obj = this.advance()
      this.expect("DOT")
      const prop = this.parseName()
      base = {
        kind: "propRef",
        object: obj.text,
        property: prop.text,
        span: mergeSpans(obj.span, prop.span),
      }
    } else if (tok.kind === "IDENT") {
      const first = this.parseName()
      if (RESERVED_VARIANTS.has(first.text)) {
        this.fail("NORN-LANG-VARIANT", `'${first.text}' is reserved and cannot be an enum variant`, first.span)
      }
      if (this.at("PIPE")) {
        const values = [first.text]
        let endSpan = first.span
        while (this.match("PIPE")) {
          const next = this.parseName()
          if (RESERVED_VARIANTS.has(next.text)) {
            this.fail("NORN-LANG-VARIANT", `'${next.text}' is reserved and cannot be an enum variant`, next.span)
          }
          values.push(next.text)
          endSpan = next.span
        }
        base = { kind: "enum", values, span: mergeSpans(first.span, endSpan) }
      } else if (this.match("LPAREN")) {
        this.fail("NORN-LANG-TYPE", `unknown parameterized type '${first.text}'`, first.span)
      } else {
        const values = [first.text]
        base = { kind: "enum", values, span: first.span }
      }
    } else {
      this.fail("NORN-LANG-TYPE", `expected type, found '${tok.text || tok.kind}'`, tok.span)
    }

    if (this.match("QUESTION")) {
      const q = this.tokens[this.pos - 1]!
      return { kind: "option", inner: base, span: mergeSpans(base.span, q.span) }
    }
    return base
  }

  private parseNamedNumericType(): TypeNode {
    const start = this.peek()
    let sign: NumericSign = "any"
    if (this.match("IDENT", "Positive")) {
      sign = "positive"
    } else if (this.match("IDENT", "NonNegative")) {
      sign = "non_negative"
    }

    const kindTok = this.expect("IDENT")
    if (kindTok.text === "Integer") {
      return { kind: "namedInt", sign, span: mergeSpans(start.span, kindTok.span) }
    }
    if (kindTok.text === "Decimal") {
      this.expect("LPAREN")
      const scaleTok = this.expect("INT")
      const rp = this.expect("RPAREN")
      const scale = this.parseSafeInt(scaleTok.text, scaleTok.span, "decimal scale", {
        min: 0,
        max: MAX_DECIMAL_SCALE,
        code: "NORN-LANG-DECIMAL-SCALE",
      })
      let currencySource: string | undefined
      let endSpan = rp.span
      if (this.match("IDENT", "in")) {
        const prop = this.parseDottedName()
        for (const seg of prop.text.split(".")) {
          if (RESERVED_EXPR_WORDS.has(seg)) {
            this.fail("NORN-LANG-RESERVED", `'${seg}' is a reserved expression keyword`, prop.span)
          }
        }
        currencySource = prop.text
        endSpan = prop.span
      }
      return {
        kind: "namedDecimal",
        sign,
        scale,
        isMoney: false,
        ...(currencySource !== undefined ? { currencySource } : {}),
        span: mergeSpans(start.span, endSpan),
      }
    }
    if (kindTok.text === "Money") {
      let currencySource: string | undefined
      let endSpan = kindTok.span
      if (this.match("IDENT", "in")) {
        const prop = this.parseDottedName()
        for (const seg of prop.text.split(".")) {
          if (RESERVED_EXPR_WORDS.has(seg)) {
            this.fail("NORN-LANG-RESERVED", `'${seg}' is a reserved expression keyword`, prop.span)
          }
        }
        currencySource = prop.text
        endSpan = prop.span
      }
      return {
        kind: "namedDecimal",
        sign,
        scale: 2,
        isMoney: true,
        ...(currencySource !== undefined ? { currencySource } : {}),
        span: mergeSpans(start.span, endSpan),
      }
    }
    this.fail("NORN-LANG-TYPE", `expected Integer, Decimal(scale), or Money after '${start.text}', found '${kindTok.text}'`, kindTok.span)
  }

  private parseSignedNumber(): { readonly text: string; readonly isDec: boolean; readonly span: Span } {
    const minus = this.match("MINUS")
    const num = this.peek()
    if (num.kind !== "INT" && num.kind !== "DEC") {
      this.fail("NORN-LANG-NUMBER", `expected numeric literal, found '${num.text || num.kind}'`, num.span)
    }
    this.advance()
    return {
      text: minus !== null ? `-${num.text}` : num.text,
      isDec: num.kind === "DEC",
      span: minus !== null ? mergeSpans(minus.span, num.span) : num.span,
    }
  }

  private parseLifecycle(): LifecycleNode {
    const start = this.expect("IDENT", "states")
    this.expect("IDENT", "starts")
    this.expect("IDENT", "at")
    const initial = this.parseName()
    this.expectNewlineOrEof()

    const stateOrder: string[] = [initial.text]
    const addState = (name: string, span: Span): void => {
      if (RESERVED_VARIANTS.has(name)) {
        this.fail("NORN-LANG-VARIANT", `'${name}' is reserved and cannot be a lifecycle state`, span)
      }
      if (!stateOrder.includes(name)) {
        stateOrder.push(name)
      }
    }
    const transitions: TransitionNode[] = []
    const endings: StateEndingNode[] = []
    const immutableStates: { readonly name: string; readonly span: Span }[] = []
    let endSpan = initial.span

    if (this.match("INDENT")) {
      while (!this.at("DEDENT") && !this.at("EOF")) {
        this.skipNewlines()
        if (this.at("DEDENT") || this.at("EOF")) break
        const pipe = this.expect("PIPE")

        if (this.at("IDENT", "immutable") && this.peek(1).kind === "IDENT") {
          this.advance()
          const first = this.parseName()
          if (RESERVED_VARIANTS.has(first.text)) {
            this.fail("NORN-LANG-VARIANT", `'${first.text}' is reserved and cannot be a lifecycle state`, first.span)
          }
          if (immutableStates.some((s) => s.name === first.text)) {
            this.fail("NORN-LANG-LIFECYCLE-IMMUTABLE", `duplicate immutable lifecycle state '${first.text}'`, first.span)
          }
          immutableStates.push({ name: first.text, span: first.span })
          endSpan = first.span
          while (this.match("COMMA")) {
            const next = this.parseName()
            if (RESERVED_VARIANTS.has(next.text)) {
              this.fail("NORN-LANG-VARIANT", `'${next.text}' is reserved and cannot be a lifecycle state`, next.span)
            }
            if (immutableStates.some((s) => s.name === next.text)) {
              this.fail("NORN-LANG-LIFECYCLE-IMMUTABLE", `duplicate immutable lifecycle state '${next.text}'`, next.span)
            }
            immutableStates.push({ name: next.text, span: next.span })
            endSpan = next.span
          }
          this.expectNewlineOrEof()
          continue
        }

        const from = this.parseName()
        addState(from.text, from.span)

        if (this.match("ARROW")) {
          const to = this.parseName()
          addState(to.text, to.span)
          this.expect("IDENT", "by")
          const by = this.parseName()
          this.expectNewlineOrEof()
          transitions.push({
            from: from.text,
            to: to.text,
            by: by.text,
            span: mergeSpans(pipe.span, by.span),
          })
          endSpan = by.span
        } else if (this.match("LPAREN")) {
          this.fail(
            "NORN-LANG-TIER2-STATE-ENDINGS",
            "lifecycle state ending tags require Tier-2 lifecycle ending support not yet emitted in v1.0",
            this.peek().span,
          )
        } else {
          this.expectNewlineOrEof()
          endSpan = from.span
        }
      }
      this.expect("DEDENT")
    }

    for (const imm of immutableStates) {
      if (!stateOrder.includes(imm.name)) {
        this.fail(
          "NORN-LANG-LIFECYCLE-IMMUTABLE",
          `immutable state '${imm.name}' is not declared in this lifecycle`,
          imm.span,
        )
      }
    }

    return {
      initial: initial.text,
      states: stateOrder,
      ...(immutableStates.length > 0 ? { immutable: immutableStates.map((s) => s.name) } : {}),
      transitions,
      endings,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseObjectLaw(): ObjectLawNode {
    const start = this.expect("IDENT", "law")
    const name = this.parseName()
    let alias = "self"
    if (this.match("IDENT", "for")) {
      alias = this.parseName().text
    }
    this.expectNewlineOrEof()
    this.expect("INDENT")
    this.skipNewlines()

    if (this.at("IDENT", "never")) {
      this.fail(
        "NORN-LANG-TIER2-TWO-STATE-LAW",
        "'never changes' two-state conservation laws require Tier-2 engine support",
        this.peek().span,
      )
    }

    let condition: ExprNode | undefined
    if (this.match("IDENT", "when")) {
      condition = this.parseExpr(0)
    }
    this.expect("IDENT", "require")
    const body = this.parseExpr(0)
    this.expectNewlineOrEof()
    this.skipNewlines()
    this.expect("DEDENT")
    return {
      name: name.text,
      alias,
      ...(condition !== undefined ? { condition } : {}),
      body,
      span: mergeSpans(start.span, body.span),
    }
  }

  private parseAction(): ActionNode {
    const start = this.expect("IDENT", "action")
    const name = this.parseName()
    const confidentialOutcome: string[] = []
    let endSpan = name.span
    if (this.match("IDENT", "confidential")) {
      const first = this.parseDottedName()
      confidentialOutcome.push(first.text)
      endSpan = first.span
      while (this.match("COMMA")) {
        const next = this.parseDottedName()
        confidentialOutcome.push(next.text)
        endSpan = next.span
      }
    }
    this.expectNewlineOrEof()
    this.expect("INDENT")

    let access: string | undefined
    const bindings: ActionBindingNode[] = []
    let reverses: ActionReversesNode | undefined
    const ownedRows: ActionOwnedRowNode[] = []
    const inputs: ActionInputNode[] = []
    const requires: GuardNode[] = []
    const sets: WriteNode[] = []
    const transfers: TransferNode[] = []
    const timers: TimerNode[] = []
    const commands: CommandNode[] = []
    let acceptReceipt: ReceiptNode | undefined

    while (!this.at("DEDENT") && !this.at("EOF")) {
      this.skipNewlines()
      if (this.at("DEDENT") || this.at("EOF")) break
      const kw = this.peek()

      if (kw.kind === "IDENT" && kw.text === "access") {
        this.advance()
        const acc = this.parseDottedName()
        access = acc.text
        endSpan = acc.span
        this.expectNewlineOrEof()
      } else if (kw.kind === "IDENT" && (kw.text === "pins" || kw.text === "consumes" || kw.text === "creates")) {
        const mode = this.advance().text as BindingMode
        const parseOne = (): ActionBindingNode => {
          const bName = this.parseName()
          this.expect("IDENT", "as")
          const obj = this.parseDottedName()
          return { mode, name: bName.text, objectType: obj.text, span: mergeSpans(bName.span, obj.span) }
        }
        const first = parseOne()
        bindings.push(first)
        endSpan = first.span
        while (this.match("COMMA")) {
          const next = parseOne()
          bindings.push(next)
          endSpan = next.span
        }
        this.expectNewlineOrEof()
      } else if (kw.kind === "IDENT" && kw.text === "reverses") {
        if (reverses !== undefined) {
          this.fail("NORN-LANG-DUPLICATE-CLAUSE", "action declaration cannot contain more than one 'reverses' clause", kw.span)
        }
        const rStart = this.advance()
        const target = this.parseName()
        this.expect("IDENT", "as")
        const produced = this.parseName()
        this.expectNewlineOrEof()
        reverses = { target: target.text, produced: produced.text, span: mergeSpans(rStart.span, produced.span) }
        endSpan = produced.span
      } else if (kw.kind === "IDENT" && kw.text === "owns") {
        const oStart = this.advance()
        const binding = this.parseName()
        this.expect("DOT")
        const collection = this.parseName()
        this.expect("IDENT", "from")
        const inputKey = this.parseName()
        this.expectNewlineOrEof()
        ownedRows.push({
          binding: binding.text,
          collection: collection.text,
          inputKey: inputKey.text,
          span: mergeSpans(oStart.span, inputKey.span),
        })
        endSpan = inputKey.span
      } else if (kw.kind === "IDENT" && kw.text === "takes") {
        this.advance()
        this.expectNewlineOrEof()
        this.expect("INDENT")
        while (!this.at("DEDENT") && !this.at("EOF")) {
          this.skipNewlines()
          if (this.at("DEDENT") || this.at("EOF")) break
          const pipe = this.expect("PIPE")
          const iName = this.parseName()
          this.expect("IDENT", "as")
          const ty = this.parseType()
          if (this.match("COMMA")) {
            const mod = this.expect("IDENT")
            if (mod.text === "non_blank") {
              this.fail(
                "NORN-LANG-INPUT-NONBLANK",
                "'non_blank' is enforced on object properties; on action inputs, guard explicitly in 'requires | len(trim(input.<name>)) > 0 else <code>'",
                mod.span,
              )
            }
            this.fail("NORN-LANG-INPUT-MOD", `unexpected action input modifier '${mod.text}'`, mod.span)
          }
          this.expectNewlineOrEof()
          inputs.push({ name: iName.text, ty, span: mergeSpans(pipe.span, ty.span) })
          endSpan = ty.span
        }
        this.expect("DEDENT")
      } else if (kw.kind === "IDENT" && kw.text === "requires") {
        this.advance()
        this.expectNewlineOrEof()
        this.expect("INDENT")
        while (!this.at("DEDENT") && !this.at("EOF")) {
          this.skipNewlines()
          if (this.at("DEDENT") || this.at("EOF")) break
          const pipe = this.expect("PIPE")
          const cond = this.parseExpr(0)
          if (this.at("COMMA") && this.peek(1).text === "read") {
            this.fail(
              "NORN-LANG-TIER2-FRESHNESS-CHECK",
              "'read within' per-record freshness refresh requires Tier-2 engine support",
              this.peek(1).span,
            )
          }
          if (!this.match("IDENT", "else")) {
            this.fail(
              "NORN-LANG-REFUSAL-CODE-REQUIRED",
              "every 'requires' row must specify 'else <refusal_code>' (G7)",
              cond.span,
            )
          }
          const code = this.parseName()
          this.expectNewlineOrEof()
          requires.push({ condition: cond, refusal: code.text, span: mergeSpans(pipe.span, code.span) })
          endSpan = code.span
        }
        this.expect("DEDENT")
      } else if (kw.kind === "IDENT" && kw.text === "refuse") {
        this.fail(
          "NORN-LANG-ONE-REFUSAL-RAIL",
          "use 'requires | <condition> else <refusal_code>' instead of a separate 'refuse' block (G7)",
          kw.span,
        )
      } else if (kw.kind === "IDENT" && kw.text === "set") {
        this.advance()
        this.expectNewlineOrEof()
        this.expect("INDENT")
        while (!this.at("DEDENT") && !this.at("EOF")) {
          this.skipNewlines()
          if (this.at("DEDENT") || this.at("EOF")) break
          const pipe = this.expect("PIPE")
          const binding = this.parseName()
          this.expect("DOT")
          const prop = this.parseName()
          this.expect("EQ")
          const value = this.parseExpr(0)
          this.expectNewlineOrEof()
          sets.push({
            binding: binding.text,
            property: prop.text,
            value,
            span: mergeSpans(pipe.span, value.span),
          })
          endSpan = value.span
        }
        this.expect("DEDENT")
      } else if (kw.kind === "IDENT" && kw.text === "transfer") {
        const t = this.parseTransferLine()
        transfers.push(t)
        endSpan = t.span
      } else if (kw.kind === "IDENT" && kw.text === "timer") {
        const tm = this.parseTimerLine()
        timers.push(tm)
        endSpan = tm.span
      } else if (kw.kind === "IDENT" && kw.text === "perform") {
        const cmd = this.parseCommandLine()
        commands.push(cmd)
        endSpan = cmd.span
      } else if (kw.kind === "IDENT" && kw.text === "accept") {
        acceptReceipt = this.parseReceiptClause()
        endSpan = acceptReceipt.span
      } else if (kw.kind === "IDENT" && this.peek(1).kind === "EQ" && this.peek(2).text === "each") {
        this.fail(
          "NORN-LANG-TIER2-QUANTIFIED-WRITE",
          "quantified set bindings ('= each ...') require Tier-2 engine support",
          kw.span,
        )
      } else {
        this.fail("NORN-LANG-ACTION-CLAUSE", `unknown action clause '${kw.text || kw.kind}'`, kw.span)
      }
    }
    this.expect("DEDENT")

    return {
      kind: "action",
      name: name.text,
      ...(access !== undefined ? { access } : {}),
      confidentialOutcome,
      bindings,
      ...(reverses !== undefined ? { reverses } : {}),
      ownedRows,
      inputs,
      requires,
      sets,
      transfers,
      timers,
      commands,
      ...(acceptReceipt !== undefined ? { acceptReceipt } : {}),
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseTransferLine(): TransferNode {
    const start = this.expect("IDENT", "transfer")
    const amount = this.parseExpr(0)
    this.expect("IDENT", "on")
    const ledger = this.parseName()
    this.expect("IDENT", "from")
    const from = this.parseName()
    this.expect("IDENT", "to")
    const to = this.parseName()
    this.expectNewlineOrEof()
    return {
      ledger: ledger.text,
      from: from.text,
      to: to.text,
      amount,
      span: mergeSpans(start.span, to.span),
    }
  }

  private parseTimerLine(): TimerNode {
    const start = this.expect("IDENT", "timer")
    const id = this.parseName()
    this.expect("IDENT", "after")
    const after = this.expect("STRING")
    this.expect("IDENT", "run")
    const action = this.parseName()
    this.expectNewlineOrEof()
    return {
      id: id.text,
      after: after.text,
      action: action.text,
      span: mergeSpans(start.span, action.span),
    }
  }

  private parseCommandLine(): CommandNode {
    const start = this.expect("IDENT", "perform")
    const connector = this.parseDottedName()
    const op = this.parseName()
    const doctype = this.parseName()
    const fields: { readonly key: string; readonly value: string; readonly span: Span }[] = []
    let endSpan = doctype.span
    if (this.match("LPAREN")) {
      if (!this.at("RPAREN")) {
        const parseField = (): void => {
          const k = this.parseName()
          this.expect("EQ")
          const v = this.parseDottedName()
          fields.push({ key: k.text, value: v.text, span: mergeSpans(k.span, v.span) })
        }
        parseField()
        while (this.match("COMMA")) {
          parseField()
        }
      }
      endSpan = this.expect("RPAREN").span
    }
    this.expectNewlineOrEof()
    return {
      connector: connector.text,
      operation: op.text,
      doctype: doctype.text,
      fields,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseReceiptClause(): ReceiptNode {
    const start = this.expect("IDENT", "accept")
    this.expect("IDENT", "receipt")
    this.expect("IDENT", "ref")
    const refField = this.parseName()
    this.expect("IDENT", "manifest")
    const manifest = this.expect("STRING")
    this.expect("IDENT", "into")
    const digestProp = this.parseName()
    const resultBindings: { readonly key: string; readonly value: string; readonly span: Span }[] = []
    let endSpan = digestProp.span
    if (this.match("IDENT", "bind")) {
      this.expect("LPAREN")
      if (!this.at("RPAREN")) {
        const parseBinding = (): void => {
          const k = this.parseName()
          this.expect("EQ")
          const v = this.parseName()
          resultBindings.push({ key: k.text, value: v.text, span: mergeSpans(k.span, v.span) })
        }
        parseBinding()
        while (this.match("COMMA")) {
          parseBinding()
        }
      }
      endSpan = this.expect("RPAREN").span
    }
    this.expectNewlineOrEof()
    return {
      referenceField: refField.text,
      manifestDigest: manifest.text,
      digestProperty: digestProp.text,
      resultBindings,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseView(): ViewNode {
    const start = this.expect("IDENT", "view")
    const name = this.parseName()
    if (this.at("IDENT", "for")) {
      this.fail(
        "NORN-LANG-TIER2-VIEW-PARAMS",
        "parameterized views ('view name for ...') require Tier-2 ViewIrV2 parameter support",
        this.peek().span,
      )
    }
    this.expectNewlineOrEof()
    this.expect("INDENT")

    let from: string | null = null
    let access: string | undefined
    let only: ExprNode | undefined
    const groupBy: string[] = []
    const show: ViewSelectItem[] = []
    const sortBy: ViewOrderItem[] = []
    let limitDefault: number | undefined
    let limitMax: number | undefined
    let endSpan = name.span

    while (!this.at("DEDENT") && !this.at("EOF")) {
      this.skipNewlines()
      if (this.at("DEDENT") || this.at("EOF")) break

      if (this.match("IDENT", "from")) {
        if (from !== null) {
          this.fail("NORN-LANG-DUPLICATE-CLAUSE", "view declaration cannot contain more than one 'from' clause", this.tokens[this.pos - 1]!.span)
        }
        const target = this.parseDottedName()
        from = target.text
        endSpan = target.span
        this.expectNewlineOrEof()
      } else if (this.match("IDENT", "access")) {
        if (access !== undefined) {
          this.fail("NORN-LANG-DUPLICATE-CLAUSE", "view declaration cannot contain more than one 'access' clause", this.tokens[this.pos - 1]!.span)
        }
        const acc = this.parseDottedName()
        access = acc.text
        endSpan = acc.span
        this.expectNewlineOrEof()
      } else if (this.match("PIPE_GT")) {
        const step = this.expect("IDENT")
        if (step.text === "only") {
          if (only !== undefined) {
            this.fail(
              "NORN-LANG-DUPLICATE-CLAUSE",
              "view declaration cannot contain more than one '|> only' filter clause; combine predicates with 'and'",
              step.span,
            )
          }
          only = this.parseExpr(0)
          endSpan = only.span
          this.expectNewlineOrEof()
        } else if (step.text === "group") {
          this.expect("IDENT", "by")
          const first = this.parseName()
          groupBy.push(first.text)
          endSpan = first.span
          while (this.match("COMMA")) {
            const next = this.parseName()
            groupBy.push(next.text)
            endSpan = next.span
          }
          this.expectNewlineOrEof()
        } else if (step.text === "show") {
          const parseItem = (): ViewSelectItem => {
            const first = this.parseName()
            if (this.match("EQ")) {
              const expr = this.parseViewSelectExpr()
              return { alias: first.text, expr, span: mergeSpans(first.span, expr.span) }
            }
            return {
              alias: first.text,
              expr: { kind: "field", name: first.text, span: first.span },
              span: first.span,
            }
          }
          const first = parseItem()
          show.push(first)
          endSpan = first.span
          while (this.match("COMMA")) {
            const next = parseItem()
            show.push(next)
            endSpan = next.span
          }
          this.expectNewlineOrEof()
        } else if (step.text === "sort") {
          this.expect("IDENT", "by")
          const parseOrd = (): ViewOrderItem => {
            const col = this.parseName()
            let dir: "asc" | "desc" = "asc"
            let oEnd = col.span
            if (this.match("IDENT", "ascending") || this.match("IDENT", "asc")) {
              dir = "asc"
              oEnd = this.tokens[this.pos - 1]!.span
            } else if (this.match("IDENT", "descending") || this.match("IDENT", "desc")) {
              dir = "desc"
              oEnd = this.tokens[this.pos - 1]!.span
            }
            return { column: col.text, direction: dir, span: mergeSpans(col.span, oEnd) }
          }
          const first = parseOrd()
          sortBy.push(first)
          endSpan = first.span
          while (this.match("COMMA")) {
            const next = parseOrd()
            sortBy.push(next)
            endSpan = next.span
          }
          this.expectNewlineOrEof()
        } else if (step.text === "limit") {
          if (limitDefault !== undefined) {
            this.fail("NORN-LANG-DUPLICATE-CLAUSE", "view declaration cannot contain more than one '|> limit' clause", step.span)
          }
          const n = this.expect("INT")
          limitDefault = this.parseSafeInt(n.text, n.span, "view limit", { min: 1 })
          if (limitDefault > MAX_VIEW_LIMIT) {
            this.fail("NORN-LANG-VIEW-LIMIT", `view default limit (${limitDefault}) cannot exceed ${MAX_VIEW_LIMIT}`, n.span)
          }
          endSpan = n.span
          if (this.match("IDENT", "max")) {
            const m = this.expect("INT")
            limitMax = this.parseSafeInt(m.text, m.span, "view max limit", { min: 1 })
            if (limitMax > MAX_VIEW_LIMIT) {
              this.fail("NORN-LANG-VIEW-LIMIT", `view max limit (${limitMax}) cannot exceed ${MAX_VIEW_LIMIT}`, m.span)
            }
            if (limitMax < limitDefault) {
              this.fail("NORN-LANG-VIEW-LIMIT", `view max limit (${limitMax}) cannot be less than default limit (${limitDefault})`, m.span)
            }
            endSpan = m.span
          } else {
            limitMax = limitDefault
          }
          this.expectNewlineOrEof()
        } else {
          this.fail("NORN-LANG-VIEW-STEP", `unknown view pipe step '${step.text}'`, step.span)
        }
      } else {
        const tok = this.peek()
        this.fail("NORN-LANG-VIEW-CLAUSE", `unexpected view clause '${tok.text || tok.kind}'`, tok.span)
      }
    }
    this.expect("DEDENT")

    if (from === null) {
      this.fail("NORN-LANG-VIEW-FROM", "view declaration requires a 'from <Object>' clause", start.span)
    }

    return {
      kind: "view",
      name: name.text,
      from,
      ...(access !== undefined ? { access } : {}),
      ...(only !== undefined ? { only } : {}),
      groupBy,
      show,
      sortBy,
      ...(limitDefault !== undefined ? { limitDefault } : {}),
      ...(limitMax !== undefined ? { limitMax } : {}),
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parseViewSelectExpr(): ViewSelectExpr {
    const fn = this.parseName()
    if (this.match("LPAREN")) {
      if (fn.text === "count") {
        const rp = this.expect("RPAREN")
        return { kind: "agg", fn: "count", span: mergeSpans(fn.span, rp.span) }
      }
      if (fn.text === "sum" || fn.text === "min" || fn.text === "max") {
        const field = this.parseName()
        const rp = this.expect("RPAREN")
        return { kind: "agg", fn: fn.text, field: field.text, span: mergeSpans(fn.span, rp.span) }
      }
      this.fail("NORN-LANG-VIEW-AGG", `unknown view aggregate '${fn.text}'`, fn.span)
    }
    let pathText = fn.text
    let endSpan = fn.span
    while (this.match("DOT")) {
      const seg = this.parseName()
      pathText = `${pathText}.${seg.text}`
      endSpan = seg.span
    }
    return { kind: "field", name: pathText, span: mergeSpans(fn.span, endSpan) }
  }

  private parseGoal(): GoalNode {
    const start = this.expect("IDENT", "goal")
    const id = this.parseName()
    this.expectNewlineOrEof()
    this.expect("INDENT")
    const constraints: string[] = []
    const objectives: GoalObjectiveNode[] = []
    let endSpan = id.span

    while (!this.at("DEDENT") && !this.at("EOF")) {
      this.skipNewlines()
      if (this.at("DEDENT") || this.at("EOF")) break

      if (this.match("IDENT", "constraints")) {
        const first = this.parseName()
        constraints.push(first.text)
        endSpan = first.span
        while (this.match("COMMA")) {
          const next = this.parseName()
          constraints.push(next.text)
          endSpan = next.span
        }
        this.expectNewlineOrEof()
      } else if (this.match("IDENT", "objectives")) {
        this.expectNewlineOrEof()
        this.expect("INDENT")
        while (!this.at("DEDENT") && !this.at("EOF")) {
          this.skipNewlines()
          if (this.at("DEDENT") || this.at("EOF")) break
          const pipe = this.expect("PIPE")
          const objName = this.parseName()
          this.expect("PIPE")
          const viewName = this.parseName()
          this.expect("DOT")
          const colName = this.parseName()
          this.expect("PIPE")
          const dirTok = this.expect("IDENT")
          if (dirTok.text !== "min" && dirTok.text !== "max") {
            this.fail("NORN-LANG-GOAL-DIR", `objective direction must be 'min' or 'max', found '${dirTok.text}'`, dirTok.span)
          }
          this.expect("IDENT", "per")
          const perNum = this.parseSignedNumber()
          if (perNum.isDec) {
            this.assertDecimalLiteralScale(perNum.text, perNum.span)
          }
          const unitTok = this.parseDottedName()
          this.expect("PIPE")
          this.expect("IDENT", "weight")
          const weightTok = this.expect("INT")
          this.expect("IDENT", "in")
          const minTok = this.expect("INT")
          this.expect("IDENT", "to")
          const maxTok = this.expect("INT")
          this.expectNewlineOrEof()
          objectives.push({
            name: objName.text,
            view: viewName.text,
            column: colName.text,
            unit: unitTok.text,
            per: perNum.text,
            direction: dirTok.text,
            weight: this.parseSafeInt(weightTok.text, weightTok.span, "objective weight"),
            minWeight: this.parseSafeInt(minTok.text, minTok.span, "objective minWeight"),
            maxWeight: this.parseSafeInt(maxTok.text, maxTok.span, "objective maxWeight"),
            span: mergeSpans(pipe.span, maxTok.span),
          })
          endSpan = maxTok.span
        }
        this.expect("DEDENT")
      } else {
        const tok = this.peek()
        this.fail("NORN-LANG-GOAL-CLAUSE", `unknown goal clause '${tok.text || tok.kind}'`, tok.span)
      }
    }
    this.expect("DEDENT")
    return {
      kind: "goal",
      id: id.text,
      constraints,
      objectives,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private parsePermissions(): PermissionsNode {
    const start = this.expect("IDENT", "permissions")
    const id = this.parseName()
    this.expectNewlineOrEof()
    this.expect("INDENT")
    const roles: RoleGrantNode[] = []
    let endSpan = id.span

    while (!this.at("DEDENT") && !this.at("EOF")) {
      this.skipNewlines()
      if (this.at("DEDENT") || this.at("EOF")) break
      const rKw = this.expect("IDENT", "role")
      const rName = this.parseName()
      this.expectNewlineOrEof()
      const rawRun: string[] = []
      const reveal: string[] = []
      const declassify: string[] = []
      let rEnd = rName.span
      let hasClause = false

      if (this.match("INDENT")) {
        while (!this.at("DEDENT") && !this.at("EOF")) {
          this.skipNewlines()
          if (this.at("DEDENT") || this.at("EOF")) break
          hasClause = true
          this.expect("PIPE")
          this.expect("IDENT", "can")
          const verb = this.expect("IDENT")
          if (verb.text === "run") {
            const first = this.parseDottedName()
            rawRun.push(first.text)
            rEnd = first.span
            while (this.match("COMMA")) {
              const next = this.parseDottedName()
              rawRun.push(next.text)
              rEnd = next.span
            }
          } else if (verb.text === "reveal") {
            const first = this.parseDottedName()
            reveal.push(first.text)
            rEnd = first.span
            while (this.match("COMMA")) {
              const next = this.parseDottedName()
              reveal.push(next.text)
              rEnd = next.span
            }
          } else if (verb.text === "declassify") {
            const first = this.parseDottedName()
            declassify.push(first.text)
            rEnd = first.span
            while (this.match("COMMA")) {
              const next = this.parseDottedName()
              declassify.push(next.text)
              rEnd = next.span
            }
          } else {
            this.fail("NORN-LANG-PERM-VERB", `unknown permission verb 'can ${verb.text}'`, verb.span)
          }
          this.expectNewlineOrEof()
        }
        this.expect("DEDENT")
      }
      const isBareWildcard = !hasClause && rawRun.length === 0 && reveal.length === 0 && declassify.length === 0
      const isExplicitAll = rawRun.length === 1 && rawRun[0] === "all"
      const runAll = isBareWildcard || isExplicitAll
      const run = isExplicitAll ? [] : rawRun
      roles.push({ role: rName.text, runAll, run, reveal, declassify, span: mergeSpans(rKw.span, rEnd) })
      endSpan = rEnd
    }
    this.expect("DEDENT")
    return { kind: "permissions", id: id.text, roles, span: mergeSpans(start.span, endSpan) }
  }

  private parseLabels(): LabelsNode {
    const start = this.expect("IDENT", "labels")
    const id = this.parseName()
    let layer: "base" | "industry" | "tenant" = "base"
    const requiredLocales: string[] = []
    let endSpan = id.span

    if (this.match("IDENT", "layer")) {
      const l = this.expect("IDENT")
      if (l.text === "base" || l.text === "industry" || l.text === "tenant") {
        layer = l.text
        endSpan = l.span
      } else {
        this.fail("NORN-LANG-LABEL-LAYER", `unknown label layer '${l.text}'`, l.span)
      }
    }
    if (this.match("COMMA") || this.at("IDENT", "require")) {
      if (this.match("IDENT", "require")) {
        this.expect("LBRACKET")
        requiredLocales.push(this.expect("IDENT").text)
        while (this.match("COMMA")) {
          requiredLocales.push(this.expect("IDENT").text)
        }
        endSpan = this.expect("RBRACKET").span
      }
    }
    this.expectNewlineOrEof()
    this.expect("INDENT")
    const entries: LabelEntryNode[] = []

    while (!this.at("DEDENT") && !this.at("EOF")) {
      this.skipNewlines()
      if (this.at("DEDENT") || this.at("EOF")) break
      const pipe = this.expect("PIPE")
      const targetKind = this.expect("IDENT")
      const target = this.parseDottedName()
      const translations: { readonly locale: string; readonly text: string; readonly span: Span }[] = []
      let rowEnd = target.span
      while (this.match("PIPE")) {
        const loc = this.expect("IDENT")
        const txt = this.expect("STRING")
        translations.push({ locale: loc.text, text: txt.text, span: mergeSpans(loc.span, txt.span) })
        rowEnd = txt.span
      }
      this.expectNewlineOrEof()
      entries.push({
        targetKind: targetKind.text,
        target: target.text,
        translations,
        span: mergeSpans(pipe.span, rowEnd),
      })
      endSpan = rowEnd
    }
    this.expect("DEDENT")
    return {
      kind: "labels",
      id: id.text,
      layer,
      requiredLocales,
      entries,
      span: mergeSpans(start.span, endSpan),
    }
  }

  private checkExprDepth(depth: number): void {
    if (depth > MAX_EXPR_DEPTH) {
      this.fail("NORN-LANG-LIMIT-DEPTH", `expression nesting exceeds ${MAX_EXPR_DEPTH}`, this.peek().span)
    }
  }

  private parseExpr(depth: number): ExprNode {
    this.checkExprDepth(depth)
    return this.parseOr(depth + 1)
  }

  private parseOr(depth: number): ExprNode {
    this.checkExprDepth(depth)
    let left = this.parseAnd(depth + 1)
    let count = 0
    while (this.match("IDENT", "or")) {
      count++
      this.checkExprDepth(depth + count)
      const right = this.parseAnd(depth + 1)
      left = { kind: "binary", op: "or", left, right, span: mergeSpans(left.span, right.span) }
    }
    return left
  }

  private parseAnd(depth: number): ExprNode {
    this.checkExprDepth(depth)
    let left = this.parseNot(depth + 1)
    let count = 0
    while (this.match("IDENT", "and")) {
      count++
      this.checkExprDepth(depth + count)
      const right = this.parseNot(depth + 1)
      left = { kind: "binary", op: "and", left, right, span: mergeSpans(left.span, right.span) }
    }
    return left
  }

  private parseNot(depth: number): ExprNode {
    this.checkExprDepth(depth)
    const neg = this.match("IDENT", "not")
    if (neg !== null) {
      const arg = this.parseNot(depth + 1)
      return { kind: "unary", op: "not", arg, span: mergeSpans(neg.span, arg.span) }
    }
    return this.parseComparison(depth + 1)
  }

  private parseComparison(depth: number): ExprNode {
    this.checkExprDepth(depth)
    let left = this.parseAdditive(depth + 1)
    if (this.match("IDENT", "is")) {
      const negated = this.match("IDENT", "not") !== null
      const rhs = this.expect("IDENT")
      if (rhs.text === "present" || rhs.text === "absent") {
        const present = rhs.text === "present" ? !negated : negated
        return { kind: "isPresent", target: left, present, span: mergeSpans(left.span, rhs.span) }
      }
      if (this.at("DOT")) {
        this.fail(
          "NORN-LANG-IS-IDENTITY",
          "use '==' or '!=' for value/actor comparison; 'is' is restricted to enum variants, 'present', and 'absent' (G4)",
          rhs.span,
        )
      }
      return { kind: "isVariant", target: left, variant: rhs.text, negated, span: mergeSpans(left.span, rhs.span) }
    }

    if (this.match("IDENT", "as")) {
      const ty = this.expect("IDENT")
      if (this.at("IDENT", "in")) {
        this.fail(
          "NORN-LANG-CAST-TIMEZONE",
          "use 'as Date at <tz>' instead of 'as Date in <tz>' to avoid ambiguity with 'in' range membership (G1)",
          this.peek().span,
        )
      }
      if (this.match("IDENT", "at")) {
        const tz = this.parseDottedName()
        this.fail(
          "NORN-LANG-TIER2-TIMEZONE-CAST",
          `'as ${ty.text} at ${tz.text}' requires a Core IR timezone-conversion op not yet enabled in v1.0`,
          mergeSpans(left.span, tz.span),
        )
      }
      this.fail(
        "NORN-LANG-TIER2-CAST",
        `runtime cast 'as ${ty.text}' is not supported in v1.0`,
        mergeSpans(left.span, ty.span),
      )
    }

    const opTok = this.peek()
    let op: "==" | "!=" | "<" | "<=" | ">" | ">=" | null = null
    if (opTok.kind === "EQEQ") op = "=="
    else if (opTok.kind === "NE") op = "!="
    else if (opTok.kind === "LT") op = "<"
    else if (opTok.kind === "LE") op = "<="
    else if (opTok.kind === "GT") op = ">"
    else if (opTok.kind === "GE") op = ">="

    if (op !== null) {
      this.advance()
      const right = this.parseAdditive(depth)
      left = { kind: "binary", op, left, right, span: mergeSpans(left.span, right.span) }
    }
    return left
  }

  private parseAdditive(depth: number): ExprNode {
    this.checkExprDepth(depth)
    let left = this.parseMultiplicative(depth + 1)
    let count = 0
    while (this.at("PLUS") || this.at("MINUS")) {
      count++
      this.checkExprDepth(depth + count)
      const opTok = this.advance()
      const right = this.parseMultiplicative(depth + 1)
      left = {
        kind: "binary",
        op: opTok.kind === "PLUS" ? "+" : "-",
        left,
        right,
        span: mergeSpans(left.span, right.span),
      }
    }
    return left
  }

  private parseMultiplicative(depth: number): ExprNode {
    this.checkExprDepth(depth)
    let left = this.parsePostfix(depth + 1)
    let count = 0
    while (this.at("STAR")) {
      count++
      this.checkExprDepth(depth + count)
      this.advance()
      const right = this.parsePostfix(depth + 1)
      left = { kind: "binary", op: "*", left, right, span: mergeSpans(left.span, right.span) }
    }
    return left
  }

  private parsePostfix(depth: number): ExprNode {
    this.checkExprDepth(depth)
    let expr = this.parsePrimary(depth + 1)
    let count = 0
    while (this.match("DOT")) {
      count++
      this.checkExprDepth(depth + count)
      const prop = this.parseName()
      expr = { kind: "field", object: expr, property: prop.text, span: mergeSpans(expr.span, prop.span) }
    }
    return expr
  }

  private parsePrimary(depth: number): ExprNode {
    this.checkExprDepth(depth)
    const tok = this.peek()
    if (tok.kind === "MINUS") {
      this.advance()
      if (this.at("INT")) {
        const num = this.advance()
        const raw = `-${num.text}`
        const span = mergeSpans(tok.span, num.span)
        this.parseSafeInt(raw, span, "integer literal")
        return { kind: "unary", op: "neg", arg: { kind: "int", value: num.text, span: num.span }, span }
      }
      const arg = this.parsePostfix(depth + 1)
      return { kind: "unary", op: "neg", arg, span: mergeSpans(tok.span, arg.span) }
    }
    if (tok.kind === "INT") {
      this.advance()
      this.parseSafeInt(tok.text, tok.span, "integer literal")
      return { kind: "int", value: tok.text, span: tok.span }
    }
    if (tok.kind === "DEC") {
      this.advance()
      this.assertDecimalLiteralScale(tok.text, tok.span)
      return { kind: "decimal", value: tok.text, span: tok.span }
    }
    if (tok.kind === "STRING") {
      this.advance()
      return { kind: "string", value: tok.text, span: tok.span }
    }
    if (tok.kind === "LPAREN") {
      this.advance()
      const inner = this.parseExpr(depth + 1)
      this.expect("RPAREN")
      return inner
    }
    if (tok.kind === "IDENT") {
      if (tok.text === "true" || tok.text === "false") {
        this.advance()
        return { kind: "bool", value: tok.text === "true", span: tok.span }
      }
      if (tok.text === "none") {
        this.advance()
        return { kind: "none", span: tok.span }
      }
      if (tok.text === "declassify") {
        this.advance()
        this.expect("LPAREN")
        const value = this.parseExpr(depth + 1)
        this.expect("COMMA")
        const marking = this.parseDottedName()
        this.expect("COMMA")
        const reason = this.expect("IDENT")
        const rp = this.expect("RPAREN")
        return {
          kind: "declassify",
          value,
          marking: marking.text,
          reason: reason.text,
          span: mergeSpans(tok.span, rp.span),
        }
      }
      const id = this.parseName()
      if (this.match("LPAREN")) {
        const args: ExprNode[] = []
        if (!this.at("RPAREN")) {
          args.push(this.parseExpr(depth + 1))
          while (this.match("COMMA")) {
            args.push(this.parseExpr(depth + 1))
          }
        }
        const rp = this.expect("RPAREN")
        return { kind: "call", name: id.text, args, span: mergeSpans(id.span, rp.span) }
      }
      return { kind: "ident", name: id.text, span: id.span }
    }
    this.fail("NORN-LANG-EXPR", `expected expression, found '${tok.text || tok.kind}'`, tok.span)
  }
}

export function parseNorn(source: string, file = "<input>"): NornFile {
  const tokens = lex(source, file)
  return new Parser(tokens, file).parseFile()
}
