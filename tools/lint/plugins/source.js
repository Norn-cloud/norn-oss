import { derivedComments } from "./hints.js"

const noComments = {
  meta: { type: "problem", docs: { description: "Keep source free of comments" } },
  create(context) {
    return {
      Program() {
        const path = context.filename.replaceAll("\\", "/")
        const allowed = derivedComments(path, context.sourceCode.text)
        for (const comment of context.sourceCode.getAllComments()) {
          if (allowed.get(comment.range[0]) === context.sourceCode.getText(comment)) continue
          const { type, value, loc } = comment
          if (type === "Shebang" || type === "Hashbang") continue
          if (path.endsWith("/tools/lint/corpus/reject.ts") && /^ (?:oxlint-disable-next-line |@ts-)/u.test(value)) continue
          if (path.endsWith("/tools/lint/corpus/accept.ts") && value === " Closing the handle twice is harmless; the first close already released it.") continue
          if (path.endsWith("/tests/fixtures/v2/invalid/forgery.ts") && value === " @ts-expect-error forged on purpose") continue
          if (path.endsWith("/tests/fixtures/i18n/messages.tsx") && /^ <T ns="(?:comment|block)">/u.test(value)) continue
          context.report({ loc, message: "Remove handwritten commentary or regenerate contract hints with bun tools/lint/api.mjs --write." })
        }
      },
    }
  },
}

export default {
  meta: { name: "source" },
  rules: { "no-comments": noComments },
}
