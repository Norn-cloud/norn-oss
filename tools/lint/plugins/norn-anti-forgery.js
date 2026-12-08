/**
 * Norn anti-forgery rules for downstream app repos. Brands and proofs are author and agent
 * guardrails (Cedar and the Ring 0 kernel stay the runtime authority); these rules keep code from
 * minting them by cast, and keep hands off signed files under `generated/`.
 */
import { createHash } from "node:crypto"

const BRANDS = new Set([
  "ObjectId",
  "Currency",
  "ClaimHandle",
  "Proof",
  "Brand",
  "Decimal",
  "CalendarDate",
  "ActionHookState",
  "SubmitActionCmd",
])
const SIGNATURE = /@generated\b.*\bsha256:([0-9a-f]{64})/u

const isBrand = (name) => BRANDS.has(name) || name.endsWith("Proof") || name.endsWith("Witness")

const typeName = (node) => {
  if (!node) return undefined
  if (node.type === "Identifier") return node.name
  if (node.type === "TSQualifiedName") return node.right.name
  if (node.type === "MemberExpression" && !node.computed && node.property?.type === "Identifier") return node.property.name
  return undefined
}

const childNodes = (node) => {
  const out = []
  for (const [key, value] of Object.entries(node)) {
    if (key === "parent") continue
    for (const child of Array.isArray(value) ? value : [value]) {
      if (child !== null && typeof child === "object" && typeof child.type === "string") out.push(child)
    }
  }
  return out
}

function brandIn(root, aliases = new Set()) {
  const pending = Array.isArray(root) ? [...root] : [root]
  while (pending.length > 0) {
    const node = pending.pop()
    if (!node || typeof node !== "object") continue
    if (node.type === "TSTypeReference") {
      const name = typeName(node.typeName)
      if (name !== undefined && (isBrand(name) || aliases.has(name))) return name
    } else if (node.type === "TSExpressionWithTypeArguments" || node.type === "TSInterfaceHeritage") {
      const name = typeName(node.expression)
      if (name !== undefined && (isBrand(name) || aliases.has(name))) return name
    }
    for (const child of childNodes(node)) pending.push(child)
  }
  return undefined
}

/** Local names that denote a brand: renamed imports, and type aliases or interfaces carrying one (any scope). */
function collectAliases(program, aliases) {
  const declarations = []
  const pending = [program]
  while (pending.length > 0) {
    const node = pending.pop()
    if (node.type === "ImportDeclaration") {
      for (const specifier of node.specifiers) {
        if (specifier.type === "ImportSpecifier" && isBrand(typeName(specifier.imported) ?? "")) {
          aliases.add(specifier.local.name)
        }
      }
    } else if (node.type === "TSTypeAliasDeclaration" || node.type === "TSInterfaceDeclaration") {
      declarations.push(node)
    }
    for (const child of childNodes(node)) pending.push(child)
  }
  for (let size = -1; size !== aliases.size; ) {
    size = aliases.size
    for (const declaration of declarations) {
      const roots =
        declaration.type === "TSTypeAliasDeclaration"
          ? [declaration.typeAnnotation]
          : [...(declaration.extends ?? []), declaration.body]
      if (brandIn(roots, aliases) !== undefined) {
        aliases.add(declaration.id.name)
      }
    }
  }
}

const isUnknownDoubleCast = (node) => {
  let inner = node.expression
  while (inner?.type === "ParenthesizedExpression") inner = inner.expression
  return (
    (inner?.type === "TSAsExpression" || inner?.type === "TSTypeAssertion") &&
    inner.typeAnnotation?.type === "TSUnknownKeyword"
  )
}

const noBrandCast = {
  meta: { type: "problem", docs: { description: "Forbid casts that mint Norn brand or witness types" } },
  create(context) {
    const aliases = new Set()
    const check = (node) => {
      const name = brandIn(node.typeAnnotation, aliases)
      if (name !== undefined) {
        context.report({ node, message: `A cast cannot mint ${name}; brands and proofs come only from the Norn SDK calls that check them.` })
      } else if (isUnknownDoubleCast(node)) {
        context.report({ node, message: "Double casts via unknown bypass Norn brand and proof checks; obtain branded values from checked SDK calls." })
      }
    }
    return { Program: (program) => collectAliases(program, aliases), TSAsExpression: check, TSTypeAssertion: check }
  },
}

const noGeneratedEdits = {
  meta: { type: "problem", docs: { description: "Files under generated/ are regenerated, never edited" } },
  create(context) {
    const path = (context.filename ?? context.getFilename()).replaceAll("\\", "/")
    if (!path.split("/").includes("generated")) return {}
    return {
      Program(node) {
        const text = context.sourceCode.text
        const newline = text.indexOf("\n")
        const header = newline === -1 ? text : text.slice(0, newline)
        if (!header.includes("@generated")) {
          context.report({ node, message: "Files under generated/ start with an @generated header; regenerate this file instead of editing it." })
          return
        }
        const signature = SIGNATURE.exec(header)
        if (signature === null) {
          context.report({ node, message: "Files under generated/ require a sha256 signature in the @generated header; regenerate this file instead of editing it." })
          return
        }
        const body = newline === -1 ? "" : text.slice(newline + 1)
        const actual = createHash("sha256").update(body).digest("hex")
        if (actual !== signature[1]) {
          context.report({ node, message: "This generated file no longer matches its sha256 signature; regenerate it instead of editing it." })
        }
      },
    }
  },
}

export default {
  meta: { name: "norn-anti-forgery" },
  rules: { "no-brand-cast": noBrandCast, "no-generated-edits": noGeneratedEdits },
}
