import { join, resolve } from "node:path"
import { cell } from "./cell.ts"
import { configuredGateway } from "./adapter/gateway.ts"
import { journey } from "./journey.ts"

const host = "127.0.0.1:8793"
const origin = "http://" + host
const downloads: Record<string, string> = {
  "application/pdf": "expense-receipt.pdf",
  "audio/wav": "voice-note.wav",
  "video/mp4": "screen-recording.mp4",
  "image/png": "payment-image.png",
}
const web = resolve(Bun.argv[2] ?? "")
if (!(await Bun.file(join(web, "index.html")).exists())) throw Error("Supply the compiled Exact web directory.")
const live = Bun.argv[3] === "--live"
await cell(async (...args) => {
  const app = await journey(args, live ? configuredGateway() : undefined)
  const headers = {
    "cache-control": "no-store",
    "x-content-type-options": "nosniff",
    "x-frame-options": "DENY",
    "referrer-policy": "no-referrer",
  }
  const error = (status: number) => Response.json({ error: "Unavailable" }, { headers, status })
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 8793,
    maxRequestBodySize: 8192,
    idleTimeout: 45,
    async fetch(req) {
      const url = new URL(req.url)
      if (req.headers.get("host") !== host || url.origin !== origin) return error(403)
      if (req.method === "GET") {
        const source = /^\/source\/([a-f0-9-]+)\/(pdf|image|audio|video)(\/page)?$/.exec(url.pathname)
        if (source) {
          if (req.headers.get("sec-fetch-site") !== "same-origin") return error(403)
          try {
            const file = await app.original(source[1]!, source[2]!, Boolean(source[3]))
            return new Response(new Uint8Array(file.data), {
              headers: {
                ...headers,
                "content-type": file.type,
                "cross-origin-resource-policy": "same-origin",
                ...(!source[3] && downloads[file.type]
                  ? { "content-disposition": `inline; filename="${downloads[file.type]}"` }
                  : {}),
              },
            })
          } catch {
            return error(404)
          }
        }
        const path = url.pathname === "/" ? "index.html" : url.pathname.slice(1)
        if (!/^(?:assets\/)?[a-zA-Z0-9_-]+\.(?:html|css|js|json|woff2|png|svg)$/.test(path)) return error(404)
        const file = Bun.file(join(web, path))
        return (await file.exists()) ? new Response(file, { headers }) : error(404)
      }
      if (
        req.method !== "POST" ||
        req.headers.get("origin") !== origin ||
        req.headers.get("content-type") !== "application/json"
      )
        return error(403)
      try {
        const body = await req.json()
        if (!Array.isArray(body) || !body.every((x) => typeof x === "string")) return error(400)
        if (url.pathname === "/search" && body.length === 4)
          return Response.json(await app.search(body[0]!, body[1]!, body[2]!, body[3]!), { headers })
        if (url.pathname === "/advice" && body.length === 2)
          return Response.json(await app.advice(body[0]!, body[1]!), { headers })
        if (url.pathname === "/queue" && body.length === 1) return Response.json(app.queue(body[0]!), { headers })
        if (url.pathname === "/desk" && body.length === 1)
          return Response.json(await app.detail(body[0]!), { headers })
        if (url.pathname === "/change" && body.length === 4) {
          const ref = await app.change(body[0]!, body[1]!, body[2]!, body[3]!)
          return Response.json({ ref }, { headers })
        }
        return error(400)
      } catch {
        return error(409)
      }
    },
  })
  console.log("Norn Inbox", origin, live ? "Synthetic gateway enabled" : "Local decisions only")
  await new Promise<void>((resolve) => {
    process.once("SIGTERM", () => resolve())
    process.once("SIGINT", () => resolve())
  })
  await server.stop(true)
  app.close()
})
