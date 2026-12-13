import { Config, ConfigProvider, Effect, Option } from "effect"

export function environment(...keys: readonly string[]): Readonly<Record<string, string | undefined>> {
  const values = Effect.forEach(keys, key => Effect.map(Config.option(Config.String(key)), value =>
    [key, Option.getOrUndefined(value)] as const))
  const provider = ConfigProvider.fromEnv({ preserveEmptyStrings: true })
  return Object.fromEntries(Effect.runSync(Effect.provideService(values, ConfigProvider.ConfigProvider, provider)))
}

export function runtimeEnvironment() {
  return environment("HOME", "XDG_CACHE_HOME", "NORN_CACHE_DIR", "NORN_VERSION", "NORN_BASE_URL",
    "NORN_REPO", "NORN_CHECKER_WASM_PKG", "NORN_DEV_HOST_BIN")
}
