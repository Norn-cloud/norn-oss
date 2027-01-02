import type { ExprNode, NornFile, TypeNode } from "./ast.ts"

export const INVENTORY_VERSION = "1.0.0"

export type InventoryCategory =
  | "top_level"
  | "refusal_category"
  | "consumption"
  | "object_member"
  | "property_modifier"
  | "type_variant"
  | "numeric_sign"
  | "additivity"
  | "link_cardinality"
  | "unit_variant"
  | "action_clause"
  | "binding_mode"
  | "view_clause"
  | "view_aggregate"
  | "sort_direction"
  | "goal_clause"
  | "goal_direction"
  | "permission_clause"
  | "label_layer"
  | "label_target"
  | "expr_variant"
  | "unary_op"
  | "binary_op"
  | "builtin_call"

export interface InventoryItem {
  readonly id: string
  readonly category: InventoryCategory
  readonly label: string
  readonly parentKind?: string
  readonly fields: readonly string[]
  readonly exampleFixture: string
}

export const CONSTRUCT_INVENTORY: readonly InventoryItem[] = [
  { id: "decl.domain", category: "top_level", label: "Domain header", fields: ["namespace", "version", "scope", "access", "timezone"], exampleFixture: "full_coverage" },
  { id: "decl.refusals", category: "top_level", label: "Refusal catalog", fields: ["entries"], exampleFixture: "full_coverage" },
  { id: "decl.object", category: "top_level", label: "Object type", fields: ["name", "implements", "extends", "consumption", "immutable", "reversible", "markings", "properties", "links", "ownedRows", "unique", "lifecycle", "ledgers", "noOverlaps", "laws"], exampleFixture: "full_coverage" },
  { id: "decl.action", category: "top_level", label: "Action", fields: ["name", "access", "confidentialOutcome", "bindings", "reverses", "ownedRows", "inputs", "requires", "sets", "transfers", "timers", "commands", "acceptReceipt"], exampleFixture: "full_coverage" },
  { id: "decl.view", category: "top_level", label: "View", fields: ["name", "from", "access", "only", "groupBy", "show", "sortBy", "limitDefault", "limitMax"], exampleFixture: "full_coverage" },
  { id: "decl.goal", category: "top_level", label: "Goal", fields: ["id", "constraints", "objectives"], exampleFixture: "full_coverage" },
  { id: "decl.permissions", category: "top_level", label: "Permissions policy", fields: ["id", "roles"], exampleFixture: "full_coverage" },
  { id: "decl.labels", category: "top_level", label: "Labels catalog", fields: ["id", "layer", "requiredLocales", "entries"], exampleFixture: "full_coverage" },

  { id: "refusal.category.precondition", category: "refusal_category", label: "Precondition refusal", parentKind: "refusals", fields: ["code", "category"], exampleFixture: "full_coverage" },
  { id: "refusal.category.permission", category: "refusal_category", label: "Permission refusal", parentKind: "refusals", fields: ["code", "category"], exampleFixture: "full_coverage" },
  { id: "refusal.category.conflict", category: "refusal_category", label: "Conflict refusal", parentKind: "refusals", fields: ["code", "category"], exampleFixture: "full_coverage" },
  { id: "refusal.category.invalid", category: "refusal_category", label: "Invalid input refusal", parentKind: "refusals", fields: ["code", "category"], exampleFixture: "full_coverage" },
  { id: "refusal.category.limit", category: "refusal_category", label: "Limit refusal", parentKind: "refusals", fields: ["code", "category"], exampleFixture: "full_coverage" },

  { id: "object.consumption.unrestricted", category: "consumption", label: "Unrestricted object", parentKind: "object", fields: ["consumption"], exampleFixture: "full_coverage" },
  { id: "object.consumption.affine", category: "consumption", label: "Affine object", parentKind: "object", fields: ["consumption"], exampleFixture: "full_coverage" },
  { id: "object.consumption.linear", category: "consumption", label: "Linear object", parentKind: "object", fields: ["consumption"], exampleFixture: "full_coverage" },

  { id: "object.member.property", category: "object_member", label: "Property", parentKind: "object", fields: ["name", "ty", "createOnly", "markings", "protectedBy"], exampleFixture: "full_coverage" },
  { id: "object.member.immutable", category: "object_member", label: "Immutable object flag", parentKind: "object", fields: ["immutable"], exampleFixture: "full_coverage" },
  { id: "object.member.reversible.any", category: "object_member", label: "Reversible object (any order)", parentKind: "object", fields: ["order"], exampleFixture: "full_coverage" },
  { id: "object.member.reversible.latest_first", category: "object_member", label: "Reversible object (latest_first)", parentKind: "object", fields: ["order", "parent"], exampleFixture: "full_coverage" },
  { id: "object.member.link", category: "object_member", label: "Link", parentKind: "object", fields: ["name", "target", "cardinality"], exampleFixture: "full_coverage" },
  { id: "object.member.ownedRows.cascade", category: "object_member", label: "Owned rows (cascade)", parentKind: "object", fields: ["name", "of", "max", "cascade"], exampleFixture: "full_coverage" },
  { id: "object.member.ownedRows.no_cascade", category: "object_member", label: "Owned rows (no cascade)", parentKind: "object", fields: ["name", "of", "max", "cascade"], exampleFixture: "full_coverage" },
  { id: "object.member.unique", category: "object_member", label: "Unique key", parentKind: "object", fields: ["fields"], exampleFixture: "full_coverage" },
  { id: "object.member.lifecycle", category: "object_member", label: "Lifecycle states", parentKind: "object", fields: ["initial", "states", "immutable", "transitions"], exampleFixture: "full_coverage" },
  { id: "object.member.lifecycle.immutable", category: "object_member", label: "Lifecycle immutable states", parentKind: "lifecycle", fields: ["immutable"], exampleFixture: "full_coverage" },
  { id: "object.member.ledger.non_negative", category: "object_member", label: "Non-negative ledger", parentKind: "object", fields: ["id", "property", "unit", "negative"], exampleFixture: "full_coverage" },
  { id: "object.member.ledger.negative_allowed", category: "object_member", label: "Negative-allowed ledger", parentKind: "object", fields: ["id", "property", "unit", "negative"], exampleFixture: "full_coverage" },
  { id: "object.member.noOverlap.ungrouped", category: "object_member", label: "No-overlap constraint", parentKind: "object", fields: ["id", "start", "end"], exampleFixture: "full_coverage" },
  { id: "object.member.noOverlap.grouped", category: "object_member", label: "Grouped no-overlap constraint", parentKind: "object", fields: ["id", "start", "end", "groupBy"], exampleFixture: "full_coverage" },
  { id: "object.member.law.unconditional", category: "object_member", label: "Object law", parentKind: "object", fields: ["name", "alias", "body"], exampleFixture: "full_coverage" },
  { id: "object.member.law.conditional", category: "object_member", label: "Conditional object law", parentKind: "object", fields: ["name", "alias", "condition", "body"], exampleFixture: "full_coverage" },

  { id: "property.modifier.nonBlank", category: "property_modifier", label: "Non-blank text constraint", parentKind: "property", fields: ["nonBlank"], exampleFixture: "full_coverage" },
  { id: "property.modifier.createOnly", category: "property_modifier", label: "Create-only property", parentKind: "property", fields: ["createOnly"], exampleFixture: "full_coverage" },
  { id: "property.modifier.restricted", category: "property_modifier", label: "Restricted markings", parentKind: "property", fields: ["markings"], exampleFixture: "full_coverage" },
  { id: "property.modifier.protectedBy", category: "property_modifier", label: "Protected by marking", parentKind: "property", fields: ["protectedBy"], exampleFixture: "full_coverage" },

  { id: "type.bool", category: "type_variant", label: "Bool", fields: [], exampleFixture: "full_coverage" },
  { id: "type.date", category: "type_variant", label: "Date", fields: [], exampleFixture: "full_coverage" },
  { id: "type.instant", category: "type_variant", label: "Instant", fields: [], exampleFixture: "full_coverage" },
  { id: "type.text", category: "type_variant", label: "Bounded Text", fields: ["maxBytes", "nonBlank"], exampleFixture: "full_coverage" },
  { id: "type.int", category: "type_variant", label: "Bounded Integer", fields: ["lo", "hi"], exampleFixture: "full_coverage" },
  { id: "type.namedInt", category: "type_variant", label: "Named Integer", fields: ["sign"], exampleFixture: "full_coverage" },
  { id: "type.decimal", category: "type_variant", label: "Bounded Decimal", fields: ["scale", "lo", "hi", "unit", "currencySource", "additivity"], exampleFixture: "full_coverage" },
  { id: "type.namedDecimal.decimal", category: "type_variant", label: "Named Decimal(scale)", fields: ["sign", "scale", "currencySource", "additivity"], exampleFixture: "full_coverage" },
  { id: "type.namedDecimal.money", category: "type_variant", label: "Named Money", fields: ["sign", "currencySource", "additivity"], exampleFixture: "full_coverage" },
  { id: "type.enum", category: "type_variant", label: "Enum", fields: ["values"], exampleFixture: "full_coverage" },
  { id: "type.option", category: "type_variant", label: "Optional (?)", fields: ["inner"], exampleFixture: "full_coverage" },
  { id: "type.propRef", category: "type_variant", label: "Property Type Reference", fields: ["object", "property"], exampleFixture: "full_coverage" },
  { id: "type.through", category: "type_variant", label: "Virtual read-through property", fields: ["hops", "property"], exampleFixture: "full_coverage" },
  { id: "type.snapshot", category: "type_variant", label: "Create-time snapshot property", fields: ["hops", "property"], exampleFixture: "full_coverage" },
  { id: "type.derivedCount", category: "type_variant", label: "Derived count aggregate", fields: ["from", "via", "hi", "where"], exampleFixture: "full_coverage" },
  { id: "type.derivedSum", category: "type_variant", label: "Derived sum aggregate", fields: ["from", "field", "via", "sumType", "where", "negateWhen"], exampleFixture: "full_coverage" },

  { id: "numeric.sign.any", category: "numeric_sign", label: "Signed numeric", fields: ["sign"], exampleFixture: "full_coverage" },
  { id: "numeric.sign.non_negative", category: "numeric_sign", label: "NonNegative numeric", fields: ["sign"], exampleFixture: "full_coverage" },
  { id: "numeric.sign.positive", category: "numeric_sign", label: "Positive numeric", fields: ["sign"], exampleFixture: "full_coverage" },

  { id: "decimal.additivity.additive", category: "additivity", label: "Additive measure", fields: ["additivity"], exampleFixture: "full_coverage" },
  { id: "decimal.additivity.semi_additive", category: "additivity", label: "Semi-additive measure", fields: ["additivity"], exampleFixture: "full_coverage" },
  { id: "decimal.additivity.non_additive", category: "additivity", label: "Non-additive measure", fields: ["additivity"], exampleFixture: "full_coverage" },
  { id: "decimal.currencySource", category: "unit_variant", label: "Currency source link", fields: ["currencySource"], exampleFixture: "full_coverage" },
  { id: "decimal.unit.simple", category: "unit_variant", label: "Simple unit", fields: ["name"], exampleFixture: "full_coverage" },
  { id: "decimal.unit.qualified", category: "unit_variant", label: "Qualified unit (system.code)", fields: ["system", "code"], exampleFixture: "full_coverage" },

  { id: "link.cardinality.one", category: "link_cardinality", label: "Required 1:1 link", fields: ["cardinality"], exampleFixture: "full_coverage" },
  { id: "link.cardinality.optional", category: "link_cardinality", label: "Optional link", fields: ["cardinality"], exampleFixture: "full_coverage" },
  { id: "link.cardinality.many", category: "link_cardinality", label: "Many (0..N) link", fields: ["cardinality"], exampleFixture: "full_coverage" },
  { id: "link.cardinality.oneOrMore", category: "link_cardinality", label: "One-or-more (1..N) link", fields: ["cardinality"], exampleFixture: "full_coverage" },

  { id: "action.binding.pins", category: "binding_mode", label: "Pin existing object", parentKind: "action", fields: ["name", "objectType"], exampleFixture: "full_coverage" },
  { id: "action.binding.creates", category: "binding_mode", label: "Create new object", parentKind: "action", fields: ["name", "objectType"], exampleFixture: "full_coverage" },
  { id: "action.binding.consumes", category: "binding_mode", label: "Consume affine/linear object", parentKind: "action", fields: ["name", "objectType"], exampleFixture: "full_coverage" },
  { id: "action.clause.access", category: "action_clause", label: "Action access override", parentKind: "action", fields: ["access"], exampleFixture: "full_coverage" },
  { id: "action.clause.confidential", category: "action_clause", label: "Confidential outcome markings", parentKind: "action", fields: ["confidentialOutcome"], exampleFixture: "full_coverage" },
  { id: "action.clause.reverses", category: "action_clause", label: "Algebraic reversal clause", parentKind: "action", fields: ["target", "produced"], exampleFixture: "full_coverage" },
  { id: "action.clause.ownedRows", category: "action_clause", label: "Owned rows input binding", parentKind: "action", fields: ["binding", "collection", "inputKey"], exampleFixture: "full_coverage" },
  { id: "action.clause.input", category: "action_clause", label: "Typed action input", parentKind: "action", fields: ["name", "ty"], exampleFixture: "full_coverage" },
  { id: "action.clause.guard", category: "action_clause", label: "Require guard -> refusal", parentKind: "action", fields: ["condition", "refusal"], exampleFixture: "full_coverage" },
  { id: "action.clause.write", category: "action_clause", label: "Field assignment", parentKind: "action", fields: ["binding", "property", "value"], exampleFixture: "full_coverage" },
  { id: "action.clause.transfer", category: "action_clause", label: "Ledger transfer", parentKind: "action", fields: ["ledger", "from", "to", "amount"], exampleFixture: "full_coverage" },
  { id: "action.clause.timer", category: "action_clause", label: "Scheduled timer", parentKind: "action", fields: ["id", "after", "action"], exampleFixture: "full_coverage" },
  { id: "action.clause.command", category: "action_clause", label: "Connector perform command", parentKind: "action", fields: ["connector", "operation", "doctype", "fields"], exampleFixture: "full_coverage" },
  { id: "action.clause.acceptReceipt", category: "action_clause", label: "Accept external receipt", parentKind: "action", fields: ["referenceField", "manifestDigest", "digestProperty", "resultBindings"], exampleFixture: "full_coverage" },

  { id: "view.clause.access", category: "view_clause", label: "View access policy", parentKind: "view", fields: ["access"], exampleFixture: "full_coverage" },
  { id: "view.clause.only", category: "view_clause", label: "View filter (|> only)", parentKind: "view", fields: ["only"], exampleFixture: "full_coverage" },
  { id: "view.clause.groupBy", category: "view_clause", label: "View grouping (|> group by)", parentKind: "view", fields: ["groupBy"], exampleFixture: "full_coverage" },
  { id: "view.clause.show.field", category: "view_clause", label: "Projected field column", parentKind: "view", fields: ["alias", "name"], exampleFixture: "full_coverage" },
  { id: "view.agg.count", category: "view_aggregate", label: "count() aggregate", parentKind: "view", fields: ["alias"], exampleFixture: "full_coverage" },
  { id: "view.agg.sum", category: "view_aggregate", label: "sum(field) aggregate", parentKind: "view", fields: ["alias", "field"], exampleFixture: "full_coverage" },
  { id: "view.agg.min", category: "view_aggregate", label: "min(field) aggregate", parentKind: "view", fields: ["alias", "field"], exampleFixture: "full_coverage" },
  { id: "view.agg.max", category: "view_aggregate", label: "max(field) aggregate", parentKind: "view", fields: ["alias", "field"], exampleFixture: "full_coverage" },
  { id: "view.sort.asc", category: "sort_direction", label: "Ascending sort", parentKind: "view", fields: ["column", "direction"], exampleFixture: "full_coverage" },
  { id: "view.sort.desc", category: "sort_direction", label: "Descending sort", parentKind: "view", fields: ["column", "direction"], exampleFixture: "full_coverage" },
  { id: "view.clause.limit", category: "view_clause", label: "Row limit & max", parentKind: "view", fields: ["limitDefault", "limitMax"], exampleFixture: "full_coverage" },

  { id: "goal.clause.constraints", category: "goal_clause", label: "Goal constraint laws", parentKind: "goal", fields: ["constraints"], exampleFixture: "full_coverage" },
  { id: "goal.direction.min", category: "goal_direction", label: "Minimize objective", parentKind: "goal", fields: ["name", "view", "column", "unit", "per", "weight", "minWeight", "maxWeight"], exampleFixture: "full_coverage" },
  { id: "goal.direction.max", category: "goal_direction", label: "Maximize objective", parentKind: "goal", fields: ["name", "view", "column", "unit", "per", "weight", "minWeight", "maxWeight"], exampleFixture: "full_coverage" },

  { id: "permissions.run.all", category: "permission_clause", label: "Wildcard run grant", parentKind: "permissions", fields: ["role", "runAll"], exampleFixture: "full_coverage" },
  { id: "permissions.run.named", category: "permission_clause", label: "Scoped action run grant", parentKind: "permissions", fields: ["role", "run"], exampleFixture: "full_coverage" },
  { id: "permissions.reveal", category: "permission_clause", label: "Marking reveal grant", parentKind: "permissions", fields: ["role", "reveal"], exampleFixture: "full_coverage" },
  { id: "permissions.declassify", category: "permission_clause", label: "Marking declassify grant", parentKind: "permissions", fields: ["role", "declassify"], exampleFixture: "full_coverage" },

  { id: "labels.layer.base", category: "label_layer", label: "Base labels layer", parentKind: "labels", fields: ["layer"], exampleFixture: "full_coverage" },
  { id: "labels.layer.industry", category: "label_layer", label: "Industry labels layer", parentKind: "labels", fields: ["layer"], exampleFixture: "full_coverage" },
  { id: "labels.layer.tenant", category: "label_layer", label: "Tenant labels layer", parentKind: "labels", fields: ["layer"], exampleFixture: "full_coverage" },
  { id: "labels.target.objectType", category: "label_target", label: "Object type label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.property", category: "label_target", label: "Property label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.enumValue", category: "label_target", label: "Enum value label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.action", category: "label_target", label: "Action label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.rule", category: "label_target", label: "Rule label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.law", category: "label_target", label: "Law label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.page", category: "label_target", label: "Page label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.uiString", category: "label_target", label: "UI string label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },
  { id: "labels.target.refusal", category: "label_target", label: "Refusal label", parentKind: "labels", fields: ["target", "translations"], exampleFixture: "full_coverage" },

  { id: "expr.bool", category: "expr_variant", label: "Boolean literal", fields: ["value"], exampleFixture: "full_coverage" },
  { id: "expr.none", category: "expr_variant", label: "None literal", fields: [], exampleFixture: "full_coverage" },
  { id: "expr.int", category: "expr_variant", label: "Integer literal", fields: ["value"], exampleFixture: "full_coverage" },
  { id: "expr.decimal", category: "expr_variant", label: "Decimal literal", fields: ["value"], exampleFixture: "full_coverage" },
  { id: "expr.string", category: "expr_variant", label: "String literal", fields: ["value"], exampleFixture: "full_coverage" },
  { id: "expr.ident", category: "expr_variant", label: "Identifier reference", fields: ["name"], exampleFixture: "full_coverage" },
  { id: "expr.field", category: "expr_variant", label: "Field path access", fields: ["object", "property"], exampleFixture: "full_coverage" },
  { id: "expr.unary.not", category: "unary_op", label: "Logical not", fields: ["arg"], exampleFixture: "full_coverage" },
  { id: "expr.unary.neg", category: "unary_op", label: "Numeric negation", fields: ["arg"], exampleFixture: "full_coverage" },
  { id: "expr.binary.and", category: "binary_op", label: "Logical and", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.or", category: "binary_op", label: "Logical or", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.==", category: "binary_op", label: "Equality (==)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.!=", category: "binary_op", label: "Inequality (!=)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.<", category: "binary_op", label: "Less than (<)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.<=", category: "binary_op", label: "Less or equal (<=)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.>", category: "binary_op", label: "Greater than (>)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.>=", category: "binary_op", label: "Greater or equal (>=)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.+", category: "binary_op", label: "Addition (+)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.-", category: "binary_op", label: "Subtraction (-)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.binary.*", category: "binary_op", label: "Multiplication (*)", fields: ["left", "right"], exampleFixture: "full_coverage" },
  { id: "expr.isVariant.positive", category: "expr_variant", label: "Variant match (is)", fields: ["target", "variant"], exampleFixture: "full_coverage" },
  { id: "expr.isVariant.negated", category: "expr_variant", label: "Negated variant match (is not)", fields: ["target", "variant"], exampleFixture: "full_coverage" },
  { id: "expr.isPresent.present", category: "expr_variant", label: "Presence check (is present)", fields: ["target"], exampleFixture: "full_coverage" },
  { id: "expr.isPresent.absent", category: "expr_variant", label: "Absence check (is absent)", fields: ["target"], exampleFixture: "full_coverage" },
  { id: "expr.declassify", category: "expr_variant", label: "Explicit declassify", fields: ["value", "marking", "reason"], exampleFixture: "full_coverage" },
  { id: "expr.call.len", category: "builtin_call", label: "len(x)", fields: ["args"], exampleFixture: "full_coverage" },
  { id: "expr.call.trim", category: "builtin_call", label: "trim(x)", fields: ["args"], exampleFixture: "full_coverage" },
  { id: "expr.call.abs", category: "builtin_call", label: "abs(x)", fields: ["args"], exampleFixture: "full_coverage" },
  { id: "expr.call.min", category: "builtin_call", label: "min(a, b)", fields: ["args"], exampleFixture: "full_coverage" },
  { id: "expr.call.max", category: "builtin_call", label: "max(a, b)", fields: ["args"], exampleFixture: "full_coverage" },
  { id: "expr.call.round", category: "builtin_call", label: "round(x)", fields: ["args"], exampleFixture: "full_coverage" },
  { id: "expr.call.intervals_overlap", category: "builtin_call", label: "intervals_overlap(aStart, aEnd, bStart, bEnd)", fields: ["args"], exampleFixture: "full_coverage" },
]

function walkType(ty: TypeNode, hit: Set<string>): void {
  switch (ty.kind) {
    case "bool":
    case "date":
    case "instant":
    case "int":
    case "enum":
    case "propRef":
    case "through":
    case "snapshot":
      hit.add(`type.${ty.kind}`)
      return
    case "text":
      hit.add("type.text")
      if (ty.nonBlank === true) {
        hit.add("property.modifier.nonBlank")
      }
      return
    case "derivedCount":
      hit.add("type.derivedCount")
      if (ty.where !== undefined) walkExpr(ty.where, hit)
      return
    case "derivedSum":
      hit.add("type.derivedSum")
      walkType(ty.sumType, hit)
      if (ty.where !== undefined) walkExpr(ty.where, hit)
      if (ty.negateWhen !== undefined) walkExpr(ty.negateWhen, hit)
      return
    case "namedInt":
      hit.add("type.namedInt")
      hit.add(`numeric.sign.${ty.sign}`)
      return
    case "decimal":
      hit.add("type.decimal")
      if (ty.unit !== undefined) {
        hit.add(`decimal.unit.${ty.unit.kind}`)
      }
      if (ty.currencySource !== undefined) {
        hit.add("decimal.currencySource")
      }
      if (ty.additivity !== undefined) {
        hit.add(`decimal.additivity.${ty.additivity}`)
      }
      return
    case "namedDecimal":
      hit.add(ty.isMoney ? "type.namedDecimal.money" : "type.namedDecimal.decimal")
      hit.add(`numeric.sign.${ty.sign}`)
      if (ty.currencySource !== undefined) {
        hit.add("decimal.currencySource")
      }
      if (ty.additivity !== undefined) {
        hit.add(`decimal.additivity.${ty.additivity}`)
      }
      return
    case "option":
      hit.add("type.option")
      walkType(ty.inner, hit)
      return
    case "link":
      hit.add(`link.cardinality.${ty.cardinality}`)
      return
  }
}

function walkExpr(expr: ExprNode, hit: Set<string>): void {
  switch (expr.kind) {
    case "bool":
    case "none":
    case "int":
    case "decimal":
    case "string":
    case "ident":
      hit.add(`expr.${expr.kind}`)
      return
    case "field":
      hit.add("expr.field")
      walkExpr(expr.object, hit)
      return
    case "unary":
      hit.add(`expr.unary.${expr.op}`)
      walkExpr(expr.arg, hit)
      return
    case "binary":
      hit.add(`expr.binary.${expr.op}`)
      walkExpr(expr.left, hit)
      walkExpr(expr.right, hit)
      return
    case "isVariant":
      hit.add(expr.negated ? "expr.isVariant.negated" : "expr.isVariant.positive")
      walkExpr(expr.target, hit)
      return
    case "isPresent":
      hit.add(expr.present ? "expr.isPresent.present" : "expr.isPresent.absent")
      walkExpr(expr.target, hit)
      return
    case "declassify":
      hit.add("expr.declassify")
      walkExpr(expr.value, hit)
      return
    case "call":
      hit.add(`expr.call.${expr.name}`)
      for (const a of expr.args) walkExpr(a, hit)
      return
  }
}

export function collectInventoryCoverage(file: NornFile): ReadonlySet<string> {
  const hit = new Set<string>()
  hit.add("decl.domain")
  for (const decl of file.declarations) {
    hit.add(`decl.${decl.kind}`)
    switch (decl.kind) {
      case "refusals":
        for (const e of decl.entries) {
          if (e.category !== undefined) {
            hit.add(`refusal.category.${e.category}`)
          }
        }
        break
      case "object":
        hit.add(`object.consumption.${decl.consumption}`)
        if (decl.immutable === true) hit.add("object.member.immutable")
        if (decl.reversible !== undefined) hit.add(`object.member.reversible.${decl.reversible.order}`)
        for (const p of decl.properties) {
          hit.add("object.member.property")
          walkType(p.ty, hit)
          if (p.createOnly === true) hit.add("property.modifier.createOnly")
          if (p.markings.length > 0) hit.add("property.modifier.restricted")
          if (p.protectedBy !== undefined) hit.add("property.modifier.protectedBy")
        }
        for (const l of decl.links) {
          hit.add("object.member.link")
          hit.add(`link.cardinality.${l.cardinality}`)
        }
        for (const o of decl.ownedRows) {
          hit.add(o.cascade ? "object.member.ownedRows.cascade" : "object.member.ownedRows.no_cascade")
        }
        if (decl.unique.length > 0) hit.add("object.member.unique")
        if (decl.lifecycle !== undefined) {
          hit.add("object.member.lifecycle")
          if (decl.lifecycle.immutable !== undefined && decl.lifecycle.immutable.length > 0) {
            hit.add("object.member.lifecycle.immutable")
          }
        }
        for (const led of decl.ledgers) {
          hit.add(led.negative ? "object.member.ledger.negative_allowed" : "object.member.ledger.non_negative")
        }
        for (const no of decl.noOverlaps) {
          hit.add(no.groupBy.length > 0 ? "object.member.noOverlap.grouped" : "object.member.noOverlap.ungrouped")
        }
        for (const law of decl.laws) {
          hit.add(law.condition !== undefined ? "object.member.law.conditional" : "object.member.law.unconditional")
          if (law.condition !== undefined) walkExpr(law.condition, hit)
          walkExpr(law.body, hit)
        }
        break
      case "action":
        if (decl.access !== undefined) hit.add("action.clause.access")
        if (decl.confidentialOutcome.length > 0) hit.add("action.clause.confidential")
        if (decl.reverses !== undefined) hit.add("action.clause.reverses")
        for (const b of decl.bindings) hit.add(`action.binding.${b.mode}`)
        if (decl.ownedRows.length > 0) hit.add("action.clause.ownedRows")
        for (const inp of decl.inputs) {
          hit.add("action.clause.input")
          walkType(inp.ty, hit)
        }
        for (const g of decl.requires) {
          hit.add("action.clause.guard")
          walkExpr(g.condition, hit)
        }
        for (const w of decl.sets) {
          hit.add("action.clause.write")
          walkExpr(w.value, hit)
        }
        for (const t of decl.transfers) {
          hit.add("action.clause.transfer")
          walkExpr(t.amount, hit)
        }
        if (decl.timers.length > 0) hit.add("action.clause.timer")
        if (decl.commands.length > 0) hit.add("action.clause.command")
        if (decl.acceptReceipt !== undefined) hit.add("action.clause.acceptReceipt")
        break
      case "view":
        if (decl.access !== undefined) hit.add("view.clause.access")
        if (decl.only !== undefined) {
          hit.add("view.clause.only")
          walkExpr(decl.only, hit)
        }
        if (decl.groupBy.length > 0) hit.add("view.clause.groupBy")
        for (const s of decl.show) {
          if (s.expr.kind === "field") {
            hit.add("view.clause.show.field")
          } else {
            hit.add(`view.agg.${s.expr.fn}`)
          }
        }
        for (const o of decl.sortBy) {
          hit.add(`view.sort.${o.direction}`)
        }
        if (decl.limitDefault !== undefined) hit.add("view.clause.limit")
        break
      case "goal":
        if (decl.constraints.length > 0) hit.add("goal.clause.constraints")
        for (const o of decl.objectives) {
          hit.add(`goal.direction.${o.direction}`)
        }
        break
      case "permissions":
        for (const r of decl.roles) {
          if (r.runAll === true) {
            hit.add("permissions.run.all")
          }
          if (r.run.length > 0) {
            hit.add("permissions.run.named")
          }
          if (r.reveal.length > 0) hit.add("permissions.reveal")
          if (r.declassify.length > 0) hit.add("permissions.declassify")
        }
        break
      case "labels":
        hit.add(`labels.layer.${decl.layer}`)
        for (const e of decl.entries) {
          hit.add(`labels.target.${e.targetKind}`)
        }
        break
    }
  }
  return hit
}

export function missingInventoryIds(files: readonly NornFile[]): readonly string[] {
  const covered = new Set<string>()
  for (const file of files) {
    for (const id of collectInventoryCoverage(file)) {
      covered.add(id)
    }
  }
  return CONSTRUCT_INVENTORY.map((item) => item.id).filter((id) => !covered.has(id))
}

export interface InventoryManifest {
  readonly version: string
  readonly ids: readonly string[]
  readonly items: readonly InventoryItem[]
}

export function exportInventoryManifest(): InventoryManifest {
  return {
    version: INVENTORY_VERSION,
    ids: CONSTRUCT_INVENTORY.map((item) => item.id),
    items: CONSTRUCT_INVENTORY,
  }
}
