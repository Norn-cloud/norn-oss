#!/usr/bin/env bun
import pkg from "../package.json" with { type: "json" }
import { currentProcess, exit } from "./runtime-process.ts"

const USAGE = [
  "usage: norn-ts codegen --ts <artifacts.json|artifact-dir> [--base <artifacts.json|artifact-dir>]... [--out FILE.d.ts] [--check]",
  "       norn-ts --version | --help",
  "",
  "For compiling and checking @norn/authoring/v2 modules, use the native `norn` CLI (`norn compile`, `norn check --source`).",
  "",
].join("\n")

const { argv } = currentProcess()
const subcommand = argv[2] ?? ""

if (subcommand === "--help" || subcommand === "-h") {
  currentProcess().stdout.write(USAGE)
  exit(0)
}

if (subcommand === "--version" || subcommand === "-V") {
  currentProcess().stdout.write(`${pkg.name} ${pkg.version}\n`)
  exit(0)
}

if (subcommand === "codegen") {
  const { codegenCli } = await import("./codegen/v2.ts")
  exit(await codegenCli(argv.slice(3)))
}

currentProcess().stderr.write(USAGE)
exit(2)
