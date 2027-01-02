import {
  MAX_VIEW_LIMIT,
  type ActionNode,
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
import {
  assertSafeFiniteNumber,
  assertSafeIdent,
  assertSafeIntegerLiteral,
  safeParamIdent,
  TsNameScope,
} from "./names.ts"
import { NornLangError, type Diagnostic, type Span } from "./span.ts"

export interface EmittedTs {
  readonly code: string
  readonly lineSpans: ReadonlyMap<number, Span>
  readonly pointerSpans: ReadonlyMap<string, Span>
}

const SAFE_INT_MAX = "1000000000000"
const SAFE_DEC_MAX_INT = "999999999999"
const MAX_DECIMAL_SCALE = 18

function decimalBoundsForNamed(sign: "any" | "non_negative" | "positive", scale: number): { readonly lo: string; readonly hi: string } {
  if (!Number.isSafeInteger(scale) || scale < 0 || scale > MAX_DECIMAL_SCALE) {
    throw new Error(`decimal scale out of bounds: ${scale}`)
  }
  const fracZeros = scale > 0 ? `.${"0".repeat(scale)}` : ""
  const fracNines = scale > 0 ? `.${"9".repeat(scale)}` : ""
  const minPos = scale > 0 ? `0.${"0".repeat(scale - 1)}1` : "1"
  const hi = `${SAFE_DEC_MAX_INT}${fracNines}`
  if (sign === "positive") return { lo: minPos, hi }
  if (sign === "non_negative") return { lo: `0${fracZeros}`, hi }
  return { lo: `-${hi}`, hi }
}

interface EmitTypeOptions {
  readonly allowPropertyOnly: boolean
  readonly allowNonBlank: boolean
}

function emitCurrencySource(currencySource: string, span: Span): string {
  const segs = currencySource.split(".")
  for (const seg of segs) {
    assertSafeIdent(seg, "currencySource", span)
  }
  if (segs.length === 1) {
    return `currencySource: { property: ${JSON.stringify(segs[0]!)} }`
  }
  const links = segs.slice(0, -1).map((s) => JSON.stringify(s)).join(", ")
  const prop = segs[segs.length - 1]!
  return `currencySource: { links: [${links}], property: ${JSON.stringify(prop)} }`
}

function collectAggregateFieldRoots(expr: ExprNode, out: Set<string>): void {
  switch (expr.kind) {
    case "bool":
    case "none":
    case "int":
    case "decimal":
    case "string":
    case "ident":
      return
    case "field": {
      let cur: ExprNode = expr
      while (cur.kind === "field") cur = cur.object
      if (cur.kind === "ident") {
        out.add(cur.name)
      } else {
        collectAggregateFieldRoots(cur, out)
      }
      return
    }
    case "unary":
      collectAggregateFieldRoots(expr.arg, out)
      return
    case "binary":
      collectAggregateFieldRoots(expr.left, out)
      collectAggregateFieldRoots(expr.right, out)
      return
    case "isVariant":
    case "isPresent":
      collectAggregateFieldRoots(expr.target, out)
      return
    case "declassify":
      collectAggregateFieldRoots(expr.value, out)
      return
    case "call":
      for (const a of expr.args) collectAggregateFieldRoots(a, out)
      return
  }
}

function emitAggregatePredicate(expr: ExprNode, diagnostics: Diagnostic[]): string {
  const roots = new Set<string>()
  collectAggregateFieldRoots(expr, roots)
  const alias = roots.size === 1 ? [...roots][0]! : "row"
  const param = safeParamIdent(alias, "aggregate predicate alias", expr.span)
  const ctx: ExprContext = {
    mode: "law",
    lawAlias: alias,
    lawParam: param,
    bindings: new Set(),
    inputs: new Set(),
    enumsByBindingProp: new Map(),
    diagnostics,
  }
  return `(${param}) => ${emitActionExpr(expr, ctx)}`
}

function emitType(
  ty: TypeNode,
  scope: TsNameScope,
  ns: string,
  diagnostics: Diagnostic[],
  opts: EmitTypeOptions = { allowPropertyOnly: false, allowNonBlank: false },
): string {
  switch (ty.kind) {
    case "bool":
      return "T.bool()"
    case "date":
      return "T.date()"
    case "instant":
      return "T.instant()"
    case "int":
      return `T.int({ lo: ${assertSafeIntegerLiteral(ty.lo, "int.lo", ty.span)}, hi: ${assertSafeIntegerLiteral(ty.hi, "int.hi", ty.span)} })`
    case "namedInt": {
      const lo = ty.sign === "positive" ? "1" : ty.sign === "non_negative" ? "0" : `-${SAFE_INT_MAX}`
      return `T.int({ lo: ${lo}, hi: ${SAFE_INT_MAX} })`
    }
    case "decimal": {
      if (!Number.isSafeInteger(ty.scale) || ty.scale < 0 || ty.scale > MAX_DECIMAL_SCALE) {
        throw new NornLangError([
          {
            code: "NORN-LANG-UNSAFE-LITERAL",
            severity: "error",
            message: `decimal scale out of bounds: ${String(ty.scale)}`,
            span: ty.span,
          },
        ])
      }
      const parts = [`scale: ${ty.scale}`, `lo: ${JSON.stringify(ty.lo)}`, `hi: ${JSON.stringify(ty.hi)}`]
      if (ty.unit !== undefined) {
        if (ty.unit.kind === "qualified") {
          parts.push(`unit: { system: ${JSON.stringify(ty.unit.system)}, code: ${JSON.stringify(ty.unit.code)} }`)
        } else {
          parts.push(`unit: ${JSON.stringify(ty.unit.name)}`)
        }
      }
      if (ty.currencySource !== undefined) {
        parts.push(emitCurrencySource(ty.currencySource, ty.span))
      }
      if (ty.additivity !== undefined) {
        parts.push(`additivity: { kind: ${JSON.stringify(ty.additivity)} }`)
      }
      return `T.decimal({ ${parts.join(", ")} })`
    }
    case "namedDecimal": {
      const bounds = decimalBoundsForNamed(ty.sign, ty.scale)
      const parts = [`scale: ${ty.scale}`, `lo: ${JSON.stringify(bounds.lo)}`, `hi: ${JSON.stringify(bounds.hi)}`]
      if (ty.currencySource !== undefined) {
        parts.push(emitCurrencySource(ty.currencySource, ty.span))
      }
      const additivity = ty.additivity ?? (ty.isMoney ? "additive" : undefined)
      if (additivity !== undefined) {
        parts.push(`additivity: { kind: ${JSON.stringify(additivity)} }`)
      }
      return `T.decimal({ ${parts.join(", ")} })`
    }
    case "text": {
      const maxBytes = assertSafeFiniteNumber(ty.maxBytes, "text.maxBytes", ty.span)
      if (ty.nonBlank === true) {
        if (!opts.allowNonBlank) {
          diagnostics.push({
            code: "NORN-LANG-INPUT-NONBLANK",
            severity: "error",
            message: "'non_blank' is only valid on object properties",
            span: ty.span,
          })
        }
        return `T.text({ maxBytes: ${maxBytes}, nonBlank: true })`
      }
      return `T.text({ maxBytes: ${maxBytes} })`
    }
    case "enum":
      return `T.enum([${ty.values.map((v) => JSON.stringify(v)).join(", ")}])`
    case "option":
      return `T.option(${emitType(ty.inner, scope, ns, diagnostics, { allowPropertyOnly: false, allowNonBlank: opts.allowNonBlank })})`
    case "link": {
      const targetExpr = ty.target.includes(".") ? JSON.stringify(ty.target) : scope.ref("object", ty.target, ty.span)
      return `T.link(${targetExpr}, ${JSON.stringify(ty.cardinality)})`
    }
    case "propRef":
      return `${scope.ref("object", ty.object, ty.span)}.properties.${assertSafeIdent(ty.property, "propRef property", ty.span)}`
    case "through": {
      if (!opts.allowPropertyOnly) {
        diagnostics.push({
          code: "NORN-LANG-PROP-ONLY-TYPE",
          severity: "error",
          message: "'through' is only valid as a top-level object property type",
          span: ty.span,
        })
      }
      const hops = ty.hops.map((h) => assertSafeIdent(h, "through hop", ty.span))
      const prop = assertSafeIdent(ty.property, "through property", ty.span)
      const hopArg = hops.length === 1 ? JSON.stringify(hops[0]!) : `[${hops.map((h) => JSON.stringify(h)).join(", ")}]`
      return `T.through(${hopArg}, ${JSON.stringify(prop)})`
    }
    case "snapshot": {
      if (!opts.allowPropertyOnly) {
        diagnostics.push({
          code: "NORN-LANG-PROP-ONLY-TYPE",
          severity: "error",
          message: "'snapshot' is only valid as a top-level object property type",
          span: ty.span,
        })
      }
      const hops = ty.hops.map((h) => assertSafeIdent(h, "snapshot hop", ty.span))
      const prop = assertSafeIdent(ty.property, "snapshot property", ty.span)
      const hopArg = hops.length === 1 ? JSON.stringify(hops[0]!) : `[${hops.map((h) => JSON.stringify(h)).join(", ")}]`
      return `T.snapshot(${hopArg}, ${JSON.stringify(prop)})`
    }
    case "derivedCount": {
      if (!opts.allowPropertyOnly) {
        diagnostics.push({
          code: "NORN-LANG-PROP-ONLY-TYPE",
          severity: "error",
          message: "'derived_count' is only valid as a top-level object property type",
          span: ty.span,
        })
      }
      const qualifiedFrom = ty.from.includes(".") ? ty.from : `${ns}.${ty.from}`
      const via = assertSafeIdent(ty.via, "derivedCount via", ty.span)
      const parts = [`from: ${JSON.stringify(qualifiedFrom)}`, `via: ${JSON.stringify(via)}`]
      if (ty.hi !== undefined) {
        parts.push(`hi: ${assertSafeFiniteNumber(ty.hi, "derivedCount.hi", ty.span)}`)
      }
      if (ty.where !== undefined) {
        parts.push(`where: ${emitAggregatePredicate(ty.where, diagnostics)}`)
      }
      return `T.derivedCount({ ${parts.join(", ")} })`
    }
    case "derivedSum": {
      if (!opts.allowPropertyOnly) {
        diagnostics.push({
          code: "NORN-LANG-PROP-ONLY-TYPE",
          severity: "error",
          message: "'derived_sum' is only valid as a top-level object property type",
          span: ty.span,
        })
      }
      const qualifiedFrom = ty.from.includes(".") ? ty.from : `${ns}.${ty.from}`
      const via = assertSafeIdent(ty.via, "derivedSum via", ty.span)
      const field = assertSafeIdent(ty.field, "derivedSum field", ty.span)
      const parts = [
        `from: ${JSON.stringify(qualifiedFrom)}`,
        `via: ${JSON.stringify(via)}`,
        `field: ${JSON.stringify(field)}`,
        `type: ${emitType(ty.sumType, scope, ns, diagnostics, { allowPropertyOnly: false, allowNonBlank: false })}`,
      ]
      if (ty.where !== undefined) {
        parts.push(`where: ${emitAggregatePredicate(ty.where, diagnostics)}`)
      }
      if (ty.negateWhen !== undefined) {
        parts.push(`negateWhen: ${emitAggregatePredicate(ty.negateWhen, diagnostics)}`)
      }
      return `T.derivedSum({ ${parts.join(", ")} })`
    }
  }
}

interface ExprContext {
  readonly mode: "action" | "view" | "law"
  readonly lawAlias?: string
  readonly lawParam?: string
  readonly objectProps?: ReadonlySet<string>
  readonly bindings: ReadonlySet<string>
  readonly inputs: ReadonlySet<string>
  readonly enumsByBindingProp: ReadonlyMap<string, ReadonlySet<string>>
  readonly diagnostics: Diagnostic[]
}

const CALL_REWRITES: ReadonlyMap<string, string> = new Map([
  ["len", "E.len"],
  ["trim", "E.trim"],
  ["abs", "E.abs"],
  ["min", "E.min"],
  ["max", "E.max"],
  ["round", "E.round"],
  ["intervals_overlap", "E.intervalsOverlap"],
])

function extractFieldChain(expr: ExprNode): { readonly root: string; readonly path: readonly string[] } | null {
  const segments: string[] = []
  let cur: ExprNode = expr
  while (cur.kind === "field") {
    segments.push(cur.property)
    cur = cur.object
  }
  if (cur.kind !== "ident" || segments.length === 0) return null
  segments.reverse()
  return { root: cur.name, path: segments }
}

function emitActionExpr(expr: ExprNode, ctx: ExprContext, expectedEnum?: ReadonlySet<string>): string {
  switch (expr.kind) {
    case "bool":
      return expr.value ? "true" : "false"
    case "none":
      if (ctx.mode === "action" && (ctx.inputs.has("none") || ctx.bindings.has("none"))) {
        ctx.diagnostics.push({
          code: "NORN-LANG-AMBIGUOUS-NONE",
          severity: "error",
          message:
            "bare 'none' conflicts with declared action input or binding 'none'; use 'input.none' or rename the parameter",
          span: expr.span,
        })
        return "undefined"
      }
      if ((ctx.mode === "law" || ctx.mode === "view") && ctx.objectProps?.has("none")) {
        ctx.diagnostics.push({
          code: "NORN-LANG-AMBIGUOUS-NONE",
          severity: "error",
          message:
            ctx.mode === "law"
              ? "bare 'none' conflicts with object property 'none'; qualify as 'self.none' or rename the property"
              : "bare 'none' conflicts with object property 'none'; rename the property",
          span: expr.span,
        })
        return "undefined"
      }
      return "null"
    case "int":
      return `E.int(${assertSafeIntegerLiteral(expr.value, "int expression", expr.span)})`
    case "decimal":
      return `E.dec(${JSON.stringify(expr.value)})`
    case "string":
      return JSON.stringify(expr.value)
    case "ident": {
      const safeName = assertSafeIdent(expr.name, "expression identifier", expr.span)
      if (ctx.mode === "view") {
        return `r.${safeName}`
      }
      if (ctx.mode === "law") {
        const alias = ctx.lawAlias ?? "self"
        const param = ctx.lawParam ?? alias
        return safeName === alias || safeName === "self" ? param : `${param}.${safeName}`
      }
      if (safeName === "now") {
        return "ctx.now"
      }
      if (safeName === "actor") {
        return "ctx.actor"
      }
      if (expectedEnum !== undefined && expectedEnum.has(safeName)) {
        return JSON.stringify(safeName)
      }
      if (ctx.inputs.has(safeName)) {
        return `ctx.input.${safeName}`
      }
      if (ctx.bindings.has(safeName)) {
        return `ctx.${safeName}`
      }
      ctx.diagnostics.push({
        code: "NORN-LANG-UNKNOWN-IDENT",
        severity: "error",
        message: `unresolved identifier '${safeName}' (not a declared binding, input, or enum variant; quote string literals)`,
        span: expr.span,
      })
      return "undefined"
    }
    case "field": {
      const safeProp = assertSafeIdent(expr.property, "field property", expr.span)
      if (expr.object.kind === "ident" && expr.object.name === "input" && ctx.mode === "action") {
        if (!ctx.inputs.has(safeProp)) {
          ctx.diagnostics.push({
            code: "NORN-LANG-UNKNOWN-INPUT",
            severity: "error",
            message: `unknown action input 'input.${safeProp}'`,
            span: expr.span,
          })
        }
        return `ctx.input.${safeProp}`
      }
      if (expr.object.kind === "ident" && expr.object.name === "actor" && ctx.mode === "action") {
        return `ctx.actor.${safeProp}`
      }
      if (expr.object.kind === "ident" && ctx.bindings.has(expr.object.name) && ctx.mode === "action") {
        return `ctx.${assertSafeIdent(expr.object.name, "binding reference", expr.object.span)}.${safeProp}`
      }
      return `${emitActionExpr(expr.object, ctx)}.${safeProp}`
    }
    case "unary": {
      if (expr.op === "not") {
        return `E.not(${emitActionExpr(expr.arg, ctx)})`
      }
      if (expr.arg.kind === "int") {
        const canonical = assertSafeIntegerLiteral(expr.arg.value, "negated int", expr.arg.span)
        return `E.int(${(-BigInt(canonical)).toString(10)})`
      }
      if (expr.arg.kind === "decimal") {
        return `E.dec(${JSON.stringify(`-${expr.arg.value}`)})`
      }
      return `E.neg(${emitActionExpr(expr.arg, ctx)})`
    }
    case "binary": {
      const l = emitActionExpr(expr.left, ctx)
      const r = emitActionExpr(expr.right, ctx)
      if (ctx.mode === "law") {
        const rawR = expr.right.kind === "int" ? assertSafeIntegerLiteral(expr.right.value, "law int", expr.right.span) : r
        switch (expr.op) {
          case "and":
            return `E.and(${l}, ${r})`
          case "or":
            return `E.or(${l}, ${r})`
          case "==":
            return `${l} === ${rawR}`
          case "!=":
            return `${l} !== ${rawR}`
          case "<":
            return `${l} < ${rawR}`
          case "<=":
            return `${l} <= ${rawR}`
          case ">":
            return `${l} > ${rawR}`
          case ">=":
            return `${l} >= ${rawR}`
          case "+":
            return `E.add(${l}, ${r})`
          case "-":
            return `E.sub(${l}, ${r})`
          case "*":
            return `E.mul(${l}, ${r})`
        }
      }
      switch (expr.op) {
        case "and":
          return `E.and(${l}, ${r})`
        case "or":
          return `E.or(${l}, ${r})`
        case "==":
          return `E.eq(${l}, ${r})`
        case "!=":
          return `E.ne(${l}, ${r})`
        case "<":
          return `E.lt(${l}, ${r})`
        case "<=":
          return `E.le(${l}, ${r})`
        case ">":
          return `E.gt(${l}, ${r})`
        case ">=":
          return `E.ge(${l}, ${r})`
        case "+":
          return `E.add(${l}, ${r})`
        case "-":
          return `E.sub(${l}, ${r})`
        case "*":
          return `E.mul(${l}, ${r})`
      }
    }
    case "isVariant": {
      const target = emitActionExpr(expr.target, ctx)
      const v = JSON.stringify(expr.variant)
      return expr.negated ? `${target} !== ${v}` : `${target} === ${v}`
    }
    case "isPresent": {
      if (ctx.mode === "view") {
        const target = emitActionExpr(expr.target, ctx)
        return expr.present ? `E.isSome(${target})` : `E.not(E.isSome(${target}))`
      }
      const chain = extractFieldChain(expr.target)
      if (ctx.mode === "action" && chain !== null && ctx.bindings.has(chain.root)) {
        const args = [chain.root, ...chain.path].map((s) => JSON.stringify(s)).join(", ")
        const ex = `E.exists(${args})`
        return expr.present ? ex : `E.not(${ex})`
      }
      if (ctx.mode === "law" && chain !== null) {
        const alias = ctx.lawAlias ?? "self"
        if ((chain.root === alias || chain.root === "self") && chain.path.length >= 2) {
          const param = ctx.lawParam ?? alias
          const args = [param, ...chain.path].map((s) => JSON.stringify(s)).join(", ")
          const ex = `E.exists(${args})`
          return expr.present ? ex : `E.not(${ex})`
        }
      }
      const target = emitActionExpr(expr.target, ctx)
      return expr.present ? `E.isSome(${target})` : `E.not(E.isSome(${target}))`
    }
    case "declassify":
      return `Norn.declassify(${emitActionExpr(expr.value, ctx)}, ${JSON.stringify(expr.marking)}, ${JSON.stringify(expr.reason)})`
    case "call": {
      const targetFn = CALL_REWRITES.get(expr.name)
      if (targetFn === undefined) {
        ctx.diagnostics.push({
          code: "NORN-LANG-UNKNOWN-CALL",
          severity: "error",
          message: `unknown built-in expression function '${expr.name}'`,
          span: expr.span,
        })
        return "undefined"
      }
      return `${targetFn}(${expr.args.map((a) => emitActionExpr(a, ctx)).join(", ")})`
    }
  }
}

function emitNegatedGuard(cond: ExprNode, ctx: ExprContext): string {
  if (cond.kind === "isPresent") {
    return emitActionExpr({ ...cond, present: !cond.present }, ctx)
  }
  if (cond.kind === "isVariant") {
    return emitActionExpr({ ...cond, negated: !cond.negated }, ctx)
  }
  if (cond.kind === "binary" && cond.op === "==") {
    return emitActionExpr({ ...cond, op: "!=" }, ctx)
  }
  if (cond.kind === "binary" && cond.op === "!=") {
    return emitActionExpr({ ...cond, op: "==" }, ctx)
  }
  if (cond.kind === "unary" && cond.op === "not") {
    return emitActionExpr(cond.arg, ctx)
  }
  return `E.not(${emitActionExpr(cond, ctx)})`
}

function emitWriteValue(expr: ExprNode, ctx: ExprContext, expectedEnum?: ReadonlySet<string>): string {
  if (expr.kind === "int") {
    return assertSafeIntegerLiteral(expr.value, "write int", expr.span)
  }
  if (expr.kind === "unary" && expr.op === "neg" && expr.arg.kind === "int") {
    const canonical = assertSafeIntegerLiteral(expr.arg.value, "write negated int", expr.arg.span)
    return (-BigInt(canonical)).toString(10)
  }
  if (expr.kind === "bool") {
    return expr.value ? "true" : "false"
  }
  return emitActionExpr(expr, ctx, expectedEnum)
}

const VALID_VIEW_AGG_FNS: ReadonlySet<string> = new Set(["count", "sum", "min", "max"])

function emitViewSelectExpr(expr: ViewSelectExpr): string {
  if (expr.kind === "field") {
    const segs = expr.name.split(".").map((s) => assertSafeIdent(s, "view select field", expr.span))
    return `(r) => r.${segs.join(".")}`
  }
  if (!VALID_VIEW_AGG_FNS.has(expr.fn)) {
    throw new NornLangError([
      {
        code: "NORN-LANG-UNSAFE-LITERAL",
        severity: "error",
        message: `unsupported view aggregate function '${String(expr.fn)}'`,
        span: expr.span,
      },
    ])
  }
  if (expr.fn === "count") {
    return "Agg.count()"
  }
  return `Agg.${expr.fn}(${JSON.stringify(expr.field ?? "")})`
}

function emitLabelTarget(targetKind: string, target: string, ns: string, span: Span, diagnostics: Diagnostic[]): string {
  const qualify = (id: string): string => (id.includes(".") ? id : `${ns}.${id}`)
  if (targetKind === "objectType") {
    return `{ kind: "objectType", objectType: ${JSON.stringify(qualify(target))} }`
  }
  if (targetKind === "property") {
    const parts = target.split(".")
    if (parts.length < 2) {
      diagnostics.push({
        code: "NORN-LANG-LABEL-TARGET",
        severity: "error",
        message: `property label target '${target}' must be '<Object>.<property>' or '<ns>.<Object>.<property>'`,
        span,
      })
      return "{}"
    }
    const prop = parts[parts.length - 1]!
    const obj = qualify(parts.slice(0, -1).join("."))
    return `{ kind: "property", objectType: ${JSON.stringify(obj)}, property: ${JSON.stringify(prop)} }`
  }
  if (targetKind === "enumValue") {
    const parts = target.split(".")
    if (parts.length < 3) {
      diagnostics.push({
        code: "NORN-LANG-LABEL-TARGET",
        severity: "error",
        message: `enumValue label target '${target}' must be '<Object>.<property>.<value>'`,
        span,
      })
      return "{}"
    }
    const val = parts[parts.length - 1]!
    const prop = parts[parts.length - 2]!
    const obj = qualify(parts.slice(0, -2).join("."))
    return `{ kind: "enumValue", objectType: ${JSON.stringify(obj)}, property: ${JSON.stringify(prop)}, value: ${JSON.stringify(val)} }`
  }
  if (targetKind === "action") {
    return `{ kind: "action", actionId: ${JSON.stringify(qualify(target))} }`
  }
  if (targetKind === "rule") {
    return `{ kind: "rule", ruleId: ${JSON.stringify(qualify(target))} }`
  }
  if (targetKind === "law") {
    return `{ kind: "law", lawId: ${JSON.stringify(qualify(target))} }`
  }
  if (targetKind === "refusal") {
    return `{ kind: "refusal", code: ${JSON.stringify(qualify(target))} }`
  }
  if (targetKind === "page") {
    const parts = target.split(".")
    if (parts.length < 2) {
      diagnostics.push({
        code: "NORN-LANG-LABEL-TARGET",
        severity: "error",
        message: `page label target '${target}' must be '<widgetId>.<pageId>'`,
        span,
      })
      return "{}"
    }
    const pageId = parts[parts.length - 1]!
    const widgetId = parts.slice(0, -1).join(".")
    return `{ kind: "page", widgetId: ${JSON.stringify(widgetId)}, pageId: ${JSON.stringify(pageId)} }`
  }
  if (targetKind === "uiString") {
    const parts = target.split(".")
    if (parts.length < 2) {
      diagnostics.push({
        code: "NORN-LANG-LABEL-TARGET",
        severity: "error",
        message: `uiString label target '${target}' must be '<namespace>.<contentHash>'`,
        span,
      })
      return "{}"
    }
    const contentHash = parts[parts.length - 1]!
    const namespace = parts.slice(0, -1).join(".")
    return `{ kind: "uiString", namespace: ${JSON.stringify(namespace)}, contentHash: ${JSON.stringify(contentHash)} }`
  }
  diagnostics.push({
    code: "NORN-LANG-LABEL-TARGET",
    severity: "error",
    message: `unknown label target kind '${targetKind}'`,
    span,
  })
  return "{}"
}

export function emitTs(ast: NornFile): EmittedTs {
  const diagnostics: Diagnostic[] = []
  const objectByName = new Map<string, ObjectNode>()
  const actionByName = new Map<string, ActionNode>()
  const refusalCodes = new Set<string>()
  const ledgerIds = new Set<string>()
  const actionNames = new Set<string>()
  const lawNames = new Set<string>()
  const viewNames = new Set<string>()

  for (const decl of ast.declarations) {
    if (decl.kind === "object") {
      if (objectByName.has(decl.name)) {
        diagnostics.push({
          code: "NORN-LANG-DUP-OBJECT",
          severity: "error",
          message: `duplicate object declaration '${decl.name}'`,
          span: decl.span,
        })
      }
      objectByName.set(decl.name, decl)
      for (const l of decl.ledgers) {
        ledgerIds.add(l.id)
      }
      for (const law of decl.laws) {
        lawNames.add(law.name)
      }
    } else if (decl.kind === "refusals") {
      for (const e of decl.entries) {
        refusalCodes.add(e.code)
      }
    } else if (decl.kind === "action") {
      actionNames.add(decl.name)
      actionByName.set(decl.name, decl)
    } else if (decl.kind === "view") {
      viewNames.add(decl.name)
    }
  }

  for (const obj of objectByName.values()) {
    if (obj.lifecycle === undefined) continue
    for (const tr of obj.lifecycle.transitions) {
      const act = actionByName.get(tr.by)
      if (act === undefined) {
        diagnostics.push({
          code: "NORN-LANG-LIFECYCLE-MISMATCH",
          severity: "error",
          message: `lifecycle transition '${tr.from} -> ${tr.to}' names undeclared action '${tr.by}'`,
          span: tr.span,
        })
        continue
      }
      const matchingBindings = act.bindings
        .filter((b) => b.objectType === obj.name || b.objectType === `${ast.domain.namespace}.${obj.name}`)
        .map((b) => b.name)
      if (matchingBindings.length === 0) {
        diagnostics.push({
          code: "NORN-LANG-LIFECYCLE-MISMATCH",
          severity: "error",
          message: `lifecycle action '${tr.by}' does not bind object '${obj.name}'`,
          span: tr.span,
        })
        continue
      }
      const writesTargetState = act.sets.some(
        (w) =>
          matchingBindings.includes(w.binding) &&
          w.property === "status" &&
          w.value.kind === "ident" &&
          w.value.name === tr.to,
      )
      if (!writesTargetState) {
        diagnostics.push({
          code: "NORN-LANG-LIFECYCLE-MISMATCH",
          severity: "error",
          message: `lifecycle transition '${tr.from} -> ${tr.to} by ${tr.by}' does not match any 'status = ${tr.to}' write in action '${tr.by}'`,
          span: tr.span,
        })
      }
    }
  }

  for (const decl of ast.declarations) {
    if (decl.kind === "goal") {
      for (const c of decl.constraints) {
        if (!lawNames.has(c)) {
          diagnostics.push({
            code: "NORN-LANG-UNKNOWN-LAW",
            severity: "error",
            message: `goal constraint '${c}' is not a declared law`,
            span: decl.span,
          })
        }
      }
      for (const o of decl.objectives) {
        if (!viewNames.has(o.view)) {
          diagnostics.push({
            code: "NORN-LANG-UNKNOWN-VIEW",
            severity: "error",
            message: `goal objective view '${o.view}' is not declared`,
            span: o.span,
          })
        }
      }
    }
    if (decl.kind !== "action") continue
    const bindingTypes = new Map<string, string>()
    const inputNames = new Set<string>()
    for (const b of decl.bindings) {
      bindingTypes.set(b.name, b.objectType)
    }
    for (const i of decl.inputs) {
      if (bindingTypes.has(i.name)) {
        diagnostics.push({
          code: "NORN-LANG-SHADOW",
          severity: "error",
          message: `input '${i.name}' shadows action binding '${i.name}' (G5/G6)`,
          span: i.span,
        })
      }
      inputNames.add(i.name)
    }
    for (const g of decl.requires) {
      if (!refusalCodes.has(g.refusal)) {
        diagnostics.push({
          code: "NORN-LANG-UNKNOWN-REFUSAL",
          severity: "error",
          message: `refusal code '${g.refusal}' is not declared in 'refusals'`,
          span: g.span,
        })
      }
    }
    for (const w of decl.sets) {
      const objName = bindingTypes.get(w.binding)
      if (objName === undefined) {
        diagnostics.push({
          code: "NORN-LANG-UNKNOWN-BINDING",
          severity: "error",
          message: `write target '${w.binding}' is not a declared binding on action '${decl.name}'`,
          span: w.span,
        })
        continue
      }
      const obj = objectByName.get(objName)
      if (obj !== undefined && w.value.kind === "ident" && inputNames.has(w.value.name)) {
        const enumValues =
          w.property === "status" && obj.lifecycle !== undefined
            ? obj.lifecycle.states
            : obj.properties.find((p) => p.name === w.property)?.ty.kind === "enum"
              ? (obj.properties.find((p) => p.name === w.property)!.ty as { readonly values: readonly string[] }).values
              : []
        if (enumValues.includes(w.value.name)) {
          diagnostics.push({
            code: "NORN-LANG-SHADOW",
            severity: "error",
            message: `identifier '${w.value.name}' collides between input parameter and enum/lifecycle variant (G6)`,
            span: w.value.span,
          })
        }
      }
    }
    for (const tr of decl.transfers) {
      if (!ledgerIds.has(tr.ledger)) {
        diagnostics.push({
          code: "NORN-LANG-UNKNOWN-LEDGER",
          severity: "error",
          message: `ledger '${tr.ledger}' is not declared on any object`,
          span: tr.span,
        })
      }
    }
    for (const tm of decl.timers) {
      if (!actionNames.has(tm.action)) {
        diagnostics.push({
          code: "NORN-LANG-UNKNOWN-ACTION",
          severity: "error",
          message: `timer action '${tm.action}' is not declared`,
          span: tm.span,
        })
      }
    }
  }

  const lines: string[] = []
  const lineSpans = new Map<number, Span>()
  const pointerSpans = new Map<string, Span>()
  const push = (line: string, span: Span): void => {
    lines.push(line)
    lineSpans.set(lines.length, span)
  }

  const ns = ast.domain.namespace
  const domVar = "__domain"
  const nameScope = new TsNameScope()
  for (const decl of ast.declarations) {
    if (decl.kind === "refusals") {
      for (const entry of decl.entries) nameScope.declare("refusal", entry.code, entry.span)
    } else if (decl.kind === "object") {
      nameScope.declare("object", decl.name, decl.span)
      for (const ledger of decl.ledgers) nameScope.declare("ledger", ledger.id, ledger.span)
      for (const no of decl.noOverlaps) nameScope.declare("noOverlap", no.id, no.span)
      for (const law of decl.laws) nameScope.declare("law", law.name, law.span)
    } else if (decl.kind === "action") {
      nameScope.declare("action", decl.name, decl.span)
    } else if (decl.kind === "view") {
      nameScope.declare("view", decl.name, decl.span)
    } else if (decl.kind === "goal") {
      nameScope.declare("goal", decl.id, decl.span)
    } else if (decl.kind === "permissions") {
      nameScope.declare("permissions", decl.id, decl.span)
    } else if (decl.kind === "labels") {
      nameScope.declare("labels", decl.id, decl.span)
    }
  }
  const declaredObjectsSoFar = new Set<string>()
  const needsAgg = ast.declarations.some((d) => d.kind === "view" && d.show.some((s) => s.expr.kind === "agg"))
  const needsMarking = ast.declarations.some(
    (d) => d.kind === "object" && d.properties.some((p) => p.markings.length > 0),
  )
  const imports = ["E", "Norn", "T"]
  if (needsAgg) imports.unshift("Agg")
  if (needsMarking) imports.push("marking")
  push(`import { ${imports.join(", ")} } from "@norn/authoring/v2"`, ast.domain.span)
  push("", ast.domain.span)

  const domFields = [
    `namespace: ${JSON.stringify(ns)}`,
    `version: ${JSON.stringify(ast.domain.version)}`,
    `scope: [${ast.domain.scope.map((s) => JSON.stringify(s)).join(", ")}]`,
    `access: ${JSON.stringify(ast.domain.access.includes(".") ? ast.domain.access : `${ns}.${ast.domain.access}`)}`,
  ]
  if (ast.domain.timezone !== undefined) {
    domFields.push(`timezone: ${JSON.stringify(ast.domain.timezone)}`)
  }
  push(`export const ${domVar} = Norn.domain({ ${domFields.join(", ")} })`, ast.domain.span)

  for (const decl of ast.declarations) {
    push("", decl.span)
    if (decl.kind === "refusals") {
      emitRefusals(decl, domVar, nameScope, push)
    } else if (decl.kind === "object") {
      emitObject(decl, ns, domVar, nameScope, declaredObjectsSoFar, push, pointerSpans, diagnostics)
      declaredObjectsSoFar.add(decl.name)
    } else if (decl.kind === "action") {
      emitAction(decl, ns, domVar, nameScope, objectByName, push, pointerSpans, diagnostics)
    } else if (decl.kind === "view") {
      emitView(decl, ns, domVar, nameScope, objectByName, push, pointerSpans, diagnostics)
    } else if (decl.kind === "goal") {
      emitGoal(decl, ns, domVar, nameScope, push, pointerSpans)
    } else if (decl.kind === "permissions") {
      emitPermissions(decl, ns, domVar, nameScope, actionNames, push, pointerSpans, diagnostics)
    } else if (decl.kind === "labels") {
      emitLabels(decl, ns, domVar, nameScope, push, pointerSpans, diagnostics)
    }
  }

  if (diagnostics.length > 0) {
    throw new NornLangError(diagnostics)
  }

  return {
    code: `${lines.join("\n")}\n`,
    lineSpans,
    pointerSpans,
  }
}

function emitRefusals(
  decl: RefusalsNode,
  domVar: string,
  nameScope: TsNameScope,
  push: (line: string, span: Span) => void,
): void {
  for (const entry of decl.entries) {
    const fields = [`code: ${JSON.stringify(entry.code)}`]
    if (entry.category !== undefined) {
      fields.push(`status: ${JSON.stringify(entry.category)}`)
    }
    push(`export const ${nameScope.ref("refusal", entry.code, entry.span)} = Norn.refusal(${domVar}, { ${fields.join(", ")} })`, entry.span)
  }
}

function emitObject(
  decl: ObjectNode,
  ns: string,
  domVar: string,
  nameScope: TsNameScope,
  declaredObjectsSoFar: ReadonlySet<string>,
  push: (line: string, span: Span) => void,
  pointerSpans: Map<string, Span>,
  diagnostics: Diagnostic[],
): void {
  const artifactId = `${ns}.${decl.name}.entity`
  const objVar = nameScope.ref("object", decl.name, decl.span)
  pointerSpans.set(artifactId, decl.span)
  pointerSpans.set(`${artifactId}#/payload/objectType`, decl.span)
  push(`export const ${objVar} = Norn.object(${domVar}, {`, decl.span)
  push(`  name: ${JSON.stringify(decl.name)},`, decl.span)
  if (decl.extends !== undefined) {
    push(`  extends: ${nameScope.ref("object", decl.extends, decl.span)},`, decl.span)
  }
  if (decl.implements.length > 0) {
    push(`  implements: [${decl.implements.map((i) => JSON.stringify(i)).join(", ")}],`, decl.span)
  }
  if (decl.consumption !== "unrestricted") {
    push(`  consumption: ${JSON.stringify(decl.consumption)},`, decl.span)
  }
  if (decl.immutable === true) {
    push("  immutable: true,", decl.span)
  }
  if (decl.reversible !== undefined) {
    if (decl.reversible.order === "any") {
      push(`  reversible: { order: "any" },`, decl.reversible.span)
    } else {
      const parentLink = assertSafeIdent(decl.reversible.parent, "reversible parent", decl.reversible.span)
      push(`  reversible: { order: "latest_first", parent: ${JSON.stringify(parentLink)} },`, decl.reversible.span)
    }
  }
  if (decl.markings.length > 0) {
    push(`  markings: [${decl.markings.map((m) => JSON.stringify(m)).join(", ")}],`, decl.span)
  }
  const createOnlyProps: string[] = []
  push("  properties: {", decl.span)
  for (const prop of decl.properties) {
    const safeProp = assertSafeIdent(prop.name, "object property", prop.span)
    if (prop.ty.kind === "through" && (prop.markings.length > 0 || prop.protectedBy !== undefined)) {
      diagnostics.push({
        code: "NORN-LANG-PROP-MOD",
        severity: "error",
        message: "'through' properties inherit markings from the target property; do not specify markings or protectedBy",
        span: prop.span,
      })
    }
    if (prop.createOnly === true) {
      if (
        prop.ty.kind === "through" ||
        prop.ty.kind === "snapshot" ||
        prop.ty.kind === "derivedCount" ||
        prop.ty.kind === "derivedSum"
      ) {
        diagnostics.push({
          code: "NORN-LANG-PROP-MOD",
          severity: "error",
          message: `'create_only' is not valid on '${prop.ty.kind}' property '${safeProp}'`,
          span: prop.span,
        })
      } else if (decl.lifecycle !== undefined && safeProp === "status") {
        diagnostics.push({
          code: "NORN-LANG-PROP-MOD",
          severity: "error",
          message: "'create_only' cannot be declared on the lifecycle 'status' property",
          span: prop.span,
        })
      } else {
        createOnlyProps.push(safeProp)
      }
    }
    pointerSpans.set(`${artifactId}#/payload/objectType/properties/${safeProp}`, prop.span)
    let tyExpr = emitType(prop.ty, nameScope, ns, diagnostics, { allowPropertyOnly: true, allowNonBlank: true })
    if (prop.protectedBy !== undefined) {
      tyExpr = `T.protected(${JSON.stringify(prop.protectedBy)}, ${tyExpr})`
    }
    for (let i = prop.markings.length - 1; i >= 0; i--) {
      tyExpr = `marking(${JSON.stringify(prop.markings[i]!)}, ${tyExpr})`
    }
    push(`    ${safeProp}: ${tyExpr},`, prop.span)
  }
  push("  },", decl.span)
  if (createOnlyProps.length > 0) {
    push(`  createOnly: [${createOnlyProps.map((p) => JSON.stringify(p)).join(", ")}],`, decl.span)
  }
  if (decl.links.length > 0) {
    push("  links: {", decl.span)
    for (const link of decl.links) {
      const safeLink = assertSafeIdent(link.name, "object link", link.span)
      const targetExpr = link.target.includes(".")
        ? JSON.stringify(link.target)
        : declaredObjectsSoFar.has(link.target)
          ? nameScope.ref("object", link.target, link.span)
          : JSON.stringify(`${ns}.${link.target}`)
      push(`    ${safeLink}: T.link(${targetExpr}, ${JSON.stringify(link.cardinality)}),`, link.span)
    }
    push("  },", decl.span)
  }
  if (decl.ownedRows.length > 0) {
    const entries = decl.ownedRows.map((o) => {
      const safeName = assertSafeIdent(o.name, "object ownedRows", o.span)
      const maxVal = assertSafeFiniteNumber(o.max, "ownedRows.max", o.span)
      const fields = [`of: ${nameScope.ref("object", o.of, o.span)}`, `max: ${maxVal}`]
      if (!o.cascade) fields.push("cascade: false")
      return `${safeName}: { ${fields.join(", ")} }`
    })
    push(`  ownedRows: { ${entries.join(", ")} },`, decl.ownedRows[0]!.span)
  }
  if (decl.unique.length > 0) {
    const groups = decl.unique.map((g) => `[${g.map((f) => JSON.stringify(f)).join(", ")}]`).join(", ")
    push(`  unique: [${groups}],`, decl.span)
  }
  if (decl.lifecycle !== undefined) {
    const lc = decl.lifecycle
    const states = lc.states.map((s) => JSON.stringify(s)).join(", ")
    const immPart =
      lc.immutable !== undefined && lc.immutable.length > 0
        ? `, immutable: [${lc.immutable.map((s) => JSON.stringify(s)).join(", ")}]`
        : ""
    push(`  lifecycle: { states: [${states}], initial: ${JSON.stringify(lc.initial)}${immPart} },`, lc.span)
  }
  push("})", decl.span)

  for (const ledger of decl.ledgers) {
    const fields = [
      `id: ${JSON.stringify(ledger.id)}`,
      `on: ${objVar}`,
      `quantity: ${JSON.stringify(ledger.property)}`,
    ]
    if (ledger.unit !== undefined) {
      fields.push(`unit: ${JSON.stringify(ledger.unit)}`)
    }
    if (ledger.negative) {
      fields.push("negative: true")
    }
    push(`export const ${nameScope.ref("ledger", ledger.id, ledger.span)} = Norn.ledger(${domVar}, { ${fields.join(", ")} })`, ledger.span)
  }

  for (const no of decl.noOverlaps) {
    const fields = [
      `id: ${JSON.stringify(no.id)}`,
      `on: ${objVar}`,
      `start: ${JSON.stringify(no.start)}`,
      `end: ${JSON.stringify(no.end)}`,
    ]
    if (no.groupBy.length > 0) {
      fields.push(`partitionBy: [${no.groupBy.map((g) => JSON.stringify(g)).join(", ")}]`)
    }
    push(`export const ${nameScope.ref("noOverlap", no.id, no.span)} = Norn.noOverlap(${domVar}, { ${fields.join(", ")} })`, no.span)
  }

  const objectProps = new Set(decl.properties.map((p) => p.name))
  for (const law of decl.laws) {
    const lawParam = safeParamIdent(law.alias, "law alias", law.span)
    const ctx: ExprContext = {
      mode: "law",
      lawAlias: law.alias,
      lawParam,
      objectProps,
      bindings: new Set(),
      inputs: new Set(),
      enumsByBindingProp: new Map(),
      diagnostics,
    }
    const bodyExpr =
      law.condition !== undefined
        ? `E.or(E.not(${emitActionExpr(law.condition, ctx)}), ${emitActionExpr(law.body, ctx)})`
        : emitActionExpr(law.body, ctx)
    push(
      `export const ${nameScope.ref("law", law.name, law.span)} = Norn.law(${domVar}, { id: ${JSON.stringify(law.name)}, on: ${objVar}, invariant: (${lawParam}) => ${bodyExpr} })`,
      law.span,
    )
  }
}

function emitAction(
  decl: ActionNode,
  ns: string,
  domVar: string,
  nameScope: TsNameScope,
  objectByName: ReadonlyMap<string, ObjectNode>,
  push: (line: string, span: Span) => void,
  pointerSpans: Map<string, Span>,
  diagnostics: Diagnostic[],
): void {
  const artifactId = `${ns}.${decl.name}.action`
  pointerSpans.set(artifactId, decl.span)
  pointerSpans.set(`${artifactId}#/payload/extensions/norn.v2~11.0.0/action`, decl.span)

  const pins = decl.bindings.filter((b) => b.mode === "pins")
  const consumes = decl.bindings.filter((b) => b.mode === "consumes")
  const creates = decl.bindings.filter((b) => b.mode === "creates")

  const bindingSet = new Set(decl.bindings.map((b) => b.name))
  const inputSet = new Set(decl.inputs.map((i) => i.name))
  const enumsByBindingProp = new Map<string, ReadonlySet<string>>()
  for (const b of decl.bindings) {
    const obj = objectByName.get(b.objectType)
    if (obj === undefined) continue
    if (obj.lifecycle !== undefined) {
      enumsByBindingProp.set(`${b.name}.status`, new Set(obj.lifecycle.states))
    }
    for (const p of obj.properties) {
      if (p.ty.kind === "enum") {
        enumsByBindingProp.set(`${b.name}.${p.name}`, new Set(p.ty.values))
      }
    }
  }
  const ctx: ExprContext = {
    mode: "action",
    bindings: bindingSet,
    inputs: inputSet,
    enumsByBindingProp,
    diagnostics,
  }

  push(`export const ${nameScope.ref("action", decl.name, decl.span)} = Norn.action(${domVar}, {`, decl.span)
  push(`  id: ${JSON.stringify(decl.name)},`, decl.span)
  if (decl.access !== undefined) {
    const acc = decl.access.includes(".") ? decl.access : `${ns}.${decl.access}`
    push(`  access: ${JSON.stringify(acc)},`, decl.span)
  }
  if (decl.confidentialOutcome.length > 0) {
    push(
      `  confidentialOutcome: [${decl.confidentialOutcome.map((m) => JSON.stringify(m)).join(", ")}],`,
      decl.span,
    )
  }
  if (consumes.length > 0) {
    push(
      `  consumes: { ${consumes.map((b) => `${assertSafeIdent(b.name, "action binding", b.span)}: ${nameScope.ref("object", b.objectType, b.span)}`).join(", ")} },`,
      consumes[0]!.span,
    )
  }
  if (pins.length > 0) {
    push(
      `  pins: { ${pins.map((b) => `${assertSafeIdent(b.name, "action binding", b.span)}: ${nameScope.ref("object", b.objectType, b.span)}`).join(", ")} },`,
      pins[0]!.span,
    )
  }
  if (creates.length > 0) {
    push(
      `  produces: { ${creates.map((b) => `${assertSafeIdent(b.name, "action binding", b.span)}: ${nameScope.ref("object", b.objectType, b.span)}`).join(", ")} },`,
      creates[0]!.span,
    )
  }
  if (decl.reverses !== undefined) {
    const target = assertSafeIdent(decl.reverses.target, "reverses target", decl.reverses.span)
    const produced = assertSafeIdent(decl.reverses.produced, "reverses produced", decl.reverses.span)
    push(`  reverses: { target: ${JSON.stringify(target)}, produced: ${JSON.stringify(produced)} },`, decl.reverses.span)
  }
  if (decl.ownedRows.length > 0) {
    const grouped = new Map<string, string[]>()
    for (const o of decl.ownedRows) {
      const safeBinding = assertSafeIdent(o.binding, "action ownedRows binding", o.span)
      const safeCol = assertSafeIdent(o.collection, "action ownedRows collection", o.span)
      const list = grouped.get(safeBinding) ?? []
      list.push(`${safeCol}: ${JSON.stringify(o.inputKey)}`)
      grouped.set(safeBinding, list)
    }
    const entries = [...grouped.entries()].map(([b, cols]) => `${b}: { ${cols.join(", ")} }`)
    push(`  ownedRows: { ${entries.join(", ")} },`, decl.ownedRows[0]!.span)
  }
  if (decl.inputs.length > 0) {
    push("  input: {", decl.inputs[0]!.span)
    for (const inp of decl.inputs) {
      push(
        `    ${assertSafeIdent(inp.name, "action input", inp.span)}: ${emitType(inp.ty, nameScope, ns, diagnostics, { allowPropertyOnly: false, allowNonBlank: false })},`,
        inp.span,
      )
    }
    push("  },", decl.inputs[0]!.span)
  }
  if (decl.requires.length > 0) {
    const uniqueRefusals = [...new Set(decl.requires.map((g) => g.refusal))]
    push(
      `  refusal: [${uniqueRefusals.map((r) => nameScope.ref("refusal", r, decl.requires[0]!.span)).join(", ")}],`,
      decl.requires[0]!.span,
    )
  }
  if (decl.timers.length > 0) {
    const ts = decl.timers
      .map((t) => `{ id: ${JSON.stringify(t.id)}, after: ${JSON.stringify(t.after)}, action: ${nameScope.ref("action", t.action, t.span)} }`)
      .join(", ")
    push(`  timers: [${ts}],`, decl.timers[0]!.span)
  }
  if (decl.acceptReceipt !== undefined) {
    const r = decl.acceptReceipt
    push("  acceptReceipt: {", r.span)
    push(`    referenceField: ${JSON.stringify(r.referenceField)},`, r.span)
    push(`    manifestDigest: ${JSON.stringify(r.manifestDigest)},`, r.span)
    push(`    digestProperty: ${JSON.stringify(r.digestProperty)},`, r.span)
    if (r.resultBindings.length > 0) {
      const rb = r.resultBindings.map((b) => `${assertSafeIdent(b.key, "receipt resultBinding", b.span)}: ${JSON.stringify(b.value)}`).join(", ")
      push(`    resultBindings: { ${rb} },`, r.span)
    }
    push("  },", r.span)
  }
  if (decl.commands.length > 0) {
    push("  commands: [", decl.commands[0]!.span)
    for (const c of decl.commands) {
      const f = c.fields.map((x) => `${assertSafeIdent(x.key, "command field", x.span)}: ${JSON.stringify(x.value)}`).join(", ")
      push(
        `    { connector: ${JSON.stringify(c.connector)}, operation: ${JSON.stringify(c.operation)}, doctype: ${JSON.stringify(c.doctype)}, fields: { ${f} } },`,
        c.span,
      )
    }
    push("  ],", decl.commands[0]!.span)
  }

  push("  decide: (ctx) => ({", decl.span)
  if (decl.requires.length > 0) {
    push("    refuse: [", decl.requires[0]!.span)
    for (let i = 0; i < decl.requires.length; i++) {
      const g = decl.requires[i]!
      pointerSpans.set(`${artifactId}#/payload/extensions/norn.v2~11.0.0/action/preconditions/${i}/rule`, g.span)
      push(`      Norn.refuseIf(${emitNegatedGuard(g.condition, ctx)}, ${nameScope.ref("refusal", g.refusal, g.span)}),`, g.span)
    }
    push("    ],", decl.requires[0]!.span)
  } else {
    push("    refuse: [],", decl.span)
  }

  const byBinding = new Map<string, { readonly property: string; readonly value: ExprNode; readonly span: Span }[]>()
  for (let i = 0; i < decl.sets.length; i++) {
    const w = decl.sets[i]!
    pointerSpans.set(`${artifactId}#/payload/extensions/norn.v2~11.0.0/action/writes/${i}/rule`, w.span)
    const safeBinding = assertSafeIdent(w.binding, "write binding", w.span)
    const list = byBinding.get(safeBinding) ?? []
    list.push({ property: w.property, value: w.value, span: w.span })
    byBinding.set(safeBinding, list)
  }
  push("    write: {", decl.span)
  for (const [bName, writes] of byBinding) {
    push(`      ${bName}: {`, writes[0]!.span)
    for (const w of writes) {
      const safeProp = assertSafeIdent(w.property, "write property", w.span)
      const expectedEnum = enumsByBindingProp.get(`${bName}.${safeProp}`)
      push(`        ${safeProp}: ${emitWriteValue(w.value, ctx, expectedEnum)},`, w.span)
    }
    push("      },", writes[0]!.span)
  }
  push("    },", decl.span)

  if (decl.transfers.length > 0) {
    push("    transfers: [", decl.transfers[0]!.span)
    for (const tr of decl.transfers) {
      push(
        `      { ledger: ${nameScope.ref("ledger", tr.ledger, tr.span)}, from: ${JSON.stringify(tr.from)}, to: ${JSON.stringify(tr.to)}, amount: ${emitActionExpr(tr.amount, ctx)} },`,
        tr.span,
      )
    }
    push("    ],", decl.transfers[0]!.span)
  }

  push("  }),", decl.span)
  push("})", decl.span)
}

function emitView(
  decl: ViewNode,
  ns: string,
  domVar: string,
  nameScope: TsNameScope,
  objectByName: ReadonlyMap<string, ObjectNode>,
  push: (line: string, span: Span) => void,
  pointerSpans: Map<string, Span>,
  diagnostics: Diagnostic[],
): void {
  const artifactId = `${ns}.${decl.from}.entity`
  pointerSpans.set(`${artifactId}#/payload/extensions/norn.v2~11.0.0/views/${decl.name}`, decl.span)
  const objectProps = new Set(objectByName.get(decl.from)?.properties.map((p) => p.name) ?? [])
  const ctx: ExprContext = {
    mode: "view",
    objectProps,
    bindings: new Set(),
    inputs: new Set(),
    enumsByBindingProp: new Map(),
    diagnostics,
  }
  push(`export const ${nameScope.ref("view", decl.name, decl.span)} = Norn.view(${domVar}, {`, decl.span)
  push(`  id: ${JSON.stringify(decl.name)},`, decl.span)
  push(`  from: ${nameScope.ref("object", decl.from, decl.span)},`, decl.span)
  if (decl.access !== undefined) {
    const acc = decl.access.includes(".") ? decl.access : `${ns}.${decl.access}`
    push(`  access: ${JSON.stringify(acc)},`, decl.span)
  }
  if (decl.only !== undefined) {
    push(`  where: (r) => ${emitActionExpr(decl.only, ctx)},`, decl.only.span)
  }
  if (decl.groupBy.length > 0) {
    push(`  groupBy: [${decl.groupBy.map((g) => JSON.stringify(g)).join(", ")}],`, decl.span)
  }
  push("  select: {", decl.span)
  for (const item of decl.show) {
    push(`    ${assertSafeIdent(item.alias, "view select alias", item.span)}: ${emitViewSelectExpr(item.expr)},`, item.span)
  }
  push("  },", decl.span)
  if (decl.sortBy.length > 0) {
    const orders = decl.sortBy
      .map((o) =>
        o.direction === "asc"
          ? `{ column: ${JSON.stringify(o.column)} }`
          : `{ column: ${JSON.stringify(o.column)}, direction: "desc" }`,
      )
      .join(", ")
    push(`  orderBy: [${orders}],`, decl.span)
  }
  if (
    decl.limitDefault !== undefined &&
    (!Number.isSafeInteger(decl.limitDefault) || decl.limitDefault < 1 || decl.limitDefault > MAX_VIEW_LIMIT)
  ) {
    diagnostics.push({
      code: "NORN-LANG-VIEW-LIMIT",
      severity: "error",
      message: `view '${decl.name}' limitDefault (${String(decl.limitDefault)}) must be an integer between 1 and ${MAX_VIEW_LIMIT}`,
      span: decl.span,
    })
  } else if (
    decl.limitMax !== undefined &&
    (!Number.isSafeInteger(decl.limitMax) || decl.limitMax < 1 || decl.limitMax > MAX_VIEW_LIMIT)
  ) {
    diagnostics.push({
      code: "NORN-LANG-VIEW-LIMIT",
      severity: "error",
      message: `view '${decl.name}' limitMax (${String(decl.limitMax)}) must be an integer between 1 and ${MAX_VIEW_LIMIT}`,
      span: decl.span,
    })
  } else if (decl.limitDefault === undefined && decl.limitMax !== undefined) {
    diagnostics.push({
      code: "NORN-LANG-VIEW-LIMIT",
      severity: "error",
      message: `view '${decl.name}' cannot specify limitMax without limitDefault`,
      span: decl.span,
    })
  } else if (decl.limitDefault !== undefined) {
    const defLim = decl.limitDefault
    const maxLim = decl.limitMax ?? decl.limitDefault
    if (maxLim < defLim) {
      diagnostics.push({
        code: "NORN-LANG-VIEW-LIMIT",
        severity: "error",
        message: `view '${decl.name}' limitMax (${maxLim}) cannot be less than limitDefault (${defLim})`,
        span: decl.span,
      })
    } else {
      push(`  limit: { default: ${defLim}, max: ${maxLim} },`, decl.span)
    }
  }
  push("})", decl.span)
}

function emitGoal(
  decl: GoalNode,
  ns: string,
  domVar: string,
  nameScope: TsNameScope,
  push: (line: string, span: Span) => void,
  pointerSpans: Map<string, Span>,
): void {
  const artifactId = `${ns}.${decl.id}.goal`
  pointerSpans.set(artifactId, decl.span)
  push(`export const ${nameScope.ref("goal", decl.id, decl.span)} = Norn.goal(${domVar}, {`, decl.span)
  push(`  id: ${JSON.stringify(decl.id)},`, decl.span)
  if (decl.constraints.length > 0) {
    push(`  constraints: [${decl.constraints.map((c) => nameScope.ref("law", c, decl.span)).join(", ")}],`, decl.span)
  }
  push("  objectives: {", decl.span)
  for (const o of decl.objectives) {
    const safeName = assertSafeIdent(o.name, "goal objective", o.span)
    const w = assertSafeFiniteNumber(o.weight, "goal objective weight", o.span)
    const minW = assertSafeFiniteNumber(o.minWeight, "goal objective minWeight", o.span)
    const maxW = assertSafeFiniteNumber(o.maxWeight, "goal objective maxWeight", o.span)
    push(
      `    ${safeName}: { view: ${nameScope.ref("view", o.view, o.span)}, column: ${JSON.stringify(o.column)}, unit: ${JSON.stringify(o.unit)}, per: ${JSON.stringify(o.per)}, direction: ${JSON.stringify(o.direction)}, weight: ${w}, minWeight: ${minW}, maxWeight: ${maxW} },`,
      o.span,
    )
  }
  push("  },", decl.span)
  push("})", decl.span)
}

function emitPermissions(
  decl: PermissionsNode,
  ns: string,
  domVar: string,
  nameScope: TsNameScope,
  actionNames: ReadonlySet<string>,
  push: (line: string, span: Span) => void,
  pointerSpans: Map<string, Span>,
  diagnostics: Diagnostic[],
): void {
  const artifactId = `${ns}.${decl.id}.policy`
  pointerSpans.set(artifactId, decl.span)
  const roles: string[] = []
  const revealEntries: string[] = []
  const declassifyEntries: string[] = []
  const grantsEntries: string[] = []

  for (const r of decl.roles) {
    if (r.run.includes("all")) {
      diagnostics.push({
        code: "NORN-LANG-PERM-WILDCARD",
        severity: "error",
        message: `role '${r.role}' cannot mix wildcard 'all' with explicit actions; qualify an action named 'all' as '${ns}.all'`,
        span: r.span,
      })
      continue
    }
    if (r.runAll === true && r.run.length > 0) {
      diagnostics.push({
        code: "NORN-LANG-PERM-WILDCARD",
        severity: "error",
        message: `role '${r.role}' cannot combine wildcard runAll with explicit actions`,
        span: r.span,
      })
      continue
    }
    const isWildcard = r.runAll === true
    const hasExplicitActions = r.run.length > 0
    const hasRevealOrDeclassify = r.reveal.length > 0 || r.declassify.length > 0
    if (!isWildcard && !hasExplicitActions && !hasRevealOrDeclassify) {
      diagnostics.push({
        code: "NORN-LANG-EMPTY-ROLE",
        severity: "error",
        message: `role '${r.role}' has no grants (run, reveal, or declassify) and runAll is false`,
        span: r.span,
      })
      continue
    }
    if (isWildcard) {
      roles.push(r.role)
    }
    if (hasExplicitActions) {
      const refs = r.run.map((a) => {
        if (a === `${ns}.all` && actionNames.has("all")) {
          return nameScope.ref("action", "all", r.span)
        }
        return actionNames.has(a) ? nameScope.ref("action", a, r.span) : JSON.stringify(a)
      })
      grantsEntries.push(`${JSON.stringify(r.role)}: [${refs.join(", ")}]`)
    }
    if (r.reveal.length > 0) {
      revealEntries.push(`${JSON.stringify(r.role)}: [${r.reveal.map((m) => JSON.stringify(m)).join(", ")}]`)
    }
    if (r.declassify.length > 0) {
      declassifyEntries.push(`${JSON.stringify(r.role)}: [${r.declassify.map((m) => JSON.stringify(m)).join(", ")}]`)
    }
  }

  push(`export const ${nameScope.ref("permissions", decl.id, decl.span)} = Norn.access(${domVar}, {`, decl.span)
  push(`  id: ${JSON.stringify(decl.id)},`, decl.span)
  if (roles.length > 0) {
    push(`  roles: [${roles.map((r) => JSON.stringify(r)).join(", ")}],`, decl.span)
  }
  if (grantsEntries.length > 0) {
    push(`  grants: { ${grantsEntries.join(", ")} },`, decl.span)
  }
  if (revealEntries.length > 0) {
    push(`  reveal: { ${revealEntries.join(", ")} },`, decl.span)
  }
  if (declassifyEntries.length > 0) {
    push(`  declassify: { ${declassifyEntries.join(", ")} },`, decl.span)
  }
  push("})", decl.span)
}

function emitLabels(
  decl: LabelsNode,
  ns: string,
  domVar: string,
  nameScope: TsNameScope,
  push: (line: string, span: Span) => void,
  pointerSpans: Map<string, Span>,
  diagnostics: Diagnostic[],
): void {
  const artifactId = `${ns}.${decl.id}.labels`
  pointerSpans.set(artifactId, decl.span)
  push(`export const ${nameScope.ref("labels", decl.id, decl.span)} = Norn.lexicon(${domVar}, {`, decl.span)
  push(`  id: ${JSON.stringify(decl.id)},`, decl.span)
  push(`  layer: ${JSON.stringify(decl.layer)},`, decl.span)
  if (decl.requiredLocales.length > 0) {
    push(`  requiredLocales: [${decl.requiredLocales.map((l) => JSON.stringify(l)).join(", ")}],`, decl.span)
  }
  push("  entries: [", decl.span)
  for (const e of decl.entries) {
    const targetExpr = emitLabelTarget(e.targetKind, e.target, ns, e.span, diagnostics)
    const labelMap = e.translations.map((t) => `${JSON.stringify(t.locale)}: ${JSON.stringify(t.text)}`).join(", ")
    push(`    { target: ${targetExpr}, label: { ${labelMap} } },`, e.span)
  }
  push("  ],", decl.span)
  push("})", decl.span)
}
