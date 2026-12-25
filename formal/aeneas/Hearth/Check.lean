import Lean

/-! `#check_proofs`: no theorem of the library rests on more than the axioms of
Lean, so no `sorry`, and no function left without a model. -/

open Lean Elab Command

elab "#check_proofs" : command => do
  let env ← getEnv
  let mut proofs := 0
  for (name, info) in env.constants.map₁.toList do
    let some i := env.getModuleIdxFor? name | continue
    unless (`Hearth).isPrefixOf env.header.moduleNames[i]! do continue
    unless info matches .thmInfo _ | .axiomInfo _ do continue
    proofs := proofs + 1
    for a in ← collectAxioms name do
      unless [``propext, ``Classical.choice, ``Quot.sound].contains a do
        throwError "{name} rests on {a}"
  if proofs = 0 then throwError "no proof found"
  logInfo m!"{proofs} theorems checked"
