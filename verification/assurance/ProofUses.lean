import Lean
import Audit

open Lean

def upstreamOwner (env : Environment) (decl : Name) : Option Name := do
  let idx ← env.getModuleIdxFor? decl
  env.header.moduleNames[idx.toNat]?

run_cmd do
  let env ← getEnv
  for line in (← IO.FS.lines "probes.txt") do
    let [subject, provider] := line.splitOn " " | throwError "bad proof dependency probe"
    let consumer := subject.toName
    let dependency := provider.toName
    let some (.thmInfo info) := env.find? consumer | throwError "expected an imported theorem {consumer}"
    let some owner := upstreamOwner env consumer | throwError "unknown theorem origin {consumer}"
    let some origin := upstreamOwner env dependency | throwError "unknown dependency origin {dependency}"
    let kind ← match env.find? dependency with
      | some (.thmInfo _) => pure "theorem"
      | some (.defnInfo _) => pure "definition"
      | _ => throwError "unsupported dependency {dependency}"
    let direct := info.value.getUsedConstants.contains dependency &&
      !info.type.getUsedConstants.contains dependency
    IO.println s!"{owner} {subject} {origin} {provider} {kind} {direct}"
