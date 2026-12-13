import { Context, Fiber, Layer } from "effect"
import * as child from "node:child_process"

type Process = Pick<NodeJS.Process, "arch" | "argv" | "cwd" | "execPath" | "exit" | "off" | "on" | "pid" | "platform" | "report" | "stderr" | "stdin" | "stdout">
type Children = Pick<typeof child, "spawn" | "spawnSync" | "execFileSync">
const native = { process, children: child }
export const RuntimeProcess = Context.Reference<{ process: Process; children: Children }>("norn/RuntimeProcess", { defaultValue: () => native })
export const nodeProcess = Layer.succeed(RuntimeProcess, native)

function runtime() {
  const fiber = Fiber.getCurrent()
  return fiber ? Context.get(fiber.context, RuntimeProcess) : native
}

export function currentProcess(): Process { return runtime().process }
export function exit(code: number): never { return currentProcess().exit(code) }

function command<K extends keyof Children>(key: K): Children[K] {
  return ((...args: unknown[]) => {
    const { children } = runtime()
    return Reflect.apply(children[key], children, args)
  }) as Children[K]
}

export const spawn = command("spawn")
export const spawnSync = command("spawnSync")
export const execFileSync = command("execFileSync")
