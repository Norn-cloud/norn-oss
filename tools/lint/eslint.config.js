import parser from "@typescript-eslint/parser"
import noUnsanitized from "eslint-plugin-no-unsanitized"
import regexp from "eslint-plugin-regexp"

const sources = [
  "tools/norn-ts/src/**/*.{ts,tsx}",
  "packages/norn-sdk/src/**/*.{ts,tsx}",
  "packages/norn-react/src/**/*.{ts,tsx}",
]

export default [
  {
    ignores: ["**/node_modules/**", "**/dist/**", "packages/norn-sdk/src/generated/**"],
  },
  {
    files: sources,
    languageOptions: {
      parser,
      parserOptions: { ecmaFeatures: { jsx: true } },
    },
    linterOptions: { reportUnusedDisableDirectives: "error" },
    plugins: { "no-unsanitized": noUnsanitized, regexp },
    rules: {
      ...noUnsanitized.configs.recommended.rules,
      ...regexp.configs.recommended.rules,
    },
  },
]
