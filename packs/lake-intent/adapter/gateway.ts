import type { Inference } from "./decide.ts"

type Route = { accountId: string; gatewayId: string }
const modelId = "@cf/cloudflare/clef-omni"

function required(value: string | undefined) {
  if (!value || /[\s\x00-\x1f\x7f]/.test(value)) throw Error("Missing or invalid gateway credentials")
  return value
}

function connect({ accountId, gatewayId }: Route, auth: Record<string, string>): Inference {
  if (!/^[a-f0-9]{32}$/.test(accountId) || !/^[a-z0-9][a-z0-9-]{0,63}$/.test(gatewayId))
    throw Error("Invalid gateway route")
  const endpoint = `https://api.cloudflare.com/client/v4/accounts/${accountId}/ai/run/${modelId}`
  return async (id, body) => {
    if (id !== modelId || body.model !== "clef-omni") throw Error("Unexpected inference model")
    const payload = JSON.stringify(body)
    if (new TextEncoder().encode(payload).length > 16 * 1024 * 1024) throw Error("Split inference input")
    const response = await fetch(endpoint, {
      method: "POST",
      headers: {
        ...auth,
        "content-type": "application/json",
        "cf-aig-gateway-id": gatewayId,
        "cf-aig-skip-cache": "true",
        "cf-aig-collect-log": "false",
        "cf-aig-collect-log-payload": "false",
      },
      body: payload,
      redirect: "error",
      signal: AbortSignal.timeout(25000),
    }).catch(() => {
      throw Error("Gateway unavailable")
    })
    if (!response.ok) throw Error(`Gateway refused request (HTTP ${response.status})`)
    if (
      !response.headers.get("cf-aig-request-id") ||
      response.headers.get("cf-aig-cache-status")?.toUpperCase() === "HIT"
    )
      throw Error("Missing fresh gateway response")
    const data = (await response.json().catch(() => null)) as {
      success?: unknown
      result?: { model?: unknown; answers?: unknown }
    } | null
    if (data?.success !== true || data.result?.model !== "clef-omni" || !data.result.answers)
      throw Error("Unexpected gateway response")
    return { answers: data.result.answers }
  }
}

export function gateway({ accountId, gatewayId, token }: Route & { token: string }): Inference {
  return connect({ accountId, gatewayId }, { authorization: "Bearer " + required(token) })
}

export function configuredGateway(): Inference {
  const env = process.env
  const route = {
    accountId: required(env.CLOUDFLARE_ACCOUNT_ID),
    gatewayId: env.CF_AIG_GATEWAY_ID ?? "default",
  }
  if (env.NORN_GATEWAY_AUTH === "local-key") {
    return connect(route, {
      "X-Auth-Email": required(env.CLOUDFLARE_EMAIL),
      "X-Auth-Key": required(env.CLOUDFLARE_API_KEY),
    })
  }
  return gateway({ ...route, token: required(env.CLOUDFLARE_API_TOKEN) })
}
