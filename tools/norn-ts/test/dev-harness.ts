import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"

export const native = process.env.NORN_DEV_HOST_BIN
if (process.env.CI && !native) throw new Error("dev loop tests require NORN_DEV_HOST_BIN")
export const CLI = join(TOOL_ROOT, "src/cli.ts")
export const env = { ...process.env, NORN_DEV_HOST_BIN: native ?? "" }

export type Event = Record<string, any>

/** A running `norn dev --json`, read one NDJSON event at a time. */
export class Dev {
  readonly events: Event[] = []
  private readonly waiters: Array<() => void> = []
  readonly child: ChildProcessWithoutNullStreams
  constructor(readonly dir: string, extra: string[] = []) {
    this.child = spawn(process.execPath, [CLI, "dev", "--json", "--port", "0", ...extra], { cwd: dir, env })
    let buffer = ""
    this.child.stdout.on("data", (chunk: Buffer) => {
      buffer += chunk.toString()
      let newline: number
      while ((newline = buffer.indexOf("\n")) >= 0) {
        const line = buffer.slice(0, newline)
        buffer = buffer.slice(newline + 1)
        if (line.trim()) this.events.push(JSON.parse(line))
        this.waiters.splice(0).forEach((wake) => wake())
      }
    })
    // The host's and worker's stderr, kept (and drained, so a full pipe
    // never stalls them) for the failure report.
    this.child.stderr.on("data", (chunk: Buffer) => { this.stderr = (this.stderr + chunk.toString()).slice(-16_384) })
    this.child.on("exit", (code, signal) => {
      this.exit = { code, signal }
      this.waiters.splice(0).forEach((wake) => wake())
    })
  }
  stderr = ""
  exit: { code: number | null; signal: string | null } | undefined
  /** `error` with what `norn dev` printed and how it ended, so a failure names the host's side. */
  explain(error: unknown): Error {
    const message = error instanceof Error ? error.message : String(error)
    const exit = this.exit ? `exited code=${this.exit.code} signal=${this.exit.signal}` : "still running"
    return new Error(`${message}\n--- norn dev (pid ${this.child.pid}, ${exit})\n--- stderr (tail):\n${this.stderr}\n--- events:\n${this.events.map((event) => JSON.stringify(event)).join("\n")}`, { cause: error })
  }
  /** The next event after index `from` matching `match`; fails on timeout or exit. */
  async next(match: string | ((event: Event) => boolean), from: number, timeoutMs = 60_000): Promise<Event> {
    const predicate = typeof match === "string" ? (event: Event) => event.event === match : match
    const description = typeof match === "string" ? match : "matching event"
    const deadline = Date.now() + timeoutMs
    for (;;) {
      const found = this.events.slice(from).find(predicate)
      if (found) return found
      if (this.exit !== undefined) throw new Error(`norn dev exited ${this.child.exitCode} waiting for ${description}: ${JSON.stringify(this.events)}`)
      if (Date.now() > deadline) throw new Error(`timed out waiting for ${description}: ${JSON.stringify(this.events)}`)
      await new Promise<void>((wake) => { this.waiters.push(wake); setTimeout(wake, 250) })
    }
  }
  async stop(): Promise<void> {
    if (this.exit !== undefined) return
    const exited = new Promise((done) => this.child.on("exit", done))
    this.child.kill("SIGTERM")
    await exited
  }
}
