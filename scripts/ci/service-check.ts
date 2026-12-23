import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  getEnv,
  runCapture,
  runChecked,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"

const NAME = "norn-service-check"
const UNIT = `${NAME}.service`
const HOME = `/opt/${NAME}`
const PROGRAM = `${HOME}/program`
const UNIT_FILE = `/run/systemd/system/${UNIT}`
const DROP_IN = `${UNIT_FILE}.d`

const unit = `[Service]
Type=exec
ExecStart=${PROGRAM} infinity
User=${NAME}
DynamicUser=yes
StateDirectory=${NAME}
StateDirectoryMode=0700
Restart=on-failure
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
`

const layout = {
  format: "norn-services/v1",
  services: [{
    unit: UNIT, role: "ingress", identity: NAME, dynamicUser: true, command: [PROGRAM, "infinity"],
    stateDirectory: NAME, calls: [], requires: [], partOf: [], restart: "on-failure",
  }],
}

const root = (...args: readonly string[]) => runChecked(["sudo", "-n", ...args])

function check(norn: string, file: string, asRoot: boolean, refusal?: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const prefix = asRoot ? ["sudo", "-n"] as const : ["env"] as const
    const result = yield* runCapture([...prefix, norn, "serve", "check-services", file, "--running"])
    const expected = refusal === undefined
      ? result.exitCode === 0 && result.stdout.includes("\"runningUnitsCompared\":true")
      : result.exitCode !== 0 && result.stderr.includes(refusal)
    if (!expected) {
      return yield* Effect.fail(new ScriptError({
        message: `Expected ${refusal ?? "a passing comparison"}, got exit ${result.exitCode}: ${result.stdout}${result.stderr}`,
        exitCode: 1,
      }))
    }
    yield* writeLine(`ok: ${refusal ?? "the running service matches its layout"}`)
  })
}

const clean = Effect.gen(function* () {
  yield* runCapture(["sudo", "-n", "systemctl", "stop", UNIT])
  yield* runCapture(["sudo", "-n", "rm", "-rf", UNIT_FILE, DROP_IN, HOME, `/var/lib/private/${NAME}`, `/var/lib/${NAME}`])
  yield* runCapture(["sudo", "-n", "systemctl", "daemon-reload"])
}).pipe(Effect.ignore)

/** Compares a layout with a real service. It installs a system service, so it only runs on a throwaway CI machine. */
export function runServiceCheck(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    if (getEnv("GITHUB_ACTIONS") !== "true") {
      yield* writeLine("Skipped: the real service check only runs on a CI machine.")
      return 0
    }
    const norn = join(currentProcess().cwd(), "target/moon/native/norn")
    yield* withTempDir("norn-services.", dir =>
      Effect.gen(function* () {
        const file = join(dir, "layout.json")
        const unitFile = join(dir, UNIT)
        const mount = join(dir, "mount.conf")
        yield* writeFileText(file, JSON.stringify(layout))
        yield* writeFileText(unitFile, unit)
        yield* writeFileText(mount, `[Service]\nBindReadOnlyPaths=${HOME}/other:${PROGRAM}\n`)
        yield* root("install", "-D", "-m", "755", "/usr/bin/sleep", PROGRAM)
        yield* root("install", "-m", "755", "/usr/bin/sleep", `${HOME}/other`)
        yield* root("install", "-m", "644", unitFile, UNIT_FILE)
        yield* root("systemctl", "daemon-reload")
        yield* root("systemctl", "start", UNIT)
        yield* check(norn, file, true)
        yield* check(norn, file, false, "needs root")
        yield* root("mv", `${HOME}/program`, `${HOME}/running`)
        yield* root("install", "-m", "755", "/usr/bin/sleep", PROGRAM)
        yield* check(norn, file, true, "running program drift")
        yield* root("systemctl", "restart", UNIT)
        yield* check(norn, file, true)
        yield* root("install", "-D", "-m", "644", mount, `${DROP_IN}/mount.conf`)
        yield* root("systemctl", "daemon-reload")
        yield* root("systemctl", "restart", UNIT)
        yield* check(norn, file, true, "BindReadOnlyPaths")
      }).pipe(Effect.ensuring(clean)),
    )
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runServiceCheck()))
}
