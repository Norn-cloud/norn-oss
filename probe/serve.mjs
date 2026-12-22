import http from "node:http"
import { readFileSync, existsSync, statSync } from "node:fs"
import { extname, join } from "node:path"
import { brotliCompressSync } from "node:zlib"
const types = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".json": "application/json", ".png": "image/png", ".woff2": "font/woff2", ".svg": "image/svg+xml", ".wasm": "application/wasm" }
export function serve(root, port, pages, early) {
  const cache = new Map()
  return http.createServer((q, s) => {
    const path = decodeURIComponent(new URL(q.url, "http://x").pathname)
    let p = join(root, pages(path) ?? path.slice(1))
    if (existsSync(p) && statSync(p).isDirectory()) p = join(p, "index.html")
    if (!existsSync(p)) { console.log("missing", root, path); s.writeHead(404); return s.end() }
    if (!cache.has(p)) { let b = readFileSync(p); if (b.includes("127.0.0.1:4872")) b = Buffer.from(b.toString("latin1").replaceAll("127.0.0.1:4872", `127.0.0.1:${port}`), "latin1"); cache.set(p, /woff2|png/.test(p) ? [b] : [brotliCompressSync(b), 1]) }
    const [b, br] = cache.get(p)
    s.writeHead(200, { "content-type": types[extname(p)] ?? "application/octet-stream", "content-length": b.length, ...(early && extname(p) === ".html" ? { link: "</orders.json>; rel=preload; as=fetch; crossorigin" } : {}), ...(br ? { "content-encoding": "br" } : {}) }); s.end(b)
  }).listen(port, "127.0.0.1")
}
