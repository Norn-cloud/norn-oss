import { mkdtempSync, readdirSync, rmSync } from "node:fs"
import { basename, dirname, join } from "node:path"

const supervisor = `
server= ready= stopped=
stop() { [ -z "$server" ] || [ -z "$ready" ] || [ -z "$stopped" ] || { stopped=; kill -TERM $server; }; }
trap 'stopped=1; stop' TERM INT HUP
trap 'ready=1; stop' USR1
exec 3<&0
set -- /bin/sh -c '[ "$PPID" = "$0" ] || exit 1; kill -USR1 "$0"; exec "$@"' $$ "$@"
command -v setpriv >/dev/null 2>&1 && set -- setpriv --pdeathsig KILL "$@"
[ -z "$stopped" ] || exit 143
"$@" </dev/null 3<&- &
server=$!
exec >/dev/null 2>&1
stop
( trap - TERM INT HUP USR1; read -r _; kill -0 $$ && kill -KILL $server ) <&3 &
watch=$!
exec 3<&-
code=1
while kill -0 $server; do wait $server; code=$?; done
kill $watch
exit $code
`

const held = new Set<Bun.Subprocess>()

type Stream = "pipe" | "inherit"

export function ownedProcess<Output extends Stream = "pipe", Errors extends Stream = "pipe">(command: readonly string[], options: {
  cwd?: string
  env?: Record<string, string | undefined>
  output?: Output
  errors?: Errors
} = {}): Bun.Subprocess<"pipe", Output, Errors> {
  const child = Bun.spawn(["/bin/sh", "-c", supervisor, "owned-process", ...command], {
    ...(options.cwd === undefined ? {} : { cwd: options.cwd }),
    ...(options.env === undefined ? {} : { env: options.env }),
    detached: true, stdin: "pipe",
    stdout: (options.output ?? "pipe") as Output, stderr: (options.errors ?? "pipe") as Errors,
  })
  held.add(child)
  void child.exited.then(() => held.delete(child))
  return child
}

function running(pid: number) {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return (error as NodeJS.ErrnoException).code !== "ESRCH"
  }
}

export function ownedScratch(prefix: string) {
  const parent = dirname(prefix), name = basename(prefix)
  for (const entry of readdirSync(parent)) {
    const owner = entry.startsWith(name) ? /^(\d+)-[a-z0-9]{6}$/i.exec(entry.slice(name.length))?.[1] : undefined
    if (!owner || running(Number(owner))) continue
    try {
      rmSync(join(parent, entry), { recursive: true, force: true })
    } catch (error) {
      if (!["EACCES", "EPERM"].includes((error as NodeJS.ErrnoException).code ?? "")) throw error
    }
  }
  return mkdtempSync(prefix + process.pid + "-")
}
