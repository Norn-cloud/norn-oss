type Outcome = { exitCode: number | null; signalCode?: string | number; exitedDueToTimeout?: boolean; stdout: Uint8Array; stderr: Uint8Array }

const snippetLimit = 2000
const secretName = /TOKEN|SECRET|PASSWORD|PASSWD|PASSPHRASE|CREDENTIAL|COOKIE|DATABASE_URL|(?:API|PRIVATE|ACCESS)_?KEY|_(?:KEY|PAT)(?:_|$)/i
const plain = (text: string) => text.replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -\/]*[@-~]/g, "")
  .replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "").trim()

function printed(bytes: Uint8Array, env: Readonly<Record<string, string | undefined>>) {
  const secrets = Object.entries(env).flatMap(([name, value]) => secretName.test(name) && value ? [plain(value)] : [])
    .filter(secret => secret.length >= 6)
  const text = plain(new TextDecoder().decode(bytes))
  const spans: { start: number; end: number }[] = []
  const bearer = /\bbearer\s+(\S+)/gi
  for (let match = bearer.exec(text); match; match = bearer.exec(text)) {
    const end = match.index + match[0].length
    const start = end - match[1]!.length
    spans.push({ start, end })
    bearer.lastIndex = start
  }
  for (const secret of secrets)
    for (let start = text.indexOf(secret); start >= 0; start = text.indexOf(secret, start + 1)) spans.push({ start, end: start + secret.length })
  let output = "", shown = 0
  for (const { start, end } of spans.sort((a, b) => a.start - b.start)) {
    if (start >= shown) output += text.slice(shown, start) + "[hidden]"
    shown = Math.max(shown, end)
  }
  return output + text.slice(shown)
}

const shortened = (text: string) =>
  text.length > snippetLimit ? text.slice(0, snippetLimit / 2) + "\n[…]\n" + text.slice(-snippetLimit / 2) : text

export function nativeFailure(command: string, result: Outcome, limit: number, env: Readonly<Record<string, string | undefined>> = process.env) {
  const stderr = printed(result.stderr, env), stdout = printed(result.stdout, env)
  const code = /refused \(\d+\) ([a-z0-9._]+):/i.exec(stdout + "\n" + stderr)?.[1]
  const message = result.exitedDueToTimeout ? "Native admission timed out after " + limit / 1000 + " s"
    : result.exitCode === null ? "Native admission stopped by " + (result.signalCode ?? "an unknown signal")
    : "Native admission refused" + (code ? " (" + code + ")" : "")
  const detail = ["norn " + command + ": exit " + (result.exitCode ?? "none") + ", signal " + (result.signalCode ?? "none"),
    ...(stderr ? ["stderr: " + shortened(stderr)] : []), ...(stdout ? ["stdout: " + shortened(stdout)] : [])]
  return Error(message, { cause: Error(detail.join("\n")) })
}
