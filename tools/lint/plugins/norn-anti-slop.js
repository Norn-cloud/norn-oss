/**
 * Norn anti-slop rules: patterns coding agents emit that hide failures or bypass Norn's typed
 * authoring. Swallowed errors, optional fields smuggled through `...(cond ? x : {})`, and
 * hand-rolled `{ en, ar }` maps that belong in a `Norn.labels` catalog or a builder's `label`.
 */

const LANGUAGES = new Set([
  "en", "ar", "fr", "de", "es", "it", "pt", "ru", "zh", "ja", "ko", "tr", "nl", "sv", "da", "fi", "nb", "pl",
  "cs", "el", "he", "fa", "ur", "hi", "bn", "th", "vi", "ms", "uk", "ro", "hu", "sw", "ta", "te",
])
const REGIONAL = /^([a-z]{2,3})[-_](?:[A-Z][a-z]{3}|[A-Z]{2}|\d{3})(?:[-_][A-Z]{2})?$/u
const LOCALE_VALUED = new Set(["label", "localizedDescription", "description", "byLocale", "aliases", "plural"])
const MEMBER_LABELS = new Set(["propertyLabels", "properties"])
const VALUE_LABELS = new Set(["valueLabels", "values"])
const DOMAIN_BUILDERS = new Set(["type", "extendType", "interfaceType", "action", "upsertAction", "transitionAction", "access", "view", "link"])
const WRAPPERS = new Set(["ParenthesizedExpression", "TSAsExpression", "TSSatisfiesExpression", "TSTypeAssertion"])

const unwrap = (node) => {
  let inner = node
  while (WRAPPERS.has(inner?.type)) {
    inner = inner.expression
  }
  return inner
}

const isEmptyLiteral = (node) => {
  const inner = unwrap(node)
  return (inner?.type === "ObjectExpression" && inner.properties.length === 0) || (inner?.type === "ArrayExpression" && inner.elements.length === 0)
}

const keyName = (property) => {
  if (property.type !== "Property" || property.computed) return undefined
  if (property.key.type === "Identifier") return property.key.name
  if (property.key.type === "Literal" && typeof property.key.value === "string") return property.key.value
  return undefined
}

const isLocaleTag = (key) => {
  if (key === undefined) return false
  if (LANGUAGES.has(key)) return true
  const regional = REGIONAL.exec(key)
  return regional !== null && LANGUAGES.has(regional[1])
}

const isNornDomain = (init) => {
  const call = unwrap(init)
  if (call?.type !== "CallExpression") return false
  const callee = unwrap(call.callee)
  return callee?.type === "MemberExpression" && !callee.computed && unwrap(callee.object)?.name === "Norn" && callee.property.name === "domain"
}

const moduleDomains = (program) => {
  const names = new Set()
  for (const statement of program.body) {
    const declaration = statement.type === "ExportNamedDeclaration" ? statement.declaration : statement
    if (declaration?.type !== "VariableDeclaration" || declaration.kind !== "const") continue
    for (const declarator of declaration.declarations) {
      if (declarator.id.type === "Identifier" && isNornDomain(declarator.init)) names.add(declarator.id.name)
    }
  }
  return names
}

const isNornBuilderCall = (call, domains) => {
  const callee = unwrap(call.callee)
  if (callee?.type !== "MemberExpression" || callee.computed) return false
  const owner = unwrap(callee.object)
  if (owner?.type !== "Identifier") return false
  if (owner.name === "Norn" || owner.name === "LB") return true
  return domains.has(owner.name) && DOMAIN_BUILDERS.has(callee.property.name)
}

const isLabelPath = (keys) =>
  LOCALE_VALUED.has(keys[0]) || MEMBER_LABELS.has(keys[1]) || VALUE_LABELS.has(keys[2])

const isLocaleTextType = (annotation) => {
  const reference = annotation?.type === "TSTypeAnnotation" ? annotation.typeAnnotation : annotation
  if (reference?.type !== "TSTypeReference") return false
  const name = reference.typeName
  return (name.type === "Identifier" ? name.name : name.right?.name) === "LocaleText"
}

const isModuleConst = (declarator) => {
  const declaration = declarator.parent
  const owner = declaration?.parent
  return declaration?.kind === "const" && (owner?.type === "Program" || (owner?.type === "ExportNamedDeclaration" && owner.parent?.type === "Program"))
}

const isDeclaredLabel = (node, domains) => {
  const keys = []
  let child = node
  let typed = false
  for (let parent = node.parent; parent; child = parent, parent = parent.parent) {
    if (WRAPPERS.has(parent.type)) {
      typed ||= parent.type === "TSSatisfiesExpression" && isLocaleTextType(parent.typeAnnotation)
      continue
    }
    if (parent.type === "Property" && parent.value === child) {
      keys.push(keyName(parent))
      continue
    }
    if (parent.type === "ObjectExpression" || parent.type === "ArrayExpression") continue
    if (parent.type === "CallExpression" && parent.arguments.includes(child)) return isLabelPath(keys) && isNornBuilderCall(parent, domains)
    if (parent.type === "VariableDeclarator" && parent.init === child) {
      return keys.length === 0 && (typed || isLocaleTextType(parent.id.typeAnnotation)) && isModuleConst(parent)
    }
    return false
  }
  return false
}

const noEmptyCatch = {
  meta: { type: "problem", docs: { description: "Forbid catch blocks that swallow the error without a word" } },
  create(context) {
    return {
      CatchClause(node) {
        const silent = node.body.body.every((statement) => statement.type === "EmptyStatement")
        if (silent && context.sourceCode.getCommentsInside(node.body).length === 0) {
          context.report({ node, message: "An empty catch swallows the failure silently; handle it, rethrow it, return a typed refusal, or state why dropping it is safe." })
        }
      },
    }
  },
}

const noConditionalEmptySpread = {
  meta: { type: "suggestion", docs: { description: "Forbid spreading a conditional whose other branch is an empty literal" } },
  create(context) {
    return {
      SpreadElement(node) {
        const argument = unwrap(node.argument)
        if (argument?.type === "ConditionalExpression" && (isEmptyLiteral(argument.consequent) || isEmptyLiteral(argument.alternate))) {
          context.report({ node, message: "A conditional empty spread hides an optional field; pass the optional value to the Norn builder or model it with Schema.optional." })
        }
      },
    }
  },
}

const noLocaleMap = {
  meta: { type: "suggestion", docs: { description: "Forbid locale maps outside the label fields of a Norn builder call or a module-level LocaleText constant" } },
  create(context) {
    let domains = new Set()
    return {
      Program(node) {
        domains = moduleDomains(node)
      },
      ObjectExpression(node) {
        if (node.properties.length < 2 || !node.properties.every((property) => isLocaleTag(keyName(property)))) return
        if (isDeclaredLabel(node, domains)) return
        context.report({ node, message: "Locale maps belong in the label fields of a Norn builder call or a Norn.labels catalog, where the checker enforces requiredLocales and review; share one as a module-level const typed Norn.LocaleText." })
      },
    }
  },
}

export default {
  meta: { name: "norn-anti-slop" },
  rules: {
    "no-empty-catch": noEmptyCatch,
    "no-conditional-empty-spread": noConditionalEmptySpread,
    "no-locale-map": noLocaleMap,
  },
}
