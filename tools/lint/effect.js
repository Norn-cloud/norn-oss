import { fileURLToPath } from "node:url"

export default {
  categories: { correctness: "off" },
  jsPlugins: [fileURLToPath(new URL("./plugins/effect.js", import.meta.url))],
  rules: { "norn-effect/boundaries": "error" },
}
