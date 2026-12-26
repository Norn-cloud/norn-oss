type Outcome = { exitCode: number | null; signalCode?: string | number; exitedDueToTimeout?: boolean; stdout: Uint8Array; stderr: Uint8Array }

const snippetLimit = 2000
const secretName = /TOKEN|SECRET|PASSWORD|PASSWD|CREDENTIAL|API_?KEY|PRIVATE_?KEY|ACCESS_?KEY/i

function printed(bytes: Uint8Array, env: Readonly<Record<string, string | undefined>>) {
  const secrets = Object.entries(env).flatMap(([name, value]) => secretName.test(name) && value && value.length >= 6 ? [value] : [])
    .sort((a, b) => b.length - a.length)
  const text = secrets.reduce((output, secret) => output.replaceAll(secret, "[hidden]"), new TextDecoder().decode(bytes))
    .replace(/\x1b\[[0-9;]*[A-Za-z]/g, "").replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "").trim()
  return text.length > snippetLimit ? text.slice(0, snippetLimit / 2) + "\n[…]\n" + text.slice(-snippetLimit / 2) : text
}

export function nativeFailure(command: string, result: Outcome, limit: number, env: Readonly<Record<string, string | undefined>> = process.env) {
  const stderr = printed(result.stderr, env), stdout = printed(result.stdout, env)
  const code = /refused \(\d+\) ([a-z0-9._]+):/i.exec(stdout + stderr)?.[1]
  const message = result.exitedDueToTimeout ? "Native admission timed out after " + limit / 1000 + " s"
    : result.exitCode === null ? "Native admission stopped by " + (result.signalCode ?? "an unknown signal")
    : "Native admission refused" + (code ? " (" + code + ")" : "")
  const detail = ["norn " + command + ": exit " + (result.exitCode ?? "none") + ", signal " + (result.signalCode ?? "none"),
    ...(stderr ? ["stderr: " + stderr] : []), ...(stdout ? ["stdout: " + stdout] : [])]
  return Error(message, { cause: Error(detail.join("\n")) })
}
