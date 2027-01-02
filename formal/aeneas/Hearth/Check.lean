import Lean

/-! `#check_proofs`: no theorem of the library rests on more than the axioms of
Lean, so no `sorry`, and no function left without a model. It says which of
these axioms are used, and which names the models leave without a
definition: what is proved holds whatever these are. -/

open Lean Elab Command

elab "#check_proofs" : command => do
  let env ← getEnv
  let allowed := [``propext, ``Classical.choice, ``Quot.sound]
  let mut proofs := 0
  let mut used : Array Name := #[]
  let mut open_ : Array Name := #[]
  for (name, info) in env.constants.map₁.toList do
    let some i := env.getModuleIdxFor? name | continue
    unless (`Hearth).isPrefixOf env.header.moduleNames[i]! do continue
    if info matches .opaqueInfo _ then
      unless name.isInternalDetail do open_ := open_.push name
    unless info matches .thmInfo _ | .axiomInfo _ do continue
    proofs := proofs + 1
    for a in ← collectAxioms name do
      unless allowed.contains a do
        throwError "{name} rests on {a}"
      unless used.contains a do used := used.push a
  if proofs = 0 then throwError "no proof found"
  let sorted (names : Array Name) := (names.map toString).qsort (· < ·) |>.toList
  logInfo m!"{proofs} theorems checked, on the axioms {sorted used}\n\
    {open_.size} names without a definition: {sorted open_}"
