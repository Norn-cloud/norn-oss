import http from "node:http"
import { readFileSync, existsSync, statSync } from "node:fs"
import { extname, join } from "node:path"
import { brotliCompressSync } from "node:zlib"
const types = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".json": "application/json", ".png": "image/png", ".woff2": "font/woff2", ".svg": "image/svg+xml", ".wasm": "application/wasm" }
export function serve(first, port, pages, always, few) {
  const cache = new Map()
  return http.createServer((q, s) => {
    const pick = q.headers["x-copy"], root = pick ? join(first, "..", pick.replace(/[+~]/, "")) : first, early = always || pick?.endsWith("+"), short = few || pick?.endsWith("~")
    const path = decodeURIComponent(new URL(q.url, "http://x").pathname)
    let p = join(root, pages(path) ?? path.slice(1))
    if (existsSync(p) && statSync(p).isDirectory()) p = join(p, "index.html")
    if (!existsSync(p)) { console.log("missing", root, path); s.writeHead(404); return s.end() }
    const key = short ? p + "~" : p
    if (!cache.has(key)) { let b = readFileSync(p); if (short && path === "/orders.json") { const d = JSON.parse(b); d.rows = d.rows.slice(0, 24); b = Buffer.from(JSON.stringify(d)) } cache.set(key, /woff2|png/.test(p) ? [b] : [brotliCompressSync(b), 1]) }
    const [b, br] = cache.get(key)
    s.writeHead(200, { "content-type": types[extname(p)] ?? "application/octet-stream", "content-length": b.length, ...(early && extname(p) === ".html" ? { link: "</orders.json>; rel=preload; as=fetch; crossorigin" } : {}), ...(br ? { "content-encoding": "br" } : {}) }); s.end(b)
  }).listen(port, "127.0.0.1")
}
