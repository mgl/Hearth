import Hearth.Crypto.Funs
import Hearth.Crypto.Taken

/-! The list of devices that is kept for an identity
(`crates/crypto/src/devices.rs`, `replace`): a list gives way to a later one
of the same identity, and to nothing else. -/

open Aeneas Aeneas.Std Result hearth_crypto

namespace hearth_crypto.devices

/-- `newer` may take the place of `list`. -/
def Later (list newer : Devices) : Prop :=
  newer.root = list.root ∧ list.version.val < newer.version.val

instance (list newer : Devices) : Decidable (Later list newer) := by
  unfold Later; infer_instance

/-- What `replace` does, whatever the two lists: it never panics, says
whether the new one is later, and keeps that one only then. -/
theorem replace_eq (list newer : Devices) :
    replace list newer =
      ok (decide (Later list newer), if Later list newer then newer else list) := by
  unfold replace
  rw [taken.array_eq]
  by_cases hr : newer.root = list.root
  · by_cases hv : list.version.val < newer.version.val
    · have hl : Later list newer := ⟨hr, hv⟩
      have hv' : newer.version > list.version := by scalar_tac
      simp [hr, hl, hv']
    · have hl : ¬ Later list newer := fun h => hv h.2
      have hv' : ¬ newer.version > list.version := by scalar_tac
      simp [hr, hl, hv']
  · have hl : ¬ Later list newer := fun h => hr h.1
    simp [hr, hl]

/-- The lists that come for an identity, one after the other. -/
def run (list : Devices) : List Devices → Result Devices
  | [] => ok list
  | newer :: rest => do
    let (_, list) ← replace list newer
    run list rest

/-- Whatever lists come and in whatever order, the one that is kept is of the
same identity, is never older than it was, is the first one or one of those
that came, and no list of that identity that came is later. -/
theorem never_older (list : Devices) (all : List Devices) :
    ∃ last, run list all = ok last ∧ last.root = list.root ∧
      list.version.val ≤ last.version.val ∧ (last = list ∨ last ∈ all) ∧
      ∀ l ∈ all, l.root = list.root → l.version.val ≤ last.version.val := by
  induction all generalizing list with
  | nil => exact ⟨list, rfl, rfl, Nat.le_refl _, Or.inl rfl, by simp⟩
  | cons newer rest ih =>
    simp only [run, replace_eq, bind_ok]
    by_cases h : Later list newer
    · rw [ite_eq_left h]
      obtain ⟨last, hrun, hroot, hver, hmem, hmax⟩ := ih newer
      refine ⟨last, hrun, hroot.trans h.1, by have := h.2; omega, ?_, ?_⟩
      · rcases hmem with rfl | hm
        · exact Or.inr (by simp)
        · exact Or.inr (List.mem_cons_of_mem _ hm)
      · intro l hl hlr
        rcases List.mem_cons.mp hl with rfl | hl
        · exact hver
        · exact hmax l hl (hlr.trans h.1.symm)
    · rw [ite_eq_right h]
      obtain ⟨last, hrun, hroot, hver, hmem, hmax⟩ := ih list
      refine ⟨last, hrun, hroot, hver, ?_, ?_⟩
      · rcases hmem with rfl | hm
        · exact Or.inl rfl
        · exact Or.inr (List.mem_cons_of_mem _ hm)
      · intro l hl hlr
        rcases List.mem_cons.mp hl with rfl | hl
        · have : ¬ list.version.val < l.version.val := fun hv => h ⟨hlr, hv⟩
          omega
        · exact hmax l hl hlr

/-- A list that was replaced never comes back: nor does any list that is not
later than the one that is kept. -/
theorem no_way_back (list old : Devices) (h : old.version.val ≤ list.version.val) :
    replace list old = ok (false, list) := by
  have hl : ¬ Later list old := fun hl => by have := hl.2; omega
  rw [replace_eq, ite_eq_right hl, decide_eq_false hl]

end hearth_crypto.devices
