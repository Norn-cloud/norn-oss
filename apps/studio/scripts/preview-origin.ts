export const usualPreview = "http://127.0.0.1:8765"

export function previewOrigin(port = process.env.EXACT_PREVIEW_PORT) {
  if (port === undefined) return usualPreview
  if (!/^[1-9]\d{3,4}$/.test(port) || Number(port) > 65535) throw Error("EXACT_PREVIEW_PORT must be a port from 1000 to 65535")
  return "http://127.0.0.1:" + port
}

export function freePort(from = 20000, to = 32000) {
  for (let tries = 0; tries < 50; tries++) {
    const port = from + Math.floor(Math.random() * (to - from))
    try {
      Bun.serve({ hostname: "127.0.0.1", port, fetch: () => new Response() }).stop(true)
      return port
    } catch (error) {
      if ((error as { code?: string }).code !== "EADDRINUSE") throw error
    }
  }
  throw Error("No free port for the preview")
}

if (import.meta.main) console.log(freePort())
