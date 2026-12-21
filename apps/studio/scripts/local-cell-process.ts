import { join } from "node:path"
import { homedir } from "node:os"

export async function start(dir: string, name = "cash-desk") {
  const token = crypto.randomUUID()
  const binary = Bun.which("norn") ?? join(homedir(), ".local/bin/norn")
  const child = Bun.spawn([binary, "dev", "--org", "local", "--env", "dev", "--bind", "127.0.0.1:0",
    "--source", join(dir, name + ".ts"), "--db", join(dir, name === "cash-desk" ? "cell.sqlite" : name + ".sqlite")], {
    env: { HOME: homedir(), PATH: process.env.PATH, NORN_DEV_TOKEN: token },
    stdout: "pipe", stderr: "pipe",
  })
  const stop = () => child.kill()
  process.once("exit", stop)
  void child.exited.then(() => process.off("exit", stop))
  const ready = Promise.withResolvers<string>()
  let diagnostic = ""
  const read = async (pipe: ReadableStream<Uint8Array>) => {
    let line = ""
    for await (const chunk of pipe) {
      line = (line + new TextDecoder().decode(chunk)).slice(-2048)
      if (pipe === child.stderr) diagnostic = line.replaceAll(token,"[redacted]")
      const match = /norn dev listening on (http:\/\/127\.0\.0\.1:\d+) /.exec(line)
      if (match) ready.resolve(match[1]!)
    }
  }
  void Promise.all([read(child.stdout), read(child.stderr)]).then(() => ready.reject(Error("Cell stopped " + diagnostic)), ready.reject)
  const timer = setTimeout(() => ready.reject(Error("Cell startup timed out")), 10000)
  try {
    return { base: await ready.promise, token, child }
  } catch (error) {
    stop()
    throw error
  } finally { clearTimeout(timer) }
}
