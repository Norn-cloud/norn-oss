import {
  MAX_VIEW_LIMIT,
  type ActionNode,
  type DomainNode,
  type ExprNode,
  type GoalNode,
  type LabelsNode,
  type NornFile,
  type ObjectNode,
  type PermissionsNode,
  type RefusalsNode,
  type TypeNode,
  type ViewNode,
  type ViewSelectExpr,
} from "./ast.ts"
import { lexWithMeta, RESERVED_EXPR_WORDS } from "./lexer.ts"
import { parseNorn } from "./parser.ts"
import { NornLangError } from "./span.ts"

const DOTTED_IDENT_RE = /^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*$/

function formatSignPrefix(sign: "any" | "non_negative" | "positive"): string {
  if (sign === "positive") return "Positive "
  if (sign === "non_negative") return "NonNegative "
  return ""
}

function formatType(ty: TypeNode): string {
  switch (ty.kind) {
    case "bool":
      return "Bool"
    case "date":
      return "Date"
    case "instant":
      return "Instant"
    case "int":
      return `${ty.lo} to ${ty.hi}`
    case "namedInt":
      return `${formatSignPrefix(ty.sign)}Integer`
    case "decimal": {
      let out = `${ty.lo} to ${ty.hi}`
      if (ty.unit !== undefined) {
        if (ty.unit.kind === "qualified") {
          out += ` unit ${ty.unit.system}.${ty.unit.code}`
        } else {
          const firstSeg = ty.unit.name.split(".")[0] ?? ""
          out += firstSeg === "unit" || RESERVED_EXPR_WORDS.has(firstSeg) ? ` unit ${ty.unit.name}` : ` ${ty.unit.name}`
        }
      }
      if (ty.currencySource !== undefined) {
        out += ` in ${ty.currencySource}`
      }
      if (ty.additivity !== undefined) {
        out += `, ${ty.additivity}`
      }
      return out
    }
    case "namedDecimal": {
      let out = ty.isMoney
        ? `${formatSignPrefix(ty.sign)}Money`
        : `${formatSignPrefix(ty.sign)}Decimal(${ty.scale})`
      if (ty.currencySource !== undefined) {
        out += ` in ${ty.currencySource}`
      }
      if (ty.additivity !== undefined) {
        out += `, ${ty.additivity}`
      }
      return out
    }
    case "text":
      return ty.nonBlank === true ? `Text up to ${ty.maxBytes} bytes, non_blank` : `Text up to ${ty.maxBytes} bytes`
    case "enum":
      return ty.values.join(" | ")
    case "option": {
      if (ty.inner.kind === "decimal" && ty.inner.additivity !== undefined) {
        const withoutAdd: TypeNode = { ...ty.inner }
        delete (withoutAdd as { additivity?: unknown }).additivity
        return `${formatType(withoutAdd)}?, ${ty.inner.additivity}`
      }
      if (ty.inner.kind === "namedDecimal" && ty.inner.additivity !== undefined) {
        const withoutAdd: TypeNode = { ...ty.inner }
        delete (withoutAdd as { additivity?: unknown }).additivity
        return `${formatType(withoutAdd)}?, ${ty.inner.additivity}`
      }
      if (ty.inner.kind === "text" && ty.inner.nonBlank === true) {
        return `Text up to ${ty.inner.maxBytes} bytes?, non_blank`
      }
      return `${formatType(ty.inner)}?`
    }
    case "link":
      return ty.cardinality === "one" ? ty.target : `${ty.target} (${ty.cardinality})`
    case "propRef":
      return `${ty.object}.${ty.property}`
    case "through":
      return `through ${[...ty.hops, ty.property].join(".")}`
    case "snapshot":
      return `snapshot ${[...ty.hops, ty.property].join(".")}`
    case "derivedCount":
      return `derived_count ${ty.from} via ${ty.via}`
    case "derivedSum":
      return `derived_sum ${ty.from}.${ty.field} via ${ty.via} as ${formatType(ty.sumType)}`
  }
}

function precedence(expr: ExprNode): number {
  if (expr.kind === "binary") {
    if (expr.op === "or") return 1
    if (expr.op === "and") return 2
    if (expr.op === "==" || expr.op === "!=" || expr.op === "<" || expr.op === "<=" || expr.op === ">" || expr.op === ">=") return 4
    if (expr.op === "+" || expr.op === "-") return 5
    return 6
  }
  if (expr.kind === "isVariant" || expr.kind === "isPresent") return 4
  if (expr.kind === "unary") return expr.op === "not" ? 3 : 7
  return 8
}

function formatChildExpr(child: ExprNode, minPrec: number): string {
  const rendered = formatExpr(child)
  return precedence(child) < minPrec ? `(${rendered})` : rendered
}

function formatExpr(expr: ExprNode): string {
  switch (expr.kind) {
    case "bool":
      return expr.value ? "true" : "false"
    case "none":
      return "none"
    case "int":
    case "decimal":
      return expr.value
    case "string":
      return JSON.stringify(expr.value)
    case "ident":
      return expr.name
    case "field":
      return `${formatChildExpr(expr.object, 8)}.${expr.property}`
    case "unary": {
      const p = precedence(expr)
      return expr.op === "not" ? `not ${formatChildExpr(expr.arg, p)}` : `-${formatChildExpr(expr.arg, p)}`
    }
    case "binary": {
      const p = precedence(expr)
      const isComparison = p === 4
      const l = formatChildExpr(expr.left, isComparison ? 5 : p)
      const r = formatChildExpr(expr.right, isComparison ? 5 : p + 1)
      return `${l} ${expr.op} ${r}`
    }
    case "isVariant":
      return `${formatChildExpr(expr.target, 5)} is ${expr.negated ? "not " : ""}${expr.variant}`
    case "isPresent":
      return `${formatChildExpr(expr.target, 5)} is ${expr.present ? "present" : "absent"}`
    case "declassify":
      return `declassify(${formatExpr(expr.value)}, ${expr.marking}, ${expr.reason})`
    case "call":
      return `${expr.name}(${expr.args.map(formatExpr).join(", ")})`
  }
}

function formatDomain(node: DomainNode): string {
  const lines = [`domain ${node.namespace} version ${node.version}`]
  if (node.scope.length > 0) {
    lines.push(`  scoped_by ${node.scope.join(", ")}`)
  }
  lines.push(`  access ${node.access}`)
  if (node.timezone !== undefined) {
    const tzOut = DOTTED_IDENT_RE.test(node.timezone) ? node.timezone : JSON.stringify(node.timezone)
    lines.push(`  timezone ${tzOut}`)
  }
  return lines.join("\n")
}

function formatRefusals(node: RefusalsNode): string {
  const lines = ["refusals"]
  for (const entry of node.entries) {
    lines.push(entry.category !== undefined ? `  | ${entry.code} as ${entry.category}` : `  | ${entry.code}`)
  }
  return lines.join("\n")
}

function formatObject(node: ObjectNode): string {
  let header = `object ${node.name}`
  if (node.extends !== undefined) header += ` extends ${node.extends}`
  if (node.implements.length > 0) header += ` [${node.implements.join(", ")}]`
  if (node.consumption !== "unrestricted") header += ` ${node.consumption}`
  if (node.markings.length > 0) header += ` restricted to ${node.markings.join(", ")}`
  const lines = [header]

  if (node.immutable === true) {
    lines.push("  immutable")
  }
  if (node.reversible !== undefined) {
    lines.push(
      node.reversible.order === "any"
        ? "  reversible any"
        : `  reversible latest_first by ${node.reversible.parent}`,
    )
  }

  for (const prop of node.properties) {
    let line = `  ${prop.name} as ${formatType(prop.ty)}`
    if (prop.createOnly === true) {
      line += ", create_only"
    }
    for (const m of prop.markings) {
      line += `, restricted to ${m}`
    }
    if (prop.protectedBy !== undefined) {
      line += `, protected by ${prop.protectedBy}`
    }
    lines.push(line)
    if (prop.ty.kind === "derivedCount") {
      if (prop.ty.hi !== undefined) {
        lines.push(`    | hi ${prop.ty.hi}`)
      }
      if (prop.ty.where !== undefined) {
        lines.push(`    | where ${formatExpr(prop.ty.where)}`)
      }
    } else if (prop.ty.kind === "derivedSum") {
      if (prop.ty.where !== undefined) {
        lines.push(`    | where ${formatExpr(prop.ty.where)}`)
      }
      if (prop.ty.negateWhen !== undefined) {
        lines.push(`    | negate_when ${formatExpr(prop.ty.negateWhen)}`)
      }
    }
  }
  for (const link of node.links) {
    lines.push(`  link ${link.name} to ${link.target} (${link.cardinality})`)
  }
  for (const owned of node.ownedRows) {
    lines.push(
      owned.cascade
        ? `  owns ${owned.name} of ${owned.of} max ${owned.max}`
        : `  owns ${owned.name} of ${owned.of} max ${owned.max}, no_cascade`,
    )
  }
  for (const u of node.unique) {
    lines.push(`  unique (${u.join(", ")})`)
  }
  if (node.lifecycle !== undefined) {
    lines.push(`  states starts at ${node.lifecycle.initial}`)
    for (const tr of node.lifecycle.transitions) {
      lines.push(`    | ${tr.from} -> ${tr.to} by ${tr.by}`)
    }
    const mentioned = new Set<string>([
      node.lifecycle.initial,
      ...node.lifecycle.transitions.flatMap((t) => [t.from, t.to]),
    ])
    for (const s of node.lifecycle.states) {
      if (!mentioned.has(s)) {
        lines.push(`    | ${s}`)
      }
    }
    if (node.lifecycle.immutable !== undefined && node.lifecycle.immutable.length > 0) {
      lines.push(`    | immutable ${node.lifecycle.immutable.join(", ")}`)
    }
  }
  for (const ledger of node.ledgers) {
    let line = `  ledger ${ledger.id} on ${ledger.property}`
    if (ledger.unit !== undefined) line += `, unit ${ledger.unit}`
    if (ledger.negative) line += `, allow_negative`
    lines.push(line)
  }
  for (const no of node.noOverlaps) {
    const per = no.groupBy.length > 0 ? ` per ${no.groupBy.join(", ")}` : ""
    lines.push(`  no overlap ${no.id} on ${no.start} to ${no.end}${per}`)
  }
  for (const law of node.laws) {
    lines.push(law.alias === "self" ? `  law ${law.name}` : `  law ${law.name} for ${law.alias}`)
    const cond = law.condition !== undefined ? `when ${formatExpr(law.condition)} ` : ""
    lines.push(`    ${cond}require ${formatExpr(law.body)}`)
  }
  return lines.join("\n")
}

function formatAction(node: ActionNode): string {
  const header =
    node.confidentialOutcome.length > 0
      ? `action ${node.name} confidential ${node.confidentialOutcome.join(", ")}`
      : `action ${node.name}`
  const lines = [header]
  if (node.access !== undefined) {
    lines.push(`  access ${node.access}`)
  }
  for (const b of node.bindings) {
    lines.push(`  ${b.mode} ${b.name} as ${b.objectType}`)
  }
  if (node.reverses !== undefined) {
    lines.push(`  reverses ${node.reverses.target} as ${node.reverses.produced}`)
  }
  for (const o of node.ownedRows) {
    lines.push(`  owns ${o.binding}.${o.collection} from ${o.inputKey}`)
  }
  if (node.inputs.length > 0) {
    lines.push("  takes")
    for (const i of node.inputs) {
      lines.push(`    | ${i.name} as ${formatType(i.ty)}`)
    }
  }
  if (node.requires.length > 0) {
    lines.push("  requires")
    for (const g of node.requires) {
      lines.push(`    | ${formatExpr(g.condition)} else ${g.refusal}`)
    }
  }
  if (node.sets.length > 0) {
    lines.push("  set")
    for (const w of node.sets) {
      lines.push(`    | ${w.binding}.${w.property} = ${formatExpr(w.value)}`)
    }
  }
  for (const tr of node.transfers) {
    lines.push(`  transfer ${formatExpr(tr.amount)} on ${tr.ledger} from ${tr.from} to ${tr.to}`)
  }
  for (const tm of node.timers) {
    lines.push(`  timer ${tm.id} after ${JSON.stringify(tm.after)} run ${tm.action}`)
  }
  for (const cmd of node.commands) {
    const f = cmd.fields.map((x) => `${x.key} = ${x.value}`).join(", ")
    lines.push(`  perform ${cmd.connector} ${cmd.operation} ${cmd.doctype}(${f})`)
  }
  if (node.acceptReceipt !== undefined) {
    const r = node.acceptReceipt
    const bindPart =
      r.resultBindings.length > 0
        ? ` bind (${r.resultBindings.map((b) => `${b.key} = ${b.value}`).join(", ")})`
        : ""
    lines.push(
      `  accept receipt ref ${r.referenceField} manifest ${JSON.stringify(r.manifestDigest)} into ${r.digestProperty}${bindPart}`,
    )
  }
  return lines.join("\n")
}

function formatViewSelectExpr(expr: ViewSelectExpr): string {
  if (expr.kind === "field") return expr.name
  return expr.fn === "count" ? "count()" : `${expr.fn}(${expr.field ?? ""})`
}

function formatView(node: ViewNode): string {
  const lines = [`view ${node.name}`, `  from ${node.from}`]
  if (node.access !== undefined) {
    lines.push(`  access ${node.access}`)
  }
  if (node.only !== undefined) {
    lines.push(`  |> only ${formatExpr(node.only)}`)
  }
  if (node.groupBy.length > 0) {
    lines.push(`  |> group by ${node.groupBy.join(", ")}`)
  }
  if (node.show.length > 0) {
    const items = node.show.map((s) =>
      s.expr.kind === "field" && s.expr.name === s.alias ? s.alias : `${s.alias} = ${formatViewSelectExpr(s.expr)}`,
    )
    lines.push(`  |> show ${items.join(", ")}`)
  }
  if (node.sortBy.length > 0) {
    const items = node.sortBy.map((o) => (o.direction === "asc" ? o.column : `${o.column} descending`))
    lines.push(`  |> sort by ${items.join(", ")}`)
  }
  if (
    node.limitDefault !== undefined &&
    (!Number.isSafeInteger(node.limitDefault) || node.limitDefault < 1 || node.limitDefault > MAX_VIEW_LIMIT)
  ) {
    throw new NornLangError([
      {
        code: "NORN-LANG-VIEW-LIMIT",
        severity: "error",
        message: `view '${node.name}' limitDefault (${String(node.limitDefault)}) must be an integer between 1 and ${MAX_VIEW_LIMIT}`,
        span: node.span,
      },
    ])
  }
  if (
    node.limitMax !== undefined &&
    (!Number.isSafeInteger(node.limitMax) || node.limitMax < 1 || node.limitMax > MAX_VIEW_LIMIT)
  ) {
    throw new NornLangError([
      {
        code: "NORN-LANG-VIEW-LIMIT",
        severity: "error",
        message: `view '${node.name}' limitMax (${String(node.limitMax)}) must be an integer between 1 and ${MAX_VIEW_LIMIT}`,
        span: node.span,
      },
    ])
  }
  if (node.limitDefault === undefined && node.limitMax !== undefined) {
    throw new NornLangError([
      {
        code: "NORN-LANG-VIEW-LIMIT",
        severity: "error",
        message: `view '${node.name}' cannot specify limitMax without limitDefault`,
        span: node.span,
      },
    ])
  }
  if (node.limitDefault !== undefined && node.limitMax !== undefined && node.limitMax < node.limitDefault) {
    throw new NornLangError([
      {
        code: "NORN-LANG-VIEW-LIMIT",
        severity: "error",
        message: `view '${node.name}' limitMax (${node.limitMax}) cannot be less than limitDefault (${node.limitDefault})`,
        span: node.span,
      },
    ])
  }
  if (node.limitDefault !== undefined) {
    lines.push(
      node.limitMax !== undefined && node.limitMax !== node.limitDefault
        ? `  |> limit ${node.limitDefault} max ${node.limitMax}`
        : `  |> limit ${node.limitDefault}`,
    )
  }
  return lines.join("\n")
}

function formatGoal(node: GoalNode): string {
  const lines = [`goal ${node.id}`]
  if (node.constraints.length > 0) {
    lines.push(`  constraints ${node.constraints.join(", ")}`)
  }
  if (node.objectives.length > 0) {
    lines.push("  objectives")
    for (const o of node.objectives) {
      lines.push(
        `    | ${o.name} | ${o.view}.${o.column} | ${o.direction} per ${o.per} ${o.unit} | weight ${o.weight} in ${o.minWeight} to ${o.maxWeight}`,
      )
    }
  }
  return lines.join("\n")
}

function formatPermissions(node: PermissionsNode): string {
  const lines = [`permissions ${node.id}`]
  for (const r of node.roles) {
    if (r.run.includes("all")) {
      throw new NornLangError([
        {
          code: "NORN-LANG-PERM-WILDCARD",
          severity: "error",
          message: `role '${r.role}' cannot include wildcard 'all' in run list; set runAll: true or qualify an action named 'all'`,
          span: r.span,
        },
      ])
    }
    if (r.runAll === true && r.run.length > 0) {
      throw new NornLangError([
        {
          code: "NORN-LANG-PERM-WILDCARD",
          severity: "error",
          message: `role '${r.role}' cannot combine wildcard runAll with explicit run actions`,
          span: r.span,
        },
      ])
    }
    if (r.runAll !== true && r.run.length === 0 && r.reveal.length === 0 && r.declassify.length === 0) {
      throw new NornLangError([
        {
          code: "NORN-LANG-EMPTY-ROLE",
          severity: "error",
          message: `role '${r.role}' has no grants (run, reveal, or declassify) and runAll is false`,
          span: r.span,
        },
      ])
    }
    lines.push(`  role ${r.role}`)
    if (r.runAll === true) {
      lines.push("    | can run all")
    } else if (r.run.length > 0) {
      lines.push(`    | can run ${r.run.join(", ")}`)
    }
    if (r.reveal.length > 0) lines.push(`    | can reveal ${r.reveal.join(", ")}`)
    if (r.declassify.length > 0) lines.push(`    | can declassify ${r.declassify.join(", ")}`)
  }
  return lines.join("\n")
}

function formatLabels(node: LabelsNode): string {
  let header = `labels ${node.id}`
  if (node.layer !== "base") header += ` layer ${node.layer}`
  if (node.requiredLocales.length > 0) header += `, require [${node.requiredLocales.join(", ")}]`
  const lines = [header]
  for (const e of node.entries) {
    const tr = e.translations.map((t) => `${t.locale} ${JSON.stringify(t.text)}`).join(" | ")
    lines.push(`  | ${e.targetKind} ${e.target} | ${tr}`)
  }
  return lines.join("\n")
}

function stripSpans(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(stripSpans)
  }
  if (value !== null && typeof value === "object") {
    const out = Object.create(null) as Record<string, unknown>
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      if (key === "span") continue
      Object.defineProperty(out, key, {
        value: stripSpans((value as Record<string, unknown>)[key]),
        enumerable: true,
        configurable: true,
        writable: true,
      })
    }
    return out
  }
  return value
}

export function formatAst(ast: NornFile): string {
  const blocks: string[] = [formatDomain(ast.domain)]
  for (const decl of ast.declarations) {
    switch (decl.kind) {
      case "refusals":
        blocks.push(formatRefusals(decl))
        break
      case "object":
        blocks.push(formatObject(decl))
        break
      case "action":
        blocks.push(formatAction(decl))
        break
      case "view":
        blocks.push(formatView(decl))
        break
      case "goal":
        blocks.push(formatGoal(decl))
        break
      case "permissions":
        blocks.push(formatPermissions(decl))
        break
      case "labels":
        blocks.push(formatLabels(decl))
        break
    }
  }
  return `${blocks.join("\n\n")}\n`
}

export function formatNorn(source: string, file = "<input>"): string {
  const lexed = lexWithMeta(source, file)
  if (lexed.commentSpans.length > 0) {
    throw new NornLangError([{
      code: "NORN-LANG-FMT-COMMENTS",
      severity: "error",
      message: "formatter refuses to strip '#' comments; remove comments before formatting",
      span: lexed.commentSpans[0]!,
    }])
  }
  const ast = parseNorn(source, file)
  const formatted = formatAst(ast)
  const reparsed = parseNorn(formatted, file)
  if (JSON.stringify(stripSpans(ast)) !== JSON.stringify(stripSpans(reparsed))) {
    throw new NornLangError([{
      code: "NORN-LANG-FMT-DRIFT",
      severity: "error",
      message: "formatter verification failed: reparsed AST differed from original",
      span: ast.span,
    }])
  }
  return formatted
}
