import tailwindcss from "@tailwindcss/vite"
import { defineConfig } from "vite"

export default defineConfig({
  plugins: [tailwindcss()],
  resolve: { dedupe: ["effect", "@effect/ui", "@effect/ui-kit"] },
  server: { fs: { allow: ["../.."] } },
})
