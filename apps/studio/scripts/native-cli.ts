export function nativeCli() {
  const binary = Bun.which("norn", { PATH: process.env.PATH ?? "" })
  if (!binary) throw Error("The native Norn CLI is unavailable.")
  return binary
}
