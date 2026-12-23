#!/usr/bin/env bash

set -euo pipefail
mode=${1:-check}
export EXACT_STUDIO_MODE="$mode"
source_dir=$(cd "$(dirname "$0")/../exact" && pwd)
extra_root=""
if [[ -n ${EXACT_STUDIO_EXTRA_ROOT:-} ]]; then
  [[ $mode == stage ]] || { echo "EXACT_STUDIO_EXTRA_ROOT applies to stage only" >&2; exit 2; }
  extra_root=$(cd "$EXACT_STUDIO_EXTRA_ROOT" && pwd)
  export EXACT_STUDIO_EXTRA_ROOT="$extra_root"
fi
home=${EXACT_PREVIEW_HOME:-${XDG_CACHE_HOME:-$HOME/.cache}/norn/exact-studio-preview}
case "$mode" in
  live|ui|pack)
    [[ "$home" == /* ]] || { echo "Use an absolute EXACT_PREVIEW_HOME" >&2; exit 2; }
    mkdir -p "$home"
    db=${SCREEN_DB:-$home/screens.sqlite}
    if [[ "$mode" == live ]]; then
      if [[ ! -f "$home/current" ]] || ! read -r active < "$home/current" ||
          [[ ! "$active" =~ ^build\.[a-zA-Z0-9]+$ || ! -f "$home/$active/ui.js" || ! -d "$home/$active/definitions" ]]; then
        echo "Run bun run pack:preview on a build host and install the preview directory first." >&2
        exit 1
      fi
      exec bun "$home/$active/ui.js" live "$home" "$db" "$source_dir"
    elif [[ "$mode" == ui ]]; then
      cli="$source_dir/../scripts/exact-ui.ts"
      shift
      case "${1:-}" in
        check|preview) [[ $# == 2 ]] && exec bun "$cli" "$1" "$2" ;;
        enable-cell)
          [[ $# == 1 ]] || exit 2
          fixture="$source_dir/drawer.norn.ts"
          norn check --source "$fixture" --org local --env dev --format compact
          orders="$source_dir/purchasing.norn.ts"
          norn check --source "$orders" --org local --env dev --format compact
          install -D -m 600 "$fixture" "$home/cell/cash-desk.ts"
          scope="$home/cell/purchasing-v2"
          if [[ -f "$scope/purchasing.ts" ]] && ! cmp -s "$orders" "$scope/purchasing.ts"; then
            echo "Purchasing definition changed. Migrate the local cell before enabling it." >&2
            exit 1
          fi
          install -D -m 600 "$orders" "$scope/purchasing.ts"
          if [[ ! -f "$scope/ready" ]]; then
            bun "$cli" seed-orders "$scope"
            touch "$scope/ready"
          fi
          exit 0 ;;
        source) [[ $# == 2 ]] && exec bun "$cli" source "$2" "$db" ;;
        inspect|verify) [[ $# == 1 ]] && exec bun "$cli" "$1" "$db" ;;
        apply|merge|recover|follow) [[ $# == 3 ]] && exec bun "$cli" "$1" "$2" "$db" "$3" ;;
      esac
      echo "Usage: $0 ui check FILE | preview FILE | enable-cell | source ID | inspect | verify | apply FILE REV | merge FILE REV | recover FILE REV | follow FILE REV" >&2
      exit 2
    fi
    ;;
esac
case "$mode" in
  operations|sweep-work)
    mode=operations
    output="$(cd ../.. && pwd)/dist/work"
    export EXACT_STUDIO_ORIGIN="${EXACT_STUDIO_ORIGIN:-http://127.0.0.1:8791}"
    if [[ $EXACT_STUDIO_ORIGIN != "http://127.0.0.1:8791" && ! ( ${EXACT_STUDIO_SAMPLE:-} == 1 && $EXACT_STUDIO_ORIGIN =~ ^http://127\.0\.0\.1:[1-9][0-9]{1,4}$ ) && ! $EXACT_STUDIO_ORIGIN =~ ^https://[a-z0-9.-]+$ ]]; then
      echo "Expected the Studio HTTPS origin or the fixed loopback sample" >&2
      exit 2
    fi
    export EXACT_STUDIO_BASE="${EXACT_STUDIO_BASE:-/}"
    if [[ $EXACT_STUDIO_BASE != / && ! ( ${EXACT_STUDIO_SAMPLE:-} == 1 && $EXACT_STUDIO_BASE == /demo/ ) ]]; then
      echo "Only the sample can move to /demo/" >&2
      exit 2
    fi
    ;;
  release)
    output="$PWD/dist/exact"
    origin=${EXACT_STUDIO_ORIGIN:?Set EXACT_STUDIO_ORIGIN to your HTTPS host}
    export EXACT_STUDIO_ORIGIN="$origin"
    [[ $origin =~ ^https://[a-z0-9.-]+$ ]] || { echo "Expected a bare HTTPS origin" >&2; exit 2; }
    ;;
  stage|pack|prepare-native|dev|check|proof) ;;
  attach-android)

    id=${2:?Pass the installed Exact development package id}
    port=${EXACT_PORT:-8766}
    [[ "$id" =~ ^[a-zA-Z][a-zA-Z0-9_.]+$ && "$port" =~ ^[1-9][0-9]{0,4}$ ]] && (( port <= 65535 )) || exit 2
    curl -fsS --max-time 5 "http://127.0.0.1:$port/exact.json" | bun -e '
      const plan = await Bun.stdin.json()
      if (plan.exact !== 1 || plan.status === "failed") throw Error(plan.message || "Expected an Exact dev server")
    '
    if [[ ${EXACT_LOCAL_PREVIEW:-0} == 1 ]]; then adb reverse tcp:8765 tcp:8765; fi
    adb reverse "tcp:$port" "tcp:$port"
    exec adb shell am start -W -S -n "$id/dev.exact.app.DevLoop" --es x_dev_plan "http://127.0.0.1:$port/"
    ;;
  *) echo "Usage: $0 [operations|stage|pack|live|ui|prepare-native|dev [--ios|--android]|attach-android PACKAGE|check|proof]" >&2; exit 2 ;;
esac
checkout=$(cd "${EXACT_CHECKOUT:?Set EXACT_CHECKOUT to the expo/exact checkout}" && pwd)
revision=bd65cc14719c60eec5823098dd8f2d532248ff55
if [[ $(git -C "$checkout" rev-parse HEAD) != "$revision" ]]; then
  echo "Expected expo/exact at $revision" >&2
  exit 1
fi
parent=${XDG_CACHE_HOME:-$HOME/.cache}/norn
mkdir -p "$parent"
cd "$checkout"
if [[ "$mode" == prepare-native ]]; then

  bun -e '
    import { WEB_TOOLCHAIN, webToolchainEnv } from "./scripts/cargo-check.mjs"
    import { HERMES_INSTALLER, hermesBundle } from "./scripts/app.mjs"
    function run(cmd) {
      const result = Bun.spawnSync(cmd, { stdout: "inherit", stderr: "inherit" })
      if (!result.success) throw Error(cmd.join(" ") + " failed")
    }
    const installed = Bun.spawnSync(["rustup", "component", "list", "--installed", "--toolchain", WEB_TOOLCHAIN])
    const components = installed.stdout.toString().split("\n")
    if (!installed.success || !components.includes("rust-src") || !components.some(c => c.startsWith("llvm-tools"))) {
      run(["rustup", "toolchain", "install", WEB_TOOLCHAIN, "--profile", "minimal", "--component", "rust-src", "--component", "llvm-tools"])
    }
    webToolchainEnv(process.env, { recheck: true })
    const bundle = hermesBundle()
    if (!bundle.installed) run(["cargo", "run", "--locked", "--manifest-path", HERMES_INSTALLER, "--", "--target", bundle.target])
    if (!hermesBundle().installed) throw Error("Missing pinned Hermes bundle")
  '
  exit 0
fi
if [[ "$mode" == check || "$mode" == proof ]]; then
  EXACT_PREVIEW_PORT=$(bun "$source_dir/../scripts/preview-origin.ts")
  export EXACT_PREVIEW_PORT
fi
prebuilt=${EXACT_STUDIO_PREBUILT_ONLY:-0}
case "$prebuilt" in
  0|1) ;;
  *) echo "Use EXACT_STUDIO_PREBUILT_ONLY=0 or 1." >&2; exit 2 ;;
esac
if [[ $prebuilt == 1 && $mode == dev ]]; then
  echo "The live design server requires Cargo. Use stage or pack:preview with prebuilt web tools." >&2
  exit 2
fi
bundle_id=${EXACT_STUDIO_ID:-org.example.norn.studio}
if [[ "$mode" == dev || "$mode" == pack || "$mode" == stage ]]; then
  shift
  export EXACT_PORT=${EXACT_PORT:-8766}
  key=$(bun -e 'console.log(Bun.hash(JSON.stringify(process.argv.slice(1))).toString(16))' "$source_dir" "$checkout" "$revision" "$bundle_id" "$mode" "${EXACT_LOCAL_PREVIEW:-0}" "${EXACT_STUDIO_ORIGIN:-}" ${extra_root:+"$extra_root"})
  work="${XDG_CACHE_HOME:-$HOME/.cache}/norn/exact/$key"
  mkdir -p "$work"
else
  work=$(mktemp -d "$parent/norn-studio.XXXXXXXX")
  trap 'rm -rf -- "$work"' EXIT
fi
select_prebuilt_environment() {
  local var
  export RUSTUP_HOME=/dev/null RUSTC=/dev/null EXACT_TOOLS_ORIGIN=none
  export CARGO_TARGET_DIR="$tool_home/target" CARGO_HOME=/dev/null
  unset EXACT_WEB_COMPILER EXACT_FILESYSTEM_HELPER EXACT_WEB_DIST RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
  for var in $(compgen -v CARGO_PROFILE_DEV_ || true); do
    unset "$var"
  done
}
reader=""
if [[ $prebuilt == 1 || $mode == pack ]]; then
  tool_home=$(mktemp -d "$work/exact-home.XXXXXXXX")
  if [[ $mode == pack || $mode == stage ]]; then trap 'rm -rf -- "$tool_home"' EXIT; fi
  if reader=$(select_prebuilt_environment; bun --no-env-file --no-install "$source_dir/../scripts/studio-tools.ts" "$revision" "$tool_home") &&
      [[ -f $reader && -x $reader ]]; then
    select_prebuilt_environment
    export HOME="$tool_home"
  elif [[ $prebuilt == 1 ]]; then
    echo "Install the matching Exact web tool set for $revision. Cargo is disabled." >&2
    exit 1
  else
    echo "No matching prebuilt set. Using the build host." >&2
    reader=""
  fi
fi
if [[ -n $reader ]]; then
  export CARGO_TARGET_DIR="$work/norn-studio/target"
  bun --no-env-file --no-install -e '
    import { existsSync } from "node:fs"
    import { join } from "node:path"
    import { createApp } from "./game/new.mjs"
    import { resolveApp } from "./scripts/app.mjs"
    import { webCompilesRust } from "./scripts/app-shells.mjs"
    const [path,id] = process.argv.slice(1)
    if (!existsSync(join(path,"app.json"))) createApp(path,{title:"Norn Studio",id})
    if (webCompilesRust(resolveApp(path, {useOutput:false})))
      throw Error("Prebuilt Studio requires a Contract and TypeScript web project")
  ' "$work/norn-studio" "$bundle_id"
elif [[ ! -f "$work/norn-studio/app.json" ]]; then
  bun scripts/exact.mjs new "$work/norn-studio" --name "Norn Studio" --bundle-id "$bundle_id"
fi
cd "$work/norn-studio"
if [[ $mode == operations ]]; then
  bun -e '
    const app = await Bun.file("app.json").json()
    app.app.name = app.name = app.short_name = "Norn Work"
    const base = process.env.EXACT_STUDIO_SAMPLE === "1" ? process.env.EXACT_STUDIO_BASE : process.env.EXACT_STUDIO_ORIGIN.startsWith("https:") ? "/work/" : "/"
    if (base !== "/") {
      app.app.origin = process.env.EXACT_STUDIO_ORIGIN
      app.host.web.base = base
    }
    await Bun.write("app.json", JSON.stringify(app))
  '
fi
cp "$source_dir/app.test.contract" .
mkdir -p node_modules/@norn
ln -sfn "$source_dir/../node_modules/effect" node_modules/effect
client="$PWD/node_modules/@norn/authoring"
rm -rf -- "$client"
mkdir "$client"
cp -R "$source_dir/../node_modules/@norn/authoring/src" "$client/"
bun "$source_dir/../node_modules/typescript/bin/tsc" -p "$source_dir/../tsconfig.client.json" --outDir "$client/src"
bun -e '
  const sdk = await Bun.file(process.argv[1]).json()
  await Bun.write("node_modules/@norn/authoring/src/v2/index.d.ts",
    "export type * from \"./brand.js\"\nexport type * from \"./define.js\"\nexport type * from \"./hooks.js\"\nexport type * from \"./presentation.js\"\nexport type * from \"./view.js\"\n")
  for (const [subpath, src, dts] of [
    ["./client", "./src/client/index.ts", "./src/client/index.d.ts"],
    ["./v2", "./src/v2/index.ts", "./src/v2/index.d.ts"],
  ]) {
    const entry = sdk.exports[subpath]
    if (entry?.types !== src || !await Bun.file("node_modules/@norn/authoring/" + dts.slice(2)).exists())
      throw Error("Unexpected authoring declaration entry " + subpath)
    entry.types = dts
  }
  await Bun.write("node_modules/@norn/authoring/package.json", JSON.stringify(sdk))
' "$source_dir/../node_modules/@norn/authoring/package.json"
extra_strings=()
if [[ -n $extra_root ]]; then
  listed=$(bun -e '
    const root = process.argv[1]
    const manifest = await Bun.file(root + "/root.json").json()
    const known = ["root","name","id","grants","strings"]
    if (typeof manifest !== "object" || manifest === null || Array.isArray(manifest) ||
        Object.keys(manifest).some(key => !known.includes(key))) throw Error("Unexpected extra root manifest")
    const { root: entry, name, id, grants = [], strings = [] } = manifest
    if (typeof entry !== "string" || !/^[a-z][a-z0-9-]*\.contract$/.test(entry) || entry === "app.contract" ||
        !await Bun.file(root + "/" + entry).exists()) throw Error("Missing extra root contract")
    if (typeof name !== "string" || !/^[\p{L}\p{N}][\p{L}\p{N} ._-]{0,39}$/u.test(name)) throw Error("Invalid extra root name")
    if (id !== undefined && (typeof id !== "string" || !/^[a-z][a-z0-9]*(\.[a-z0-9][a-z0-9-]*)+$/.test(id))) throw Error("Invalid extra root id")
    if (!Array.isArray(grants) || grants.some(grant => typeof grant !== "string" || !/^[a-z]+\.[a-z]+ [^\s"\x27`\\]+$/.test(grant)))
      throw Error("Invalid extra root grants")
    if (!Array.isArray(strings) || strings.some(file => typeof file !== "string" || !/^[\w.-]+\.json$/.test(file)))
      throw Error("Invalid extra root strings")
    for (const file of strings) console.log(root + "/" + file)
  ' "$extra_root")
  [[ -z $listed ]] || mapfile -t extra_strings <<< "$listed"
fi
bash "$source_dir/../scripts/stage-review.sh" "$PWD" --studio "${extra_strings[@]}"
maps=()
if [[ $mode == stage || $mode == pack || $mode == proof || $mode == check || ( $mode == dev && ${EXACT_LOCAL_PREVIEW:-0} == 1 ) ]]; then
  maps=(--include-samples)
fi
bun "$source_dir/../scripts/open-screen.ts" --emit-overview "$PWD" "${maps[@]}"
bun -e '
    import { watch, copyFileSync, renameSync, unlinkSync, existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs"
    import { join } from "node:path"
    const [mode, dir, ...args] = process.argv.slice(1)
    const files = ["controls.contract", "review.contract", ...args.slice(0, args.indexOf("--"))]
    const flags = args.slice(args.indexOf("--") + 1)
    const preview = ["stage","pack","proof","check"].includes(mode) || (mode === "dev" && process.env.EXACT_LOCAL_PREVIEW === "1")
    const live = "https://studio.example.invalid"
    const { previewOrigin, usualPreview } = await import(join(dir, "../scripts/preview-origin.ts"))
    const parsed = new URL(preview ? previewOrigin() : process.env.EXACT_STUDIO_ORIGIN || live)
    if ((parsed.protocol !== "https:" && parsed.protocol !== "http:") || parsed.pathname !== "/" || parsed.search ||
        parsed.hash || parsed.username || parsed.password) throw Error("EXACT_STUDIO_ORIGIN must be a bare http(s) origin")
    const origin = parsed.origin
    const template = file => file === "app.contract" || /^app-[a-z-]+\.contract$/.test(file)
    function sync(file) {
      if (template(file) || file.endsWith(".norn.ts") || (mode === "dev" && file === "app.forma")) {
        const flags = process.env.EXACT_LOCAL_PREVIEW === "1" ? ["--include-samples"] : []
        const check = Bun.spawnSync(["bun",join(dir,"../scripts/open-screen.ts"),"--emit-overview",process.cwd(),...flags])
        if (check.exitCode !== 0) throw Error(check.stderr.toString() || "Interface refused")
        if (file !== "app.forma") return
      }
      const source = join(dir, file === "exact.ts" ? "../src/lib/exact.ts" : file)
      if (!existsSync(source)) throw Error("Missing Studio source: " + file)
      const tmp = "." + file + ".tmp"
      if (file === "app.ts" && preview) {
        const app = readFileSync(source, "utf8")
        const grant = "net.fetch " + live
        if (app.split(grant).length !== 2) throw Error("Unexpected Studio grant")
        writeFileSync(tmp, app.replace(grant, "net.fetch " + origin).split(usualPreview).join(origin))
      } else if (file === "app.ts" && process.env.EXACT_STUDIO_ORIGIN) {
        const app = readFileSync(source, "utf8")
        if (!app.includes(live)) throw Error("Unexpected Studio origin")
        const configured = app.split(live).join(origin)
          .replace("net.fetch " + origin, "net.fetch " + origin + "\\nfs.read app:/tmp/picked")
        if (mode === "operations") {
          const mark = "const operationsOrigin: string = " + JSON.stringify("")
          if (configured.split(mark).length !== 2) throw Error("Unexpected Work origin")
          const root = "const sampleRoot: string = " + JSON.stringify("")
          if (configured.split(root).length !== 2) throw Error("Unexpected sample root")
          writeFileSync(tmp, configured.replace(mark, "const operationsOrigin: string = " + JSON.stringify(origin))
            .replace(root, "const sampleRoot: string = " + JSON.stringify(process.env.EXACT_STUDIO_BASE.slice(0, -1))))
        } else writeFileSync(tmp, configured)
      } else if (file === "operations.ts" && mode === "operations" && process.env.EXACT_STUDIO_SAMPLE === "1") {
        const module = readFileSync(source, "utf8"), mark = "export const sampleOrigin = " + JSON.stringify("http://127.0.0.1:8791")
        if (module.split(mark).length !== 2) throw Error("Unexpected sample origin")
        writeFileSync(tmp, module.replace(mark, "export const sampleOrigin = " + JSON.stringify(origin)))
      } else if (file === "behavior-locale.ts") {
        writeFileSync(tmp, readFileSync(source, "utf8").replace("../scripts/exact-strings.ts", "./studio-strings.ts"))
      } else if (file === "dashboard.ts" || file === "objects.ts" || file === "installed.ts" || file === "installed-views.ts" || file === "review-input.ts" || file === "work-session.ts" || file === "decide.ts" || file === "budget.ts" || file === "assign.ts") {
        const module = readFileSync(source, "utf8").replace("../src/lib/exact.ts", "./exact.ts")
        if (file === "installed.ts" && module.split(live).length !== 2) throw Error("Unexpected action origin")
        writeFileSync(tmp, file === "installed.ts" ? module.replace(live,origin) : module)
      } else {
        copyFileSync(source, tmp)
      }
      place(file, tmp)
    }
    function place(file, tmp) {
      if (existsSync(file) && readFileSync(tmp).equals(readFileSync(file))) {
        unlinkSync(tmp)
      } else {
        renameSync(tmp, file)
      }
    }
    sync("exact.ts")
    for (const file of files) sync(file)
    const extra = process.env.EXACT_STUDIO_EXTRA_ROOT
    if (extra) {
      const { root, name, id, grants = [] } = JSON.parse(readFileSync(join(extra, "root.json"), "utf8"))
      const app = JSON.parse(readFileSync("app.json", "utf8"))
      app.app.name = app.name = app.short_name = name
      if (id) app.app.id = app.id = id
      app.forma = "app.forma"
      delete app.intents
      writeFileSync("app.json", JSON.stringify(app, null, 2) + "\n")
      const module = root.replace(/\.contract$/, ".ts")
      for (const file of readdirSync(extra).filter(file => /^[\w.-]+\.(contract|ts)$/.test(file))) {
        if (existsSync(join(dir, file)) || template(file) || ["exact.ts", "overview.ts"].includes(file))
          throw Error("Extra root file collides with Studio: " + file)
        const source = readFileSync(join(extra, file), "utf8")
        const grant = "net.fetch " + live
        const tmp = "." + file + ".tmp"
        if (file === module && source.includes(grant)) {
          if (source.split(grant).length !== 2) throw Error("Unexpected extra root grant")
          writeFileSync(tmp, source.replace(grant, ["net.fetch " + origin, ...grants].join("\\n")))
        } else if (file === module && grants.length) {
          throw Error("Extra root grants need the Studio grant in " + module)
        } else writeFileSync(tmp, source)
        place(file, tmp)
      }
    }
    if (mode !== "dev") process.exit(0)
    const timers = new Map()
    function changed(file) {
      clearTimeout(timers.get(file))
      timers.set(file, setTimeout(() => {
        timers.delete(file)
        try { sync(file) } catch (error) { console.error(error.message) }
      }, 40))
    }
    const numbers = watch(join(dir, "../src/lib"), (_, file) => {
      if (file === "exact.ts") changed(file)
    })
    const pack = watch(join(dir,"../../../packs/studio-ui/exact"), () => changed("app.contract"))
    const definitions = watch(join(dir, "../scripts"), (_, file) => {
      if (file && (file.endsWith("-admission.ts") || file === "open-screen.ts" || file === "emit-overview.ts" || file === "webmcp-support.ts")) changed("app.contract")
    })
    const watcher = watch(dir, (_, file) => {
      if (["ontology.ts","navigation.ts","cardinality.ts","bindings.ts"].includes(file)) changed("app.contract")
      if (file && (files.includes(file) || template(file) || file.endsWith(".norn.ts"))) changed(template(file) ? "app.contract" : file)
    })
    const web = Bun.spawn(["bun", "exact.mjs", "web", "--port", process.env.EXACT_PORT, ...flags], { stdout: "inherit", stderr: "inherit" })
    for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => web.kill())
    const status = await web.exited
    pack.close()
    definitions.close()
    watcher.close()
    numbers.close()
    process.exitCode = status
' "$mode" "$source_dir" registry.contract type-facts.contract value-origin.contract type-facts.ts value-origin.ts value-origin-work.ts value-limit.ts board.ts figure.ts timeline.ts lanes.ts calendar.ts generated-measures.ts generated-detail.ts board.contract figure.contract timeline.contract lanes.contract calendar.contract shell.contract action.contract work.contract work-field.contract designer.contract page-head.contract people-picker.contract graph.contract flow-panel.contract flow.contract intent.contract expression.contract rule.contract rule-table.contract release-review.contract access.contract model-home.contract decision.contract layout.contract review.ts item-rows.contract item-rows.ts directory.contract lookup.ts app.ts rule-grid.ts release-review.ts rule-table.ts rule-message.ts formula.ts goods.ts layout-preview.ts blueprint.ts studio-schema.ts studio-boundary.ts intent.ts expression.ts rule-sentence.ts behavior-locale.ts flow-graph.ts flow-layout.ts graph.ts access-matrix.ts record-model.ts studio-client.ts studio-view.ts studio-access.ts workspace-navigation.ts studio-navigation.ts records.ts record-blocks.ts record-views.ts pipeline.ts operations.ts finance-adapter.ts receivables.ts cash-count.ts receivables-import.ts work-import.ts work-actions.ts work-items.ts work-pages.ts work-session.ts bindings.ts app.forma navigation.ts app-marks.ts dashboard.ts workspace-context.ts installed.ts installed-views.ts view-sources.ts view-present.ts chart.ts decide.ts decide-plan.ts identity.ts days.ts schedule.ts assign.ts roster.ts planning.ts assign-plan.ts assign-model.ts budget.ts budget-plan.ts budget-model.ts explain.ts grid.ts view-surfaces.ts view-coverage.ts work-form.ts work-done.ts generated-model.ts generated-inputs.ts rule-limits.ts generated-labels.ts generated-people.ts work-generated.ts work-words.ts record-surface.ts record-versions.ts chart.contract decide.contract identity.contract schedule.contract assign.contract roster.contract budget.contract planning.contract explain.contract grid.contract view-chart.contract record-surface.contract record-versions.contract review-binding.ts review-input.ts view-review.ts views.contract objects.ts record-history.ts ontology.ts cardinality.ts connectors.ts automation.ts screens.ts view-widgets.ts samples.ts receivables-ar.ts area-text.ts work-import-ar.ts phrase.ts page-text.ts page-text-ar.ts pipeline-ar.ts work-ar.ts -- "$@"
if [[ "$mode" == stage ]]; then printf '%s\n' "$PWD"; exit 0; fi
if [[ "$mode" == dev ]]; then exit 0; fi
if [[ $EXACT_STUDIO_MODE == sweep-work || ( $mode == pack && ${EXACT_SWEEP_BINDINGS:-0} == 1 ) ]]; then
  bun "$source_dir/../scripts/sweep-bindings.ts"
fi
if [[ "$mode" == pack ]]; then

  generation=$(mktemp -d "$home/build.XXXXXXXX")
  trap 'rm -rf -- "$generation" "$tool_home"' EXIT
  if [[ -z $reader ]]; then
    (cd "$checkout" && cargo build --locked -p exact-web-js -p contract)
    reader=$checkout/target/debug/exact-web-js
    export EXACT_WEB_COMPILER="$reader"
  fi
  bun "$checkout/host/web-js/build.mjs" "$PWD" --dev --out "$generation/dist"
  test -s "$generation/dist/.gen/dev-design.json"
  cmp assets/webmcp-polyfill.js "$generation/dist/assets/webmcp-polyfill.js"
  grep -q 'webmcp-polyfill.js' "$generation/dist/index.html"
  mkdir -p "$generation/source" "$generation/contract/cli"

  cp "$checkout/contract/cli/Cargo.toml" "$generation/contract/cli/"
  cp -R assets strings "$generation/source/"
  cp controls.contract board.contract figure.contract timeline.contract lanes.contract calendar.contract review.contract directory.contract views.contract chart.contract decide.contract identity.contract schedule.contract assign.contract roster.contract budget.contract planning.contract explain.contract grid.contract view-chart.contract record-surface.contract record-versions.contract "$generation/source/"
  cp app.contract app-*.contract registry.contract type-facts.contract value-origin.contract shell.contract action.contract work.contract work-field.contract designer.contract page-head.contract people-picker.contract graph.contract flow-panel.contract flow.contract intent.contract expression.contract rule.contract rule-table.contract release-review.contract access.contract model-home.contract decision.contract layout.contract item-rows.contract app.forma app.json "$generation/source/"
  cp "$reader" "$generation/reader"
  EXACT_ROOT="$generation" "$generation/reader" design "$generation/source/app.contract" - < app.forma >/dev/null
  if command -v strip >/dev/null; then strip -S "$generation/reader"; fi
  cp "$checkout/host/web-js/dev-inline.mjs" "$checkout/LICENSE" "$generation/"
  bun build "$source_dir/../scripts/exact-ui.ts" --target=bun --outfile="$generation/ui.js"
  pack_dir="$source_dir/../../../packs/studio-ui"
  mkdir -p "$generation/definitions/studio-ui/exact"
  cp "$pack_dir/norn.json" "$generation/definitions/studio-ui/"
  cp "$pack_dir"/exact/*.norn.ts "$generation/definitions/studio-ui/exact/"
  cp ui-build.json app.forma "$source_dir/app.contract" "$source_dir"/app-*.contract "$source_dir"/*.norn.ts "$source_dir"/*.screen.ts "$generation/definitions/"
  printf '%s\n' "${generation##*/}" > "$home/.current-$$"
  mv "$home/.current-$$" "$home/current"
  trap 'rm -rf -- "$tool_home"' EXIT
  echo "Ready in $home"
  exit 0
fi
bun exact.mjs forma check .
bun exact.mjs contract types app.contract -o app.contract.d.ts
if [[ "$mode" == check || "$mode" == proof ]]; then bun "$source_dir/../scripts/departures.ts" --check --staged "$PWD"; fi
if [[ "$mode" == operations ]]; then
  bun "$checkout/host/web-js/build.mjs" "$PWD" --production --render none --out "$work/dist"
  test -s "$work/dist/index.html"
  bun "$source_dir/../scripts/script-policy.ts" "$work/dist"
  if [[ $EXACT_STUDIO_MODE == sweep-work ]]; then
    target="${EXACT_PREVIEW_HOME:?Set EXACT_PREVIEW_HOME}/sweep-work"
    [[ ! -e "$target" ]] || { echo "Use a fresh sweep-work destination" >&2; exit 1; }
    mkdir -p "$EXACT_PREVIEW_HOME"
    mv "$work/dist" "$target"
    exit 0
  fi
  bun "$source_dir/../scripts/pack-operations.ts" "$work/dist" "$output"
  exit 0
fi
if [[ "$mode" == release ]]; then
  bun "$checkout/host/web-js/build.mjs" "$PWD" --production --out "$work/dist"
  test -s "$work/dist/index.html"
  cmp assets/webmcp-polyfill.js "$work/dist/assets/webmcp-polyfill.js"
  grep -q 'webmcp-polyfill.js' "$work/dist/index.html"
  release_parent=$(dirname "$output")
  mkdir -p "$release_parent"
  test -s "$work/studio-mcp.js"
  release_mcp="$release_parent/studio-mcp.js"
  [[ ! -d "$release_mcp" ]] || { echo "Expected a file for the Studio server module" >&2; exit 1; }
  release_stage=$(mktemp -d "$release_parent/.exact-stage.XXXXXXXX")
  release_ready=0
  release_complete=0
  cleanup_release() {
    rm -rf -- "$work"
    if (( release_ready && !release_complete )); then
      if [[ ! -e "$release_stage/web" ]]; then mv "$output" "$release_stage/web"; fi
      if [[ ! -e "$release_stage/server" ]]; then mv "$release_mcp" "$release_stage/server"; fi
      if [[ -e "$release_stage/old-web" || -L "$release_stage/old-web" ]]; then mv "$release_stage/old-web" "$output"; fi
      if [[ -e "$release_stage/old-server" || -L "$release_stage/old-server" ]]; then mv "$release_stage/old-server" "$release_mcp"; fi
    fi
    rm -rf -- "$release_stage"
  }
  trap cleanup_release EXIT
  cp -a "$work/dist" "$release_stage/web"
  cp "$work/studio-mcp.js" "$release_stage/server"
  test -s "$release_stage/web/index.html"
  test -s "$release_stage/server"
  release_ready=1
  if [[ -e "$output" || -L "$output" ]]; then mv "$output" "$release_stage/old-web"; fi
  if [[ -e "$release_mcp" || -L "$release_mcp" ]]; then mv "$release_mcp" "$release_stage/old-server"; fi
  mv "$release_stage/web" "$output"
  mv "$release_stage/server" "$release_mcp"
  release_complete=1
  exit 0
fi
bun exact.mjs web-build
case "$mode" in
  proof) bun "$source_dir/../scripts/check-exact-ui.ts" "$PWD/target/web-dist" ;;
  check) bun "$source_dir/../scripts/check-exact-ui.ts" "$PWD/target/web-dist" --contract ;;
esac
