import { join } from "node:path"
import {
  type AppError,
  Effect,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  isRegularFile,
  runInheritChecked,
  runMain,
} from "./lib/runtime.ts"
import { installLibduckdb } from "./install-libduckdb.ts"
import { defaultCargoTargetDir, ensureNextest } from "./task-env.ts"

export function runDuckdbChecks(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    yield* ensureNextest(baseEnv)

    const cacheBase = baseEnv.XDG_CACHE_HOME || join(baseEnv.HOME ?? "", ".cache")
    const libduckdbDir = baseEnv.DUCKDB_LIB_DIR || join(cacheBase, "norn-ci/libduckdb-2.0.1")
    if (!isRegularFile(join(libduckdbDir, "libduckdb.so")) || !isRegularFile(join(libduckdbDir, "duckdb.h"))) {
      yield* installLibduckdb(libduckdbDir)
    }

    const rpathFlag = `-C link-arg=-Wl,-rpath,${libduckdbDir}`
    const prevRustflags = baseEnv.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS
    const rustflags = prevRustflags ? `${prevRustflags} ${rpathFlag}` : rpathFlag
    const ldPath = baseEnv.LD_LIBRARY_PATH ? `${libduckdbDir}:${baseEnv.LD_LIBRARY_PATH}` : libduckdbDir
    const fixtureDir =
      baseEnv.NORN_UPSTREAM_FIXTURE_DIR || join(defaultTempRoot(baseEnv), "norn-upstream-fixtures")

    const env = {
      ...baseEnv,
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
      NORN_UPSTREAM_FIXTURE_DIR: fixtureDir,
      DUCKDB_LIB_DIR: libduckdbDir,
      DUCKDB_INCLUDE_DIR: libduckdbDir,
      LD_LIBRARY_PATH: ldPath,
      CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: rustflags,
    }

    yield* runInheritChecked(
      ["cargo", "check", "--locked", "-p", "norn-api", "--features", "datafusion", "-p", "norn-olap-datafusion"],
      { cwd, env },
    )
    yield* runInheritChecked(
      [
        "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", "--no-fail-fast",
        "-p", "norn-olap-datafusion", "--lib", "--no-tests", "fail",
        "-E", "test(/^datafusion::/)",
      ],
      { cwd, env },
    )
    yield* runInheritChecked(
      [
        "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", "--no-fail-fast",
        "-p", "norn-olap-datafusion", "--features", "duckdb", "--lib", "--no-tests", "fail",
        "-E", "test(/^live_introspect::tests::.*duckdb/)",
      ],
      { cwd, env },
    )
    yield* runInheritChecked(
      [
        "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", "--no-fail-fast",
        "-p", "norn-cell", "--features", "duckdb", "--lib", "--test", "suites", "--no-tests", "fail",
      ],
      { cwd, env },
    )
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runDuckdbChecks()))
}
