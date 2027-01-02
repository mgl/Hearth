/-! # Which state of a group a member keeps

`crates/client/src/group.rs` (`Group::take`, `Group::receive`, `Group::edit`)
and `crates/client/src/content.rs` (`GroupState::follows`, `respects`).

This file is not a translation of that code: `Group` holds strings, maps and
pictures, which Aeneas does not translate. It is a model written by hand, of
what these functions do with the administrators of a state: the two functions
that decide, `admins::compare` and `admins::respects`, are translated and
proved in `Admins.lean`, and copied here on plain numbers. An ID is a number,
and so is all the rest of a state, which stands for its hash.

`Admins.lean` proves that members who keep the greater of two lists end with
the same one, whatever the order (`converge`). A member does more: a state is
taken only from an administrator of the state that the member has, who leaves
those named before exactly as they are (`respects`): the role, and the number
of changes too, so that what an administrator did is taken from that one
alone. A state that comes too early waits. This file says what then holds:

- `never_back`: whatever a member is told afterwards, and by whom, a state
  that was replaced is never kept again. An old message delivered twice, or an
  old state told again, rolls nothing back.
- `edit_taken`: a change by an administrator is taken by whoever has the
  state that it was made from.
- `not_for_another`: a state that is taken leaves every administrator named
  before its sender with the ID, the number of changes and the role that they
  had.
- `first_stays`: so, whatever those named after the first administrator tell
  a member, in any order and any number of times, the first one still runs
  the group for that member, with the changes they made and no other.
- `demotion_prevails`: when the first administrator takes the role from the
  second, whatever the second tells, a member who hears it before the
  demotion and one who hears it after end with the same state: the demotion.
- `built_on_unseen_waits`: a state that the second administrator made from a
  change of the first, told to a member who does not have that change yet,
  waits for it, and is kept in the end in either order. Meanwhile the member
  asks the first for it (`Group::lacks`).
- `early_keeps_the_later`: of two states that wait, from one sender, the one
  that follows the other is kept, in whatever order they come.

What remains: an administrator who tells nothing more is named for good, and
what those named after them build on a change that they made reaches a member
only after that change does. Someone who took the role from all the others
and tells different members different states leaves them apart until one of
those states reaches all: nothing here can say that the relay hands it over.

Not proved: that honest administrators, whatever they do at once, leave all
members with the same state once everything is delivered. `converge` says it
of the order alone; with `respects` and states that wait, it is an open
question, and the code keeps sixteen of those at most.

No library is imported, Mathlib included. -/

namespace Clos.Changes

/-- `admins::Admin`, with a number for an ID. -/
structure Admin where
  id : Nat
  changes : Nat
  active : Bool
  deriving DecidableEq, Repr

/-- A state: its administrators, and a number for all the rest. -/
structure State where
  admins : List Admin
  rest : Nat
  deriving DecidableEq, Repr

/-! ## The order, as in `admins.rs` -/

/-- The order that `Admin` derives: by ID, by changes, by whether they still
are one. -/
def cmp1 (a b : Admin) : Ordering :=
  (compare a.id b.id).then ((compare a.changes b.changes).then (compare a.active b.active))

/-- `admins::compare`: the first administrator in whom the lists differ
decides. -/
def cmp : List Admin → List Admin → Ordering
  | [], [] => .eq
  | [], _ :: _ => .lt
  | _ :: _, [] => .gt
  | a :: l, b :: m => (cmp1 a b).then (cmp l m)

/-- `GroupState::follows`: with the same administrators, a hash decides. -/
def follows (s o : State) : Bool :=
  match cmp s.admins o.admins with
  | .eq => decide (o.rest < s.rest)
  | .gt => true
  | .lt => false

/-- `admins::rank`. -/
def rank : List Admin → Nat → Option Nat
  | [], _ => none
  | a :: l, id => if a.active && a.id == id then some 0 else (rank l id).map (· + 1)

/-- The loop of `admins::respects`, over the first `n` of `old`. -/
def kept : Nat → List Admin → List Admin → Bool
  | 0, _, _ => true
  | _ + 1, [], _ => true
  | _ + 1, _ :: _, [] => false
  | n + 1, was :: old, is :: new =>
    if is.id == was.id && is.changes == was.changes && (is.active || !was.active) then
      kept n old new
    else false

/-- `admins::respects`. -/
def respects (new old : List Admin) (who : Nat) : Bool :=
  match rank old who with
  | none => false
  | some r => kept r old new

/-! ## What a member does with what it is told -/

/-- `Group`, as far as states go: the one it has, and those that wait for
the change that lets their sender make them. -/
structure Group where
  state : State
  early : List (Nat × State)
  deriving DecidableEq, Repr

/-- `Group::take`. The code keeps sixteen states that wait at most: here, all
of them. Of two that wait from one sender, the one that follows the other. -/
def take (g : Group) (who : Nat) (s : State) : Group × Bool :=
  if !follows s g.state then (g, false)
  else if !respects s.admins g.state.admins who then
    match g.early.find? (·.1 == who) with
    | none => ({ g with early := g.early ++ [(who, s)] }, false)
    | some e =>
      if follows s e.2 then ({ g with early := g.early.erase e ++ [(who, s)] }, false)
      else (g, false)
  else ({ g with state := s }, true)

/-- The loop of `Group::receive`: those that waited for this state. -/
def settle : Nat → Group → Group
  | 0, g => g
  | n + 1, g =>
    let early := g.early.filter (fun e => follows e.2 g.state)
    match early.find? (fun e => respects e.2.admins g.state.admins e.1) with
    | none => { g with early }
    | some e => settle n (take { g with early := early.erase e } e.1 e.2).1

/-- `Group::receive`. -/
def receive (g : Group) (who : Nat) (s : State) : Group :=
  let (g', taken) := take g who s
  if taken then settle (g'.early.length + 1) g' else g'

/-- A member is told these, in this order. -/
def hear (g : Group) (told : List (Nat × State)) : Group :=
  told.foldl (fun g t => receive g t.1 t.2) g

/-! ## An old state never comes back -/

theorem compare_nat_trans {a b c : Nat} {o : Ordering}
    (h1 : compare a b = o) (h2 : compare b c = o) (ho : o ≠ .eq) : compare a c = o := by
  cases o with
  | eq => exact absurd rfl ho
  | lt => rw [Nat.compare_eq_lt] at *; omega
  | gt => rw [Nat.compare_eq_gt] at *; omega

theorem compare_bool_gt_trans {a b c : Bool}
    (h1 : compare a b = .gt) (h2 : compare b c = .gt) : compare a c = .gt := by
  revert h1 h2; cases a <;> cases b <;> cases c <;> decide

theorem compare_bool_eq {a b : Bool} (h : compare a b = .eq) : a = b := by
  revert h; cases a <;> cases b <;> decide

theorem then_gt {o p : Ordering} :
    o.then p = .gt ↔ o = .gt ∨ (o = .eq ∧ p = .gt) := by
  cases o <;> cases p <;> decide

theorem then_eq {o p : Ordering} : o.then p = .eq ↔ o = .eq ∧ p = .eq := by
  cases o <;> cases p <;> decide

theorem cmp1_eq {a b : Admin} (h : cmp1 a b = .eq) : a = b := by
  simp only [cmp1, then_eq, Nat.compare_eq_eq] at h
  obtain ⟨h1, h2, h3⟩ := h
  have h3 := compare_bool_eq h3
  cases a; cases b; simp_all

theorem cmp1_self (a : Admin) : cmp1 a a = .eq := by
  simp only [cmp1, then_eq, Nat.compare_eq_eq, true_and]
  cases a.active <;> decide

theorem cmp1_gt_trans {a b c : Admin} (h1 : cmp1 a b = .gt) (h2 : cmp1 b c = .gt) :
    cmp1 a c = .gt := by
  simp only [cmp1, then_gt, Nat.compare_eq_eq] at *
  rcases h1 with h1 | ⟨e1, h1 | ⟨f1, h1⟩⟩ <;> rcases h2 with h2 | ⟨e2, h2 | ⟨f2, h2⟩⟩
  · exact Or.inl (compare_nat_trans h1 h2 (by decide))
  · rw [← e2]; exact Or.inl h1
  · rw [← e2]; exact Or.inl h1
  · rw [e1]; exact Or.inl h2
  · exact Or.inr ⟨e1.trans e2, Or.inl (compare_nat_trans h1 h2 (by decide))⟩
  · exact Or.inr ⟨e1.trans e2, Or.inl (f2 ▸ h1)⟩
  · rw [e1]; exact Or.inl h2
  · exact Or.inr ⟨e1.trans e2, Or.inl (f1 ▸ h2)⟩
  · exact Or.inr ⟨e1.trans e2, Or.inr ⟨f1.trans f2, compare_bool_gt_trans h1 h2⟩⟩

theorem cmp_self (l : List Admin) : cmp l l = .eq := by
  induction l with
  | nil => rfl
  | cons a l ih => simp [cmp, cmp1_self, ih, Ordering.then]

theorem cmp_eq : ∀ {l m : List Admin}, cmp l m = .eq → l = m
  | [], [], _ => rfl
  | [], _ :: _, h => by simp [cmp] at h
  | _ :: _, [], h => by simp [cmp] at h
  | a :: l, b :: m, h => by
    simp only [cmp, then_eq] at h
    rw [cmp1_eq h.1, cmp_eq h.2]

theorem cmp_gt_trans : ∀ {l m k : List Admin}, cmp l m = .gt → cmp m k = .gt → cmp l k = .gt
  | [], [], _, h, _ => by simp [cmp] at h
  | [], _ :: _, _, h, _ => by simp [cmp] at h
  | _ :: _, [], _, _, h => by cases ‹List Admin› <;> simp [cmp] at h
  | _ :: _, _ :: _, [], _, _ => rfl
  | a :: l, b :: m, c :: k, h1, h2 => by
    simp only [cmp, then_gt] at *
    rcases h1 with h1 | ⟨e1, h1⟩ <;> rcases h2 with h2 | ⟨e2, h2⟩
    · exact Or.inl (cmp1_gt_trans h1 h2)
    · rw [← cmp1_eq e2]; exact Or.inl h1
    · rw [cmp1_eq e1]; exact Or.inl h2
    · rw [cmp1_eq e1]; exact Or.inr ⟨e2, cmp_gt_trans h1 h2⟩

/-- `follows` as a proposition. -/
theorem follows_iff (s o : State) :
    follows s o = true ↔ cmp s.admins o.admins = .gt ∨
      (cmp s.admins o.admins = .eq ∧ o.rest < s.rest) := by
  unfold follows
  cases cmp s.admins o.admins <;> simp

/-- No state replaces itself. -/
theorem follows_irrefl (s : State) : follows s s = false := by
  cases h : follows s s
  · rfl
  · rw [follows_iff, cmp_self] at h
    rcases h with h | ⟨_, h⟩
    · cases h
    · omega

/-- What replaces a state replaces those that it replaced. -/
theorem follows_trans {a b c : State} (h1 : follows a b = true) (h2 : follows b c = true) :
    follows a c = true := by
  rw [follows_iff] at *
  rcases h1 with h1 | ⟨e1, h1⟩ <;> rcases h2 with h2 | ⟨e2, h2⟩
  · exact Or.inl (cmp_gt_trans h1 h2)
  · rw [← cmp_eq e2]; exact Or.inl h1
  · rw [cmp_eq e1]; exact Or.inl h2
  · rw [cmp_eq e1]; exact Or.inr ⟨e2, by omega⟩

/-- The state that a member has, or one that replaces it. -/
def Later (new old : State) : Prop := new = old ∨ follows new old = true

theorem Later.trans {a b c : State} (h1 : Later a b) (h2 : Later b c) : Later a c := by
  rcases h1 with rfl | h1
  · exact h2
  · rcases h2 with rfl | h2
    · exact Or.inr h1
    · exact Or.inr (follows_trans h1 h2)

theorem take_later (g : Group) (who : Nat) (s : State) : Later (take g who s).1.state g.state := by
  unfold take
  cases h : follows s g.state
  · exact Or.inl rfl
  · cases respects s.admins g.state.admins who
    · simp only [Bool.not_true, Bool.false_eq_true, ↓reduceIte, Bool.not_false]
      split
      · exact Or.inl rfl
      · split <;> exact Or.inl rfl
    · exact Or.inr h

theorem settle_later (n : Nat) (g : Group) : Later (settle n g).state g.state := by
  induction n generalizing g with
  | zero => exact Or.inl rfl
  | succ n ih =>
    unfold settle
    dsimp only
    split
    · exact Or.inl rfl
    · exact (ih _).trans (take_later _ _ _)

theorem receive_later (g : Group) (who : Nat) (s : State) :
    Later (receive g who s).state g.state := by
  unfold receive
  have h := take_later g who s
  cases ht : take g who s with
  | mk g' taken =>
    rw [ht] at h
    cases taken
    · exact h
    · exact (settle_later _ _).trans h

theorem hear_later (g : Group) (told : List (Nat × State)) : Later (hear g told).state g.state := by
  induction told generalizing g with
  | nil => exact Or.inl rfl
  | cons t told ih => exact (ih _).trans (receive_later g t.1 t.2)

/-- A state that was replaced is never kept again, whatever the member is told
afterwards, by anyone, in any order: neither an old message delivered again
nor an old state told again rolls a group back. -/
theorem never_back (g : Group) (old : State) (replaced : follows g.state old = true)
    (told : List (Nat × State)) : (hear g told).state ≠ old := by
  intro h
  have later := hear_later g told
  rw [h] at later
  have loop : follows old old = true := by
    rcases later with e | f
    · rw [e]; rw [e] at replaced; exact replaced
    · exact follows_trans f replaced
  rw [follows_irrefl] at loop
  cases loop

/-! ## A change is taken by who has the state that it was made from -/

/-- `admins::count`, at the place of an administrator who still is one. -/
def bump : List Admin → Nat → Nat → List Admin
  | [], _, _ => []
  | a :: l, id, n =>
    if a.active && a.id == id then { a with changes := n } :: l else a :: bump l id n

/-- How many changes the administrator `id` made. -/
def changesOf : List Admin → Nat → Nat
  | [], _ => 0
  | a :: l, id => if a.active && a.id == id then a.changes else changesOf l id

theorem bump_follows : ∀ (l : List Admin) (id n : Nat), (rank l id).isSome →
    changesOf l id < n → cmp (bump l id n) l = .gt
  | [], _, _, h, _ => by simp [rank] at h
  | a :: l, id, n, h, hn => by
    unfold bump
    by_cases ha : (a.active && a.id == id) = true
    · simp only [ha, ↓reduceIte, cmp, then_gt]
      simp only [changesOf, ha, ↓reduceIte] at hn
      refine Or.inl ?_
      simp only [cmp1, then_gt, Nat.compare_eq_eq, Nat.compare_eq_gt]
      exact Or.inr ⟨trivial, Or.inl hn⟩
    · simp only [ha, Bool.false_eq_true, ↓reduceIte, cmp, then_gt, cmp1_self]
      simp only [rank, ha, Bool.false_eq_true, ↓reduceIte, Option.isSome_map] at h
      simp only [changesOf, ha, Bool.false_eq_true, ↓reduceIte] at hn
      exact Or.inr ⟨trivial, bump_follows l id n h hn⟩

theorem kept_bump : ∀ (r : Nat) (l : List Admin) (id n : Nat), rank l id = some r →
    kept r l (bump l id n) = true
  | _, [], _, _, h => by simp [rank] at h
  | r, a :: l, id, n, h => by
    unfold bump
    by_cases ha : (a.active && a.id == id) = true
    · simp only [rank, ha, ↓reduceIte, Option.some.injEq] at h
      subst h; rfl
    · simp only [rank, ha, Bool.false_eq_true, ↓reduceIte, Option.map_eq_some_iff] at h
      obtain ⟨r', h, rfl⟩ := h
      simp only [ha, Bool.false_eq_true, ↓reduceIte, kept, beq_self_eq_true, Bool.and_self,
        Bool.true_and]
      cases a.active <;> simp [kept_bump r' l id n h]

/-- `Group::edit` counts one more change for who makes it, and whoever has the
state that it was made from takes the new one from them. -/
theorem edit_taken (g : Group) (who n rest : Nat) (admin : (rank g.state.admins who).isSome)
    (more : changesOf g.state.admins who < n) :
    (take g who ⟨bump g.state.admins who n, rest⟩).2 = true := by
  have hf : follows ⟨bump g.state.admins who n, rest⟩ g.state = true :=
    (follows_iff _ _).mpr (Or.inl (bump_follows _ _ _ admin more))
  obtain ⟨r, hr⟩ := Option.isSome_iff_exists.mp admin
  have hk : respects (bump g.state.admins who n) g.state.admins who = true := by
    simp only [respects, hr, kept_bump r _ who n hr]
  simp [take, hf, hk]

/-! ## A demotion, and what the one it demotes makes of it

Ann (1) runs a group and named Max (2). Ann takes the role back from Max: her
second change. -/

def ann : Nat := 1
def max : Nat := 2
def start : Group := ⟨⟨[⟨ann, 1, true⟩, ⟨max, 0, true⟩], 0⟩, []⟩
def demoted : State := ⟨[⟨ann, 2, true⟩, ⟨max, 0, false⟩], 0⟩

/-- Whatever Max made of the state before he heard, as long as he counts no
change for Ann that she did not make, the demotion replaces it. -/
theorem demotion_heals (n rest : Nat) (on : Bool) (tail : List Admin) :
    (receive ⟨⟨⟨ann, 1, true⟩ :: ⟨max, n, on⟩ :: tail, rest⟩, []⟩ ann demoted).state = demoted := by
  have hf : follows demoted ⟨⟨ann, 1, true⟩ :: ⟨max, n, on⟩ :: tail, rest⟩ = true := rfl
  have hr : respects demoted.admins (⟨ann, 1, true⟩ :: ⟨max, n, on⟩ :: tail) ann = true := rfl
  have ht : take ⟨⟨⟨ann, 1, true⟩ :: ⟨max, n, on⟩ :: tail, rest⟩, []⟩ ann demoted
      = (⟨demoted, []⟩, true) := by
    simp only [take, hf, hr]; rfl
  simp only [receive, ht]; rfl

/-! ## What an administrator did is taken from them alone -/

theorem kept_same : ∀ (r : Nat) (old new : List Admin), kept r old new = true →
    ∀ (i : Nat) (was : Admin), i < r → old[i]? = some was →
      ∃ is, new[i]? = some is ∧ is.id = was.id ∧ is.changes = was.changes ∧
        (was.active = true → is.active = true)
  | 0, _, _, _, _, _, hi, _ => by omega
  | _ + 1, [], _, _, _, _, _, h => by simp at h
  | _ + 1, _ :: _, [], hk, _, _, _, _ => by simp [kept] at hk
  | r + 1, w :: old, n :: new, hk, i, was, hi, h => by
    simp only [kept] at hk
    split at hk
    · rename_i hc
      simp only [Bool.and_eq_true, beq_iff_eq, Bool.or_eq_true, Bool.not_eq_true'] at hc
      cases i with
      | zero =>
        simp only [List.getElem?_cons_zero, Option.some.injEq] at h
        subst h
        refine ⟨n, rfl, hc.1.1, hc.1.2, fun ha => ?_⟩
        rcases hc.2 with h | h
        · exact h
        · rw [ha] at h; cases h
      | succ i =>
        simp only [List.getElem?_cons_succ] at h ⊢
        exact kept_same r old new hk i was (by omega) h
    · cases hk

/-- A state that is taken leaves every administrator named before its sender
with the ID, the number of changes and the role that they had: nobody tells
of a change for another, nor takes the role from someone named before. -/
theorem not_for_another (g : Group) (who r : Nat) (s : State)
    (taken : (take g who s).2 = true) (rank_of : rank g.state.admins who = some r)
    (i : Nat) (was : Admin) (before : i < r) (named : g.state.admins[i]? = some was) :
    ∃ is, s.admins[i]? = some is ∧ is.id = was.id ∧ is.changes = was.changes ∧
      (was.active = true → is.active = true) := by
  have hk : kept r g.state.admins s.admins = true := by
    unfold take at taken
    cases hf : follows s g.state
    · simp [hf] at taken
    · cases hr : respects s.admins g.state.admins who
      · simp only [hf, hr, Bool.not_true, Bool.false_eq_true, ↓reduceIte, Bool.not_false] at taken
        split at taken
        · cases taken
        · split at taken <;> cases taken
      · simpa only [respects, rank_of] using hr
  exact kept_same r _ _ hk i was before named

theorem respects_first {a : Admin} {l new : List Admin} {who : Nat} (ha : a.active = true)
    (hw : who ≠ a.id) (h : respects new (a :: l) who = true) : ∃ l', new = a :: l' := by
  unfold respects at h
  have hne : (a.id == who) = false := by simpa using Ne.symm hw
  simp only [rank, ha, hne, Bool.and_false, Bool.false_eq_true, ↓reduceIte] at h
  cases hl : rank l who with
  | none => simp [hl] at h
  | some r =>
    simp only [hl, Option.map_some] at h
    have hs := kept_same (r + 1) (a :: l) new h 0 a (by omega) rfl
    obtain ⟨is, h0, h1, h2, h3⟩ := hs
    cases new with
    | nil => simp at h0
    | cons n new =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at h0
      subst h0
      refine ⟨new, ?_⟩
      have h3 := h3 ha
      cases n; cases a; simp_all

/-- The first administrator runs the group, and nothing waits from them. -/
def First (a : Admin) (g : Group) : Prop :=
  (∃ l, g.state.admins = a :: l) ∧ ∀ e ∈ g.early, e.1 ≠ a.id

theorem take_first {a : Admin} (ha : a.active = true) {g : Group} (hg : First a g)
    {who : Nat} (hw : who ≠ a.id) (s : State) : First a (take g who s).1 := by
  obtain ⟨⟨l, hl⟩, he⟩ := hg
  unfold take
  cases hf : follows s g.state
  · exact ⟨⟨l, hl⟩, he⟩
  · cases hr : respects s.admins g.state.admins who
    · simp only [Bool.not_true, Bool.false_eq_true, ↓reduceIte, Bool.not_false]
      split
      · refine ⟨⟨l, hl⟩, fun e h => ?_⟩
        rcases List.mem_append.mp h with h | h
        · exact he e h
        · rw [List.mem_singleton.mp h]; exact hw
      · split
        · refine ⟨⟨l, hl⟩, fun e h => ?_⟩
          rcases List.mem_append.mp h with h | h
          · exact he e (List.mem_of_mem_erase h)
          · rw [List.mem_singleton.mp h]; exact hw
        · exact ⟨⟨l, hl⟩, he⟩
    · rw [hl] at hr
      exact ⟨respects_first ha hw hr, he⟩

theorem settle_first {a : Admin} (ha : a.active = true) (n : Nat) {g : Group} (hg : First a g) :
    First a (settle n g) := by
  induction n generalizing g with
  | zero => exact hg
  | succ n ih =>
    unfold settle
    dsimp only
    have sub : ∀ e ∈ g.early.filter (fun e => follows e.2 g.state), e.1 ≠ a.id :=
      fun e h => hg.2 e (List.mem_filter.mp h).1
    split
    · exact ⟨hg.1, sub⟩
    · rename_i e hfind
      have rest : First a { g with early := (g.early.filter (fun e => follows e.2 g.state)).erase e } :=
        ⟨hg.1, fun x h => sub x (List.mem_of_mem_erase h)⟩
      exact ih (take_first ha rest (sub e (List.mem_of_find?_eq_some hfind)) _)

theorem receive_first {a : Admin} (ha : a.active = true) {g : Group} (hg : First a g)
    {who : Nat} (hw : who ≠ a.id) (s : State) : First a (receive g who s) := by
  unfold receive
  have h := take_first ha hg hw s
  cases ht : take g who s with
  | mk g' taken =>
    rw [ht] at h
    cases taken
    · exact h
    · exact settle_first ha _ h

/-- Whatever those named after the first administrator tell a member, in any
order and any number of times, the first one still runs the group for that
member, with the changes that they made and no other: the role is not taken
from them, and no change is told for them. -/
theorem first_stays (a : Admin) (l : List Admin) (rest : Nat) (runs : a.active = true)
    (told : List (Nat × State)) (others : ∀ t ∈ told, t.1 ≠ a.id) :
    ∃ l', (hear ⟨⟨a :: l, rest⟩, []⟩ told).state.admins = a :: l' := by
  have h : ∀ (told : List (Nat × State)) (g : Group), First a g → (∀ t ∈ told, t.1 ≠ a.id) →
      First a (hear g told) := by
    intro told
    induction told with
    | nil => exact fun g hg _ => hg
    | cons t told ih =>
      intro g hg ho
      exact ih _ (receive_first runs hg (ho t (List.mem_cons_self ..)) t.2)
        (fun x hx => ho x (List.mem_cons_of_mem _ hx))
  exact (h told _ ⟨⟨l, rfl⟩, fun _ h => by cases h⟩ others).1

theorem settle_stuck (n : Nat) (g : Group)
    (h : ∀ e ∈ g.early, respects e.2.admins g.state.admins e.1 = false) :
    (settle n g).state = g.state := by
  cases n with
  | zero => rfl
  | succ n =>
    unfold settle
    dsimp only
    split
    · rfl
    · rename_i e hfind
      have hm := (List.mem_filter.mp (List.mem_of_find?_eq_some hfind)).1
      have := List.find?_some hfind
      rw [h e hm] at this
      cases this

theorem receive_ignored (g : Group) (who : Nat) (s : State) (hf : follows s g.state = false) :
    receive g who s = g := by
  simp [receive, take, hf]

theorem receive_taken (g : Group) (who : Nat) (s : State) (hf : follows s g.state = true)
    (hr : respects s.admins g.state.admins who = true) :
    receive g who s = settle (g.early.length + 1) { g with state := s } := by
  simp [receive, take, hf, hr]

theorem receive_waits (g : Group) (who : Nat) (s : State)
    (hr : respects s.admins g.state.admins who = false) :
    (receive g who s).state = g.state ∧
      ∀ e ∈ (receive g who s).early, e ∈ g.early ∨ e = (who, s) := by
  unfold receive take
  cases hf : follows s g.state
  · exact ⟨rfl, fun e h => Or.inl h⟩
  · simp only [hr, Bool.not_true, Bool.false_eq_true, ↓reduceIte, Bool.not_false]
    split
    · refine ⟨rfl, fun e h => ?_⟩
      rcases List.mem_append.mp h with h | h
      · exact Or.inl h
      · exact Or.inr (List.mem_singleton.mp h)
    · split
      · refine ⟨rfl, fun e h => ?_⟩
        rcases List.mem_append.mp h with h | h
        · exact Or.inl (List.mem_of_mem_erase h)
        · exact Or.inr (List.mem_singleton.mp h)
      · exact ⟨rfl, fun e h => Or.inl h⟩

/-- Ann takes the role from Max. Whatever Max tells a member, before or after
the member hears of it, the member ends with the demotion: two members who
were told the same things agree, in whatever order. -/
theorem demotion_prevails (s : State) :
    (hear start [(max, s), (ann, demoted)]).state = demoted ∧
    (hear start [(ann, demoted), (max, s)]).state = demoted := by
  have none_of_max : respects s.admins demoted.admins max = false := rfl
  constructor
  · show (receive (receive start max s) ann demoted).state = demoted
    cases hf : follows s start.state
    · rw [receive_ignored _ _ _ hf]; rfl
    · cases hr : respects s.admins start.state.admins max
      · obtain ⟨hs, he⟩ := receive_waits start max s hr
        have hf' : follows demoted (receive start max s).state = true := by rw [hs]; rfl
        have hr' : respects demoted.admins (receive start max s).state.admins ann = true := by
          rw [hs]; rfl
        rw [receive_taken _ _ _ hf' hr']
        rw [settle_stuck]
        intro e h
        rcases he e h with h | h
        · cases h
        · rw [h]; exact none_of_max
      · obtain ⟨l, hl⟩ := respects_first (a := ⟨ann, 1, true⟩) rfl (by decide) hr
        rw [receive_taken _ _ _ hf hr]
        have h1 : settle (start.early.length + 1) { start with state := s } = ⟨s, []⟩ := by
          simp [settle, start]
        rw [h1]
        have hf' : follows demoted s = true := by
          rw [follows_iff, hl]
          exact Or.inl rfl
        have hr' : respects demoted.admins s.admins ann = true := by rw [hl]; rfl
        rw [receive_taken _ _ _ hf' hr']
        exact settle_stuck _ _ (fun _ h => by cases h)
  · show (receive (receive start ann demoted) max s).state = demoted
    have h1 : receive start ann demoted = ⟨demoted, []⟩ := by decide
    rw [h1]
    exact (receive_waits _ max s none_of_max).1

/-- What Max may tell instead of hearing: that Ann left, by a third change. -/
def claimed : State := ⟨[⟨ann, 3, false⟩, ⟨max, 1, true⟩], 0⟩

/-- Ann's next change, made from the demotion. -/
def next : State := ⟨[⟨ann, 3, true⟩, ⟨max, 0, false⟩], 1⟩

/-- The same on an example: a state in which Ann would have left, told by Max,
is taken by nobody, in no order, and what Ann does next is taken by all. -/
theorem told_for_another :
    (hear start [(max, claimed)]).state = start.state ∧
    (hear start [(max, claimed), (ann, demoted)]).state = demoted ∧
    (hear start [(ann, demoted), (max, claimed)]).state = demoted ∧
    (hear start [(max, claimed), (ann, demoted), (ann, next)]).state = next ∧
    (hear start [(ann, demoted), (max, claimed), (ann, next)]).state = next := by
  decide

/-- Ann changes the group, and Max changes it again from what she made. -/
def renamed : State := ⟨[⟨ann, 2, true⟩, ⟨max, 0, true⟩], 5⟩
def built : State := ⟨[⟨ann, 2, true⟩, ⟨max, 1, true⟩], 6⟩

/-- A member who is told Max's state before Ann's does not take from Max
that Ann made a change: the state waits for hers, and is kept then. -/
theorem built_on_unseen_waits :
    (hear start [(max, built)]).state = start.state ∧
    (hear start [(max, built), (ann, renamed)]).state = built ∧
    (hear start [(ann, renamed), (max, built)]).state = built := by
  decide

/-! ## States that wait

Ann names Dan (3), who then changes the group twice. -/

def dan : Nat := 3
def alone : Group := ⟨⟨[⟨ann, 1, true⟩], 0⟩, []⟩
def named : State := ⟨[⟨ann, 2, true⟩, ⟨dan, 0, true⟩], 0⟩
def first : State := ⟨[⟨ann, 2, true⟩, ⟨dan, 1, true⟩], 0⟩
def second : State := ⟨[⟨ann, 2, true⟩, ⟨dan, 2, true⟩], 0⟩

/-- States that come before the one that names their sender wait for it, one
for each sender: the one that follows the others. A member who is handed
Dan's two changes in the wrong order, before hearing that Ann named him, ends
with the second all the same. -/
theorem early_keeps_the_later :
    (hear alone [(ann, named), (dan, first), (dan, second)]).state = second ∧
    (hear alone [(dan, first), (dan, second), (ann, named)]).state = second ∧
    (hear alone [(dan, second), (dan, first), (ann, named)]).state = second := by
  decide

end Clos.Changes
