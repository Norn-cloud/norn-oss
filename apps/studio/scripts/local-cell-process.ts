import { dirname, join } from "node:path"
import { homedir } from "node:os"
import { nativeCli } from "./native-cli.ts"

export async function start(dir: string, name = "cash-desk") {
  return startLocalCell(join(dir,name==="cash-desk" ? "cell.sqlite" : name+".sqlite"),"local","dev",name,join(dir,name+".ts"))
}

export async function startLocalCell(db:string, org:string, env:string, name:string, source?:string, base:readonly string[] = []) {
  const token = crypto.randomUUID()
  const binary = nativeCli()
  const started = performance.now()
  const child = Bun.spawn([binary, "dev", "--org", org, "--env", env, "--bind", "127.0.0.1:0",
    ...(source ? ["--source",source] : []), ...base, "--db", db], {
    ...(source ? {} : {cwd:dirname(db)}),
    env: { HOME: homedir(), PATH: process.env.PATH, NORN_DEV_TOKEN: token },
    stdout: "pipe", stderr: "pipe",
  })
  const stop = () => child.kill()
  process.once("exit", stop)
  void child.exited.then(() => process.off("exit", stop))
  const ready = Promise.withResolvers<string>()
  const tails = { stdout: "", stderr: "" }
  const elapsed = () => Math.round(performance.now() - started)
  function failure(reason: string) {
    const tail = [tails.stdout.trim(), tails.stderr.trim()].filter(Boolean).join("\n")
    return Error(name + " cell " + reason + " after " + elapsed() + "ms\n" + (tail || "No cell output"))
  }
  const read = async (pipe: ReadableStream<Uint8Array>) => {
    const stream = pipe === child.stderr ? "stderr" : "stdout"
    const decoder = new TextDecoder()
    for await (const chunk of pipe) {
      const line = tails[stream] + decoder.decode(chunk, { stream: true })
      tails[stream] = line.replaceAll(token, "[redacted]").slice(-2048)
      const match = /norn dev listening on (http:\/\/127\.0\.0\.1:\d+) /.exec(line)
      if (match) ready.resolve(match[1]!)
    }
  }
  void Promise.all([read(child.stdout), read(child.stderr)]).then(() => ready.reject(failure("stopped")), ready.reject)
  const timer = setTimeout(() => ready.reject(failure("startup timed out")), 20000)
  try {
    const base = await ready.promise
    console.error(name + " cell ready in " + elapsed() + "ms")
    return { base, token, child }
  } catch (error) {
    stop()
    await child.exited
    throw error
  } finally { clearTimeout(timer) }
}
