/-! # The version of a new list, and the record that a relay keeps: a model

This file is **not a translation of the code**: it is a model, written by
hand, of two rules that the code has, and nothing ties it to them but the
reading of both.

* `next` is the version that `Engine::sign_devices` gives a new list
  (`crates/client/src/engine/linking.rs`): the clock, or one more than the
  last if the clock is behind.
* `put` is `Share::put_record` (`crates/server/src/store.rs`), by which a
  relay keeps a record: in an empty slot, or over one of a lower version; and
  `latest` what `front::get_record` answers from the two relays that hold a
  slot (`crates/server/src/cluster/front.rs`).

The rule by which a device keeps a list, `Devices::update`, is not here: it
is proved from the code itself, in `Devices.lean` (`never_older`,
`no_way_back`). This file holds what that proof does not cover: the engine
and the relay, which are not translated.

Versions are natural numbers here and 64 bits in the code: the rules only
compare them, and `next` adds one to a version that is a time in
milliseconds. Signatures are not here: every record of this file is one
whose writer signed it (ProVerif's side: `record.pv`). No library is
imported. -/

namespace Clos.Lists

/-! ## The main device -/

/-- The version of a new list in `Engine::sign_devices`: the time, or one
more than the last list if the clock is behind it. -/
def next (clock last : Nat) : Nat := max clock (last + 1)

/-- A new list is later than the last, whatever the clock says. -/
theorem next_later (clock last : Nat) : last < next clock last :=
  Nat.lt_of_lt_of_le (Nat.lt_succ_self last) (Nat.le_max_right clock (last + 1))

/-- The versions of the lists signed one after the other, at these times. -/
def versions (last : Nat) : List Nat → List Nat
  | [] => []
  | clock :: rest => next clock last :: versions (next clock last) rest

/-- All of them are later than the one before the first: so no two lists of
a root have one version, and each is later than those signed before it. -/
theorem versions_later (last : Nat) (clocks : List Nat) :
    ∀ v ∈ versions last clocks, last < v := by
  induction clocks generalizing last with
  | nil => intro v m; cases m
  | cons clock rest ih =>
    intro v m
    rcases List.mem_cons.mp m with h | h
    · rw [h]; exact next_later clock last
    · exact Nat.lt_trans (next_later clock last) (ih (next clock last) v h)

/-! ## On the relay -/

/-- A record whose writer signed it, in the slot of that writer. -/
structure Record (B : Type) where
  version : Nat
  data : B

variable {B : Type} [DecidableEq B]

/-- `Share::put_record`: what the slot holds then, and whether the relay
said yes. The same record again is fine; the room that a relay has left and
the token for a first record are not here (a refusal leaves the slot). -/
def put (slot : Option (Record B)) (r : Record B) : Option (Record B) × Bool :=
  match slot with
  | none => (some r, true)
  | some old =>
    if old.version = r.version ∧ old.data = r.data then (some old, true)
    else if r.version ≤ old.version then (some old, false)
    else (some r, true)

/-- The version in a slot, none below any. -/
def held : Option (Record B) → Nat
  | none => 0
  | some r => r.version

/-- What a slot holds after these records were sent to it. -/
def puts (slot : Option (Record B)) : List (Record B) → Option (Record B)
  | [] => slot
  | r :: rest => puts (put slot r).1 rest

/-- A slot that holds something holds something after. -/
theorem put_some (old r : Record B) : ∃ now, (put (some old) r).1 = some now ∧
    old.version ≤ now.version ∧ (now.version = old.version → now = old) := by
  unfold put
  simp only
  split
  · exact ⟨old, rfl, Nat.le_refl _, fun _ => rfl⟩
  · split
    · exact ⟨old, rfl, Nat.le_refl _, fun _ => rfl⟩
    · next _ h =>
      have lt : old.version < r.version := Nat.lt_of_not_le h
      exact ⟨r, rfl, Nat.le_of_lt lt, fun e => absurd e (Nat.ne_of_gt lt)⟩

/-- **The record of a slot is never replaced by an older one.** -/
theorem put_version (slot : Option (Record B)) (r : Record B) :
    held slot ≤ held (put slot r).1 := by
  cases slot with
  | none => exact Nat.zero_le _
  | some old =>
    obtain ⟨now, is, le, _⟩ := put_some old r
    rw [is]; exact le

theorem puts_version (slot : Option (Record B)) (sent : List (Record B)) :
    held slot ≤ held (puts slot sent) := by
  induction sent generalizing slot with
  | nil => exact Nat.le_refl _
  | cons r rest ih => exact Nat.le_trans (put_version slot r) (ih (put slot r).1)

/-- Nor by another of the same version: what a slot holds at a version is
what it first took at that version. -/
theorem puts_same (old : Record B) (sent : List (Record B)) :
    ∃ now, puts (some old) sent = some now ∧ old.version ≤ now.version ∧
      (now.version = old.version → now = old) := by
  induction sent generalizing old with
  | nil => exact ⟨old, rfl, Nat.le_refl _, fun _ => rfl⟩
  | cons r rest ih =>
    obtain ⟨mid, is, le, same⟩ := put_some old r
    obtain ⟨now, is', le', same'⟩ := ih mid
    refine ⟨now, by rw [puts, is, is'], Nat.le_trans le le', fun e => ?_⟩
    have em : mid.version = old.version := Nat.le_antisymm (e ▸ le') le
    have := same' (e.trans em.symm)
    rw [this]; exact same em

/-- The relay says yes only to what the slot then holds, or held already. -/
theorem put_yes (slot : Option (Record B)) (r : Record B) (yes : (put slot r).2 = true) :
    ∃ now, (put slot r).1 = some now ∧ now.version = r.version ∧ now.data = r.data := by
  cases slot with
  | none => exact ⟨r, rfl, rfl, rfl⟩
  | some old =>
    unfold put at yes ⊢
    simp only at yes ⊢
    split
    · next h => exact ⟨old, rfl, h.1, h.2⟩
    · next h =>
      split
      · next h' => simp [h, h'] at yes
      · exact ⟨r, rfl, rfl, rfl⟩

/-- A relay refuses what is older than what it holds, or another record of
the same version. -/
theorem put_no (old r : Record B) (older : r.version ≤ old.version)
    (other : ¬ (old.version = r.version ∧ old.data = r.data)) :
    put (some old) r = (some old, false) := by
  unfold put
  simp [other, older]

/-- `front::get_record`: of what the two relays of a slot hold, the later. -/
def latest (a b : Option (Record B)) : Option (Record B) :=
  if held a < held b then b else a

omit [DecidableEq B] in
/-- One relay that comes back with an old record does not take the answer
back: it is as late as the later of the two. -/
theorem latest_version (a b : Option (Record B)) :
    held a ≤ held (latest a b) ∧ held b ≤ held (latest a b) := by
  unfold latest
  split
  · next h => exact ⟨Nat.le_of_lt h, Nat.le_refl _⟩
  · next h => exact ⟨Nat.le_refl _, Nat.le_of_not_lt h⟩

end Clos.Lists
