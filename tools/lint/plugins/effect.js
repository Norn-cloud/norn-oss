import { relative } from "node:path"
import { limitsFor } from "../../../crates/norn-skeleton-guard/effect-exceptions.ts"

const property = node => node.computed ? node.property.value : node.property.name
const globalName = node => node.type === "Identifier" ? node.name :
  node.type === "MemberExpression" && node.object.name === "globalThis" ? property(node) : undefined

function create(context) {
  const path = relative(context.cwd, context.filename)
  const remaining = { ...limitsFor(path) }
  function check(node, rule) {
    if (remaining[rule] > 0) remaining[rule]--
    else context.report({ node, message: `Use Effect instead of ${rule} (${path})` })
  }
  const checkFunction = node => { if (node.async) check(node, "async") }
  return {
    FunctionDeclaration: checkFunction,
    FunctionExpression: checkFunction,
    ArrowFunctionExpression: checkFunction,
    ThrowStatement(node) { check(node, "throw") },
    TryStatement(node) { check(node, "try") },
    NewExpression(node) { if (globalName(node.callee) === "Promise") check(node, "promise") },
    MemberExpression(node) {
      const name = globalName(node.object)
      if (name === "console") check(node, "console")
      if (name === "process" && property(node) === "env") check(node, "environment")
      if (name === "Promise" && property(node) === "withResolvers") check(node, "promise")
    },
    VariableDeclarator(node) {
      if (node.id.type === "ObjectPattern" && node.init && globalName(node.init) === "process" &&
        node.id.properties.some(item => item.key?.name === "env" || item.key?.value === "env")) check(node, "environment")
    },
    "Program:exit"(node) {
      for (const [rule, count] of Object.entries(remaining)) {
        if (count > 0) context.report({ node, message: `Remove ${count} unused ${rule} exceptions for ${path}` })
      }
    },
  }
}

export default {
  meta: { name: "norn-effect" },
  rules: { boundaries: { meta: { type: "problem", schema: [] }, create } },
}
