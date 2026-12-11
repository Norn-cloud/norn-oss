/**
 * Oxlint anti-forgery and anti-slop preset for apps built on `@norn/authoring/v2`: run
 * `oxlint --config node_modules/@norn/lint/norn-v2-preset.js`, or spread it into an app config.
 */
import { fileURLToPath } from "node:url"

export default {
  jsPlugins: [
    fileURLToPath(new URL("./plugins/norn-anti-forgery.js", import.meta.url)),
    fileURLToPath(new URL("./plugins/norn-anti-slop.js", import.meta.url)),
  ],
  rules: {
    "no-eval": "error",
    "no-new-func": "error",
    "typescript/no-explicit-any": "error",
    "typescript/ban-ts-comment": ["error", { "ts-ignore": true, "ts-nocheck": true, "ts-expect-error": true }],
    "norn-anti-forgery/no-brand-cast": "error",
    "norn-anti-forgery/no-generated-edits": "error",
    "norn-anti-slop/no-empty-catch": "error",
    "norn-anti-slop/no-conditional-empty-spread": "error",
    "norn-anti-slop/no-locale-map": "error",
  },
}
