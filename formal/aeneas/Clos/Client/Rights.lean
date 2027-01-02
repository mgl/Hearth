/-! # The roles that bots give

`crates/client/src/rights.rs` (`GroupState::gives`, `has_role`, `moderates`),
`crates/client/src/group.rs` (`GroupEdit::Grant`, `GroupEdit::GiveRole`) and
`crates/client/src/engine/wishes.rs` (`wished`, `grant`).

This file is not a translation of that code, whose state holds maps, sets and
strings that Aeneas does not translate: it is a model written by hand of what
these functions decide. IDs and roles are numbers; who holds which role is a
function.

A bot changes nothing by itself: it asks the administrators
(`DirectContent::Wish`), and one of them makes the change `Grant`, which every
member takes as any change of an administrator (`changes.pv`). What a
malicious bot can obtain is what `Grant` does, whatever it asks for and
however often:

- `grant_gives`: whoever holds a role afterwards held it before, or it is a
  role that an administrator left to bots, that does not moderate, and its
  holder is a member who is no bot;
- `grant_takes`: a role that someone holds no more was left to bots too;
- `no_new_moderator`: nobody moderates who did not before;
- `not_for_others`: a member who is no bot of the group obtains nothing by
  asking as one.

No library is imported, Mathlib included. -/

namespace Clos.Rights

/-- `rights::Role`, without its name and color. -/
structure Role where
  id : Nat
  moderates : Bool
  byBots : Bool

/-- `group::Wish`. -/
structure Wish where
  role : Nat
  member : Nat
  on : Bool

/-- What `GroupState` has that roles depend on. `admins` are those who run
the group now. -/
structure State where
  members : List Nat
  admins : List Nat
  bots : List Nat
  roles : List Role
  holds : Nat → Nat → Bool

/-- `GroupState::gives`. -/
def gives (s : State) (by_ : Nat) (w : Wish) : Bool :=
  match s.roles.find? (·.id == w.role) with
  | none => false
  | some role =>
    let left := role.byBots && !role.moderates && !s.bots.contains w.member
    s.members.contains w.member && (s.admins.contains by_ || s.bots.contains by_ && left)

/-- `GroupEdit::GiveRole`, applied by an administrator. -/
def giveRole (s : State) (w : Wish) : State :=
  if !s.members.contains w.member || !s.roles.any (·.id == w.role) then s
  else { s with holds := fun m r => if m == w.member && r == w.role then w.on else s.holds m r }

/-- `GroupEdit::Grant`: what `bot` asked for, as far as it may. -/
def grant (s : State) (bot : Nat) (wishes : List Wish) : State :=
  wishes.foldl (fun s w => if s.bots.contains bot && gives s bot w then giveRole s w else s) s

/-- `GroupState::has_role`, for a role that moderates. -/
def moderator (s : State) (who : Nat) : Bool :=
  s.roles.any (fun r => s.holds who r.id && r.moderates)

/-- A role that bots may give to `m`, and take back. -/
def Left (s : State) (m r : Nat) : Prop :=
  ∃ role, s.roles.find? (·.id == r) = some role ∧ role.byBots = true ∧ role.moderates = false ∧
    s.members.contains m = true ∧ s.bots.contains m = false

theorem giveRole_same (s : State) (w : Wish) :
    (giveRole s w).members = s.members ∧ (giveRole s w).admins = s.admins ∧
    (giveRole s w).bots = s.bots ∧ (giveRole s w).roles = s.roles := by
  unfold giveRole; split <;> simp

/-- One wish, from a bot that runs nothing: only a role left to bots moves. -/
theorem step (s : State) (bot : Nat) (w : Wish) (no_admin : s.admins.contains bot = false)
    (m r : Nat) :
    let s' := if s.bots.contains bot && gives s bot w then giveRole s w else s
    s'.holds m r = s.holds m r ∨ Left s m r := by
  dsimp only
  by_cases h : (s.bots.contains bot && gives s bot w) = true
  · rw [ite_eq_left h]
    unfold giveRole
    split
    · exact Or.inl rfl
    · by_cases hm : (m == w.member && r == w.role) = true
      · right
        simp only [Bool.and_eq_true, beq_iff_eq] at hm
        obtain ⟨rfl, rfl⟩ := hm
        simp only [Bool.and_eq_true] at h
        have hg := h.2
        unfold gives at hg
        split at hg
        · cases hg
        · rename_i role hrole
          simp only [no_admin, Bool.false_or, Bool.and_eq_true, Bool.not_eq_true'] at hg
          exact ⟨role, hrole, hg.2.2.1.1, hg.2.2.1.2, hg.1, hg.2.2.2⟩
      · left; simp only [hm, Bool.false_eq_true, ↓reduceIte]
  · rw [ite_eq_right h]; exact Or.inl rfl

theorem grant_holds (bot : Nat) (wishes : List Wish) (m r : Nat) :
    ∀ s : State, s.admins.contains bot = false →
      (grant s bot wishes).holds m r = s.holds m r ∨ Left s m r := by
  induction wishes with
  | nil => intro s _; exact Or.inl rfl
  | cons w ws ih =>
    intro s no_admin
    have same : ∀ w, (if s.bots.contains bot && gives s bot w then giveRole s w else s).members
          = s.members ∧
        (if s.bots.contains bot && gives s bot w then giveRole s w else s).admins = s.admins ∧
        (if s.bots.contains bot && gives s bot w then giveRole s w else s).bots = s.bots ∧
        (if s.bots.contains bot && gives s bot w then giveRole s w else s).roles = s.roles := by
      intro w; split
      · exact giveRole_same s w
      · exact ⟨rfl, rfl, rfl, rfl⟩
    obtain ⟨h1, h2, h3, h4⟩ := same w
    have next := ih (if s.bots.contains bot && gives s bot w then giveRole s w else s)
      (by rw [h2]; exact no_admin)
    have first := step s bot w no_admin m r
    dsimp only at first
    unfold grant at *
    rw [List.foldl_cons]
    rcases next with next | ⟨role, a, b, c, d, e⟩
    · rcases first with first | first
      · exact Or.inl (next.trans first)
      · exact Or.inr first
    · exact Or.inr ⟨role, by rw [← h4]; exact a, b, c, by rw [← h1]; exact d, by rw [← h3]; exact e⟩

/-- Whoever holds a role once an administrator did what a bot asked held it
before, or the role was left to bots, does not moderate, and its holder is a
member who is no bot. -/
theorem grant_gives (s : State) (bot : Nat) (wishes : List Wish)
    (no_admin : s.admins.contains bot = false) (m r : Nat)
    (h : (grant s bot wishes).holds m r = true) : s.holds m r = true ∨ Left s m r := by
  rcases grant_holds bot wishes m r s no_admin with e | l
  · exact Or.inl (e ▸ h)
  · exact Or.inr l

/-- A bot takes back only what was left to bots. -/
theorem grant_takes (s : State) (bot : Nat) (wishes : List Wish)
    (no_admin : s.admins.contains bot = false) (m r : Nat)
    (had : s.holds m r = true) (h : (grant s bot wishes).holds m r = false) : Left s m r := by
  rcases grant_holds bot wishes m r s no_admin with e | l
  · rw [e, had] at h; cases h
  · exact l

theorem grant_roles (bot : Nat) (wishes : List Wish) :
    ∀ s : State, (grant s bot wishes).roles = s.roles := by
  induction wishes with
  | nil => intro s; rfl
  | cons w ws ih =>
    intro s
    unfold grant at *
    rw [List.foldl_cons, ih]
    split
    · exact (giveRole_same s w).2.2.2
    · rfl

/-- Nobody moderates by the doing of a bot: the roles of a group have each
their id (`engine/groups.rs`, `sensible`; `GroupEdit::SetRole`). -/
theorem no_new_moderator (s : State) (bot : Nat) (wishes : List Wish)
    (no_admin : s.admins.contains bot = false)
    (one : ∀ a ∈ s.roles, ∀ b ∈ s.roles, a.id = b.id → a = b)
    (who : Nat) (h : moderator (grant s bot wishes) who = true) : moderator s who = true := by
  unfold moderator at *
  rw [grant_roles] at h
  rw [List.any_eq_true] at *
  obtain ⟨r, hr, h⟩ := h
  simp only [Bool.and_eq_true] at h
  refine ⟨r, hr, ?_⟩
  rcases grant_gives s bot wishes no_admin who r.id h.1 with held | ⟨role, found, _, quiet, _⟩
  · simp [held, h.2]
  · have hin := List.mem_of_find?_eq_some found
    have hid := List.find?_some found
    simp only [beq_iff_eq] at hid
    rw [one role hin r hr hid] at quiet
    rw [quiet] at h
    cases h.2

/-- Someone who is no bot of the group obtains nothing by asking as one:
`wished` and `Grant` both look. -/
theorem not_for_others (s : State) (who : Nat) (wishes : List Wish)
    (no_bot : s.bots.contains who = false) : ∀ m r,
    (grant s who wishes).holds m r = s.holds m r := by
  intro m r
  induction wishes with
  | nil => rfl
  | cons w ws ih =>
    unfold grant at *
    rw [List.foldl_cons]
    simp only [no_bot, Bool.false_and, Bool.false_eq_true, ↓reduceIte]
    exact ih

end Clos.Rights
