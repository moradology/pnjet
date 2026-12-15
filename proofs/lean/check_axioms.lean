import Lean
import PnjetProofs.Filters

open Lean

run_cmd
  let env ← getEnv
  let some idx := env.getModuleIdx? `PnjetProofs.Filters
    | throwError "Missing PnjetProofs.Filters"
  let allowed := #[``propext, ``Classical.choice, ``Quot.sound]
  let mut theorems : Nat := 0
  let mut defs : Nat := 0
  -- Use module ownership, so private declarations and other namespaces are audited too.
  for decl in env.header.moduleData[idx.toNat]!.constants do
    if let .axiomInfo _ := decl then
      throwError "Custom axiom {decl.name}"
    let deps ← collectAxioms decl.name
    for ax in deps do
      unless allowed.contains ax do
        throwError "{decl.name} depends on forbidden axiom {ax}"
    -- Count source declarations in the namespace separately so definitions cannot mask missing theorems.
    if (privateToUserName decl.name).getPrefix == `PnjetProofs.Filters then
      match decl with
      | .thmInfo _ => theorems := theorems + 1
      | .defnInfo _ | .opaqueInfo _ => defs := defs + 1
      | _ => pure ()
  if theorems != 10 then
    throwError "Expected 10 named theorems in PnjetProofs.Filters, found {theorems}"
  if defs != 7 then
    throwError "Expected 7 named definitions in PnjetProofs.Filters, found {defs}"
  logInfo m!"PnjetProofs.Filters passed the axiom audit ({theorems} named theorems, {defs} definitions)"
