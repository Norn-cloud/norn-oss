/**
 * Norn anti-slop rules: patterns coding agents emit that hide failures or bypass Norn's typed
 * authoring. Swallowed errors, optional fields smuggled through `...(cond ? x : {})`, and
 * hand-rolled `{ en, ar }` maps that belong in a `Norn.labels` catalog or a builder's `label`.
 */

const LANGUAGES = new Set([
  "en", "ar", "fr", "de", "es", "it", "pt", "ru", "zh", "ja", "ko", "tr", "nl", "sv", "da", "fi", "nb", "pl",
  "cs", "el", "he", "fa", "ur", "hi", "bn", "th", "vi", "ms", "uk", "ro", "hu", "sw", "ta", "te",
])
const REGIONAL = /^[a-z]{2,3}[-_](?:[A-Z][a-z]{3}|[A-Z]{2}|\d{3})(?:[-_][A-Z]{2})?$/u
const LABEL_CALLEES = new Set(["lexicon", "labels", "catalog"])

const unwrap = (node) => {
  let inner = node
  while (inner?.type === "ParenthesizedExpression" || inner?.type === "TSAsExpression" || inner?.type === "TSSatisfiesExpression") {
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

const isLocaleTag = (key) => key !== undefined && (LANGUAGES.has(key) || REGIONAL.test(key))

const isNornBuilderCall = (node) => {
  if (node.type !== "CallExpression") return false
  const callee = unwrap(node.callee)
  if (callee?.type === "Identifier") return LABEL_CALLEES.has(callee.name)
  if (callee?.type !== "MemberExpression" || callee.computed) return false
  const owner = unwrap(callee.object)
  return owner?.type === "Identifier" && owner.name === "Norn"
}

const insideNornBuilder = (node) => {
  for (let parent = node.parent; parent; parent = parent.parent) {
    if (isNornBuilderCall(parent)) return true
  }
  return false
}

const noEmptyCatch = {
  meta: { type: "problem", docs: { description: "Forbid catch blocks that swallow the error without a word" } },
  create(context) {
    return {
      CatchClause(node) {
        if (node.body.body.length === 0 && context.sourceCode.getText(node.body).slice(1, -1).trim() === "") {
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
  meta: { type: "suggestion", docs: { description: "Forbid hand-rolled locale maps outside Norn label builders" } },
  create(context) {
    return {
      ObjectExpression(node) {
        if (node.properties.length < 2 || !node.properties.every((property) => isLocaleTag(keyName(property)))) return
        if (insideNornBuilder(node)) return
        context.report({ node, message: "Locale maps belong in a Norn.labels catalog or a Norn builder's label fields, where the checker enforces requiredLocales and review." })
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
