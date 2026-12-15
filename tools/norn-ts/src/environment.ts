import { Config, ConfigProvider, Effect, Option } from "effect"

export function environment(...keys: readonly string[]): Readonly<Record<string, string | undefined>> {
  const values = Effect.forEach(keys, key => Effect.map(Config.option(Config.String(key)), value =>
    [key, Option.getOrUndefined(value)] as const))
  const provider = ConfigProvider.fromEnv({ preserveEmptyStrings: true })
  return Object.fromEntries(Effect.runSync(Effect.provideService(values, ConfigProvider.ConfigProvider, provider)))
}
