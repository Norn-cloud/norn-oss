import type { ServerWebSocket, WebSocketHandler } from "bun"

export type LiveGrant = {
  origin: string
  search: string
  tokenSeconds: number
  token: () => string
  current: () => boolean
  confirmed: () => Promise<boolean>
  permits: (path: string) => Promise<boolean>
}
type Link = { renewAt: number; confirmedAt: number; timer: ReturnType<typeof setInterval>; asked: Promise<void>; answers: Array<string | ArrayBuffer>; busy: boolean }
type Frame = string | ArrayBuffer
export type LiveConnection = LiveGrant & { upstream: WebSocket; early: Frame[]; link?: Link }
type Browser = ServerWebSocket<LiveConnection>

export const livePath = "/v1/subscribe"
const protocols = ["norn.live.v2", "norn.live.v1"]
const confirmedForMs = 1_000
const checkEveryMs = 10_000
const ended = { code: 4401, reason: "session changed" }

export async function connectLive(grant: LiveGrant, header: string | null) {
  const offered = header?.split(",").map(value => value.trim()) ?? []
  const upstream = new WebSocket(grant.origin.replace("http:", "ws:") + livePath + grant.search, {
    headers: { authorization: "Bearer " + grant.token() },
    protocols: protocols.filter(protocol => offered.includes(protocol)),
  } as unknown as string[])
  upstream.binaryType = "arraybuffer"
  const early: Frame[] = []
  upstream.onmessage = ({ data }) => early.push(data as Frame)
  const opened = await new Promise<boolean>(done => {
    upstream.onopen = () => done(true)
    upstream.onclose = () => done(false)
    setTimeout(() => done(false), 10_000)
  })
  if (opened) return { upstream, early }
  upstream.close()
  return null
}

async function stillAllowed(browser: Browser, link: Link) {
  if (Date.now() - link.confirmedAt >= confirmedForMs) {
    if (!await browser.data.confirmed().catch(() => false)) return false
    link.confirmedAt = Date.now()
  }
  return browser.data.current()
}

function answer(browser: Browser, link: Link, data: string | ArrayBuffer) {
  link.answers.push(data)
  if (link.busy) return
  if (Date.now() - link.confirmedAt < confirmedForMs && browser.data.current()) {
    for (const held of link.answers.splice(0)) browser.send(held)
    return
  }
  link.busy = true
  void stillAllowed(browser, link).then(allowed => {
    link.busy = false
    if (!allowed) {
      link.answers.length = 0
      return browser.close(ended.code, ended.reason)
    }
    for (const held of link.answers.splice(0)) browser.send(held)
  })
}

async function ask(browser: Browser, link: Link, text: string) {
  let message: Record<string, unknown>
  try { message = JSON.parse(text) as Record<string, unknown> }
  catch { return browser.close(1007, "not JSON") }
  if (typeof message !== "object" || message === null) return browser.close(1007, "not JSON")
  const { type, id, path, fields, since } = message
  if (type === "confirmed") return browser.data.upstream.send(JSON.stringify({ type }))
  if (type === "unsubscribe" || type === "catchUp") return browser.data.upstream.send(JSON.stringify({ type, id }))
  if (type === "subscribe" && typeof path === "string" && path.startsWith("/v1/")) {
    const target = new URL(path, "http://cell")
    const allowed = await browser.data.permits(target.pathname + target.search).catch(() => false)
    if (!await stillAllowed(browser, link)) return browser.close(ended.code, ended.reason)
    if (allowed) return browser.data.upstream.send(JSON.stringify({ type, id, path: target.pathname + target.search, fields, since }))
  }
  browser.send(JSON.stringify({ type: "refused", id: typeof id === "string" ? id : null, code: "live.not_subscribable", message: "this screen may not follow that answer" }))
}

export const liveGateway: WebSocketHandler<LiveConnection> = {
  idleTimeout: 60,
  maxPayloadLength: 4_096,
  backpressureLimit: 4 * 1_048_576,
  closeOnBackpressureLimit: true,
  open(browser) {
    const grant = browser.data
    const { upstream } = grant
    const renewEvery = grant.tokenSeconds * 600
    const timer = setInterval(() => {
      void stillAllowed(browser, link).then(allowed => {
        if (!allowed) return browser.close(ended.code, ended.reason)
        if (upstream.protocol !== protocols[0] || Date.now() < link.renewAt || upstream.readyState !== WebSocket.OPEN) return
        link.renewAt = Date.now() + renewEvery
        upstream.send(JSON.stringify({ type: "renew", id: "gateway", token: grant.token() }))
      })
    }, Math.min(checkEveryMs, renewEvery / 3))
    const link: Link = { renewAt: Date.now() + renewEvery, confirmedAt: Date.now(), timer, asked: Promise.resolve(), answers: [], busy: false }
    grant.link = link
    upstream.onmessage = ({ data }) => answer(browser, link, data as Frame)
    for (const held of grant.early.splice(0)) answer(browser, link, held)
    upstream.onclose = ({ code, reason }) => {
      browser.close(code === 1000 || code === 1001 || code === 1009 || code >= 4000 ? code : 1011, reason.slice(0, 120))
    }
    if (upstream.readyState !== WebSocket.OPEN) browser.close(1011, "the cell closed the connection")
  },
  message(browser, data) {
    const link = browser.data.link
    if (!link) return
    if (typeof data !== "string") return browser.close(1003, "text frames only")
    link.asked = link.asked.then(() => ask(browser, link, data)).catch(() => {})
  },
  close(browser) {
    const link = browser.data.link
    if (!link) return
    clearInterval(link.timer)
    link.answers.length = 0
    browser.data.upstream.close(1000)
  },
}
