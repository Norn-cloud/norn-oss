import { Context, Fiber, Layer } from "effect"
import * as node from "node:fs"

export { constants, type FSWatcher } from "node:fs"

type Operations = Pick<typeof node,
  | "accessSync"
  | "chmodSync"
  | "closeSync"
  | "copyFileSync"
  | "cpSync"
  | "existsSync"
  | "lstatSync"
  | "mkdirSync"
  | "mkdtempSync"
  | "openSync"
  | "readFileSync"
  | "readdirSync"
  | "realpathSync"
  | "renameSync"
  | "rmSync"
  | "statSync"
  | "symlinkSync"
  | "watch"
  | "writeFileSync"
>
export const FileSystem = Context.Reference<Operations>("norn/FileSystem", { defaultValue: () => node })
export const nodeFileSystem = Layer.succeed(FileSystem, node)

function operation<K extends keyof Operations>(key: K): Operations[K] {
  return ((...args: unknown[]) => {
    const fiber = Fiber.getCurrent()
    const service = fiber ? Context.get(fiber.context, FileSystem) : node
    return Reflect.apply(service[key], service, args)
  }) as Operations[K]
}

export const accessSync = operation("accessSync")
export const chmodSync = operation("chmodSync")
export const closeSync = operation("closeSync")
export const copyFileSync = operation("copyFileSync")
export const cpSync = operation("cpSync")
export const existsSync = operation("existsSync")
export const lstatSync = operation("lstatSync")
export const mkdirSync = operation("mkdirSync")
export const mkdtempSync = operation("mkdtempSync")
export const openSync = operation("openSync")
export const readFileSync = operation("readFileSync")
export const readdirSync = operation("readdirSync")
export const realpathSync = operation("realpathSync")
export const renameSync = operation("renameSync")
export const rmSync = operation("rmSync")
export const statSync = operation("statSync")
export const symlinkSync = operation("symlinkSync")
export const watch = operation("watch")
export const writeFileSync = operation("writeFileSync")
