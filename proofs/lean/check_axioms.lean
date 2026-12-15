import Lean
import PnjetProofs.Filters

open Lean

run_cmd
  let env ← getEnv
  let some idx := env.getModuleIdx? `PnjetProofs.Filters
    | throwError "Missing PnjetProofs.Filters"
  let allowed := #[``propext, ``Classical.choice, ``Quot.sound]
  let mut count : Nat := 0
  -- Use module ownership, so private declarations and other namespaces are audited too.
  for decl in env.header.moduleData[idx.toNat]!.constants do
    if let .axiomInfo _ := decl then
      throwError "Custom axiom {decl.name}"
    let deps ← collectAxioms decl.name
    for ax in deps do
      unless allowed.contains ax do
        throwError "{decl.name} depends on forbidden axiom {ax}"
    if let .thmInfo _ := decl then
      if (privateToUserName decl.name).getPrefix == `PnjetProofs.Filters then
        count := count + 1
  if count == 0 then
    throwError "No named theorems found"
  logInfo m!"PnjetProofs.Filters passed the axiom audit ({count} named theorems)"
