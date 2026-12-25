import Hearth.Client.Funs

/-! The administrators of a group (`crates/client/src/admins.rs`). -/

open Aeneas Aeneas.Std Result hearth_client

namespace hearth_client.admins

abbrev Id := Array U8 32#usize

/-! ## Which of two lists replaces the other -/

/-- By id, then by how many changes, then by whether they still are one. -/
def order1 : Admin → Admin → Ordering :=
  compareLex (fun a b => List.compareLex (compareOn (UScalar.val (ty := .U8))) a.id.val b.id.val)
    (compareLex (compareOn (·.changes.val)) (compareOn (·.active)))

/-- The first administrator in whom the lists differ decides. -/
def order : List Admin → List Admin → Ordering := List.compareLex order1

instance : Std.TransCmp (fun a b : Admin =>
    List.compareLex (compareOn (UScalar.val (ty := .U8))) a.id.val b.id.val) where
  eq_swap := Std.OrientedCmp.eq_swap (cmp := List.compareLex (compareOn (UScalar.val (ty := .U8))))
  isLE_trans := Std.TransCmp.isLE_trans
    (cmp := List.compareLex (compareOn (UScalar.val (ty := .U8))))

instance : Std.TransCmp order1 := by unfold order1; infer_instance

instance : Std.LawfulEqCmp (compareOn (UScalar.val (ty := .U8))) where
  compare_self := by simp [compareOn]
  eq_of_compare h := by
    simp only [compareOn, Nat.compare_eq_eq] at h; exact UScalar.eq_of_val_eq h

instance : Std.LawfulEqCmp order1 where
  compare_self := Std.ReflCmp.compare_self
  eq_of_compare {a b} h := by
    simp only [order1, compareLex_eq_eq] at h
    obtain ⟨h1, h2, h3⟩ := h
    have h1 : a.id = b.id := (Array.eq_iff _ _).mpr (Std.LawfulEqCmp.eq_of_compare
      (cmp := List.compareLex (compareOn (UScalar.val (ty := .U8)))) h1)
    have h2 := UScalar.eq_of_val_eq (Nat.compare_eq_eq.mp h2)
    have h3 := Std.LawfulEqCmp.eq_of_compare (cmp := (Ord.compare : Bool → Bool → Ordering)) h3
    cases a; cases b; simp_all

instance : Std.TransCmp order := by unfold order; infer_instance
instance : Std.LawfulEqCmp order := by unfold order; infer_instance

theorem cmpLists_eq {T : Type} (cmp : T → T → Result Ordering) (f : T → T → Ordering)
    (h : ∀ a b, cmp a b = ok (f a b)) (l m : List T) :
    cmpLists cmp l m = ok (List.compareLex f l m) := by
  induction l generalizing m with
  | nil => cases m <;> simp [cmpLists, List.compareLex_nil_nil, List.compareLex_nil_cons]
  | cons a l ih =>
    cases m with
    | nil => simp [cmpLists, List.compareLex_cons_nil]
    | cons b m =>
      rw [cmpLists, h, List.compareLex_cons_cons]
      cases f a b <;> simp [ih]

/-- `compare` never fails, and is this order. -/
theorem compare_eq (a b : Slice Admin) : compare a b = ok (order a.val b.val) := by
  unfold compare Slice.Insts.CoreCmpOrd.cmp order
  apply cmpLists_eq
  intro a b
  show Admin.Insts.CoreCmpOrd.cmp a b = _
  unfold Admin.Insts.CoreCmpOrd.cmp Array.Insts.CoreCmpOrd.cmp
  rw [cmpLists_eq core.cmp.OrdU8.cmp (compareOn (UScalar.val (ty := .U8))) (fun _ _ => rfl)]
  simp only [bind_ok, order1, compareLex]
  cases List.compareLex (compareOn (UScalar.val (ty := .U8))) a.id.val b.id.val <;>
    simp only [Ordering.then, lift, bind_ok, core.cmp.impls.OrdU64.cmp, compareOn]
  cases Ord.compare a.changes.val b.changes.val <;>
    simp [Bool.Insts.CoreCmpOrd.cmp]

/-- What someone keeps who has `kept` and hears of `s`. -/
def hear (kept s : List Admin) : List Admin := if order s kept = .gt then s else kept

theorem hear_comm (k a b : List Admin) : hear (hear k a) b = hear (hear k b) a := by
  have tr : ∀ x y z, order x y = .gt → order y z = .gt → order x z = .gt :=
    fun _ _ _ => Std.TransCmp.gt_trans
  have sw : ∀ x y, order x y = .gt ↔ order y x = .lt := fun _ _ => Std.OrientedCmp.gt_iff_lt
  have eq : ∀ x y, order x y = .eq → x = y := fun _ _ => Std.LawfulEqCmp.eq_of_compare
  have cs : ∀ x y, order x y = .gt ∨ order y x = .gt ∨ x = y := by
    intro x y
    cases h : order x y
    · exact Or.inr (Or.inl ((sw _ _).mpr h))
    · exact Or.inr (Or.inr (eq _ _ h))
    · exact Or.inl rfl
  have irr : ∀ x, order x x ≠ .gt := by
    intro x; rw [Std.ReflCmp.compare_self (cmp := order)]; decide
  unfold hear
  grind

/-- Everyone ends with the same administrators, whatever the order in which
they hear of the lists. -/
theorem converge (k : List Admin) {l m : List (List Admin)} (h : l.Perm m) :
    l.foldl hear k = m.foldl hear k :=
  h.foldl_eq' (fun a _ b _ k => hear_comm k a b) k

/-! ## Who is where -/

theorem same_id (a b : Id) :
    core.array.equality.PartialEqArray.eq core.cmp.PartialEqU8 a b = ok (decide (a = b)) := by
  have key : ∀ l m : List U8, l.length = m.length →
      List.allM (fun (x, y) => do let b ← core.cmp.PartialEqU8.ne x y; ok (¬ b)) (List.zip l m)
        = ok (decide (l = m)) := by
    intro l
    induction l with
    | nil => intro m h; cases m <;> simp_all; rfl
    | cons x l ih =>
      intro m h
      cases m with
      | nil => simp at h
      | cons y m =>
        simp only [List.length_cons, Nat.add_right_cancel_iff] at h
        rw [List.zip_cons_cons, List.allM, ih m h]
        by_cases hxy : x = y <;> simp [hxy]
        rfl
  unfold core.array.equality.PartialEqArray.eq
  have hl : a.length = b.length := by simp
  rw [ite_eq_left hl]
  refine (key a.val b.val (by simp)).trans ?_
  simp only [Array.eq_iff]

/-- The place of `id` in the list, if there. -/
def placeOf (l : List Admin) (id : Id) : Option ℕ := l.findIdx? (·.id = id)

/-- The same, for an administrator who still is one. -/
def rankOf (l : List Admin) (id : Id) : Option ℕ := l.findIdx? (fun a => a.active && a.id = id)

theorem findFrom_eq (inst : core.ops.function.FnMut Id Admin Bool) (id : Id)
    (p : Admin → Bool) (h : ∀ a, inst.call_mut id a = ok (p a, id)) (l : List Admin) :
    findFrom inst id l = ok (l.findIdx? p) := by
  induction l with
  | nil => rfl
  | cons a l ih =>
    rw [findFrom, h, List.findIdx?_cons]
    simp only [bind_ok, uncurry_apply_pair, ih]
    cases p a <;> simp

theorem position_eq (inst : core.ops.function.FnMut Id Admin Bool) (id : Id)
    (p : Admin → Bool) (h : ∀ a, inst.call_mut id a = ok (p a, id)) (s : Slice Admin) :
    ∃ o it, core.slice.iter.Iter.Insts.CoreIterTraitsIteratorIteratorSharedAT.position
      inst ⟨s, 0⟩ id = ok (o, it) ∧ o.map UScalar.val = s.val.findIdx? p := by
  unfold core.slice.iter.Iter.Insts.CoreIterTraitsIteratorIteratorSharedAT.position
  rw [List.drop_zero, findFrom_eq inst id p h, bind_ok]
  cases hf : s.val.findIdx? p with
  | none => exact ⟨none, _, rfl, rfl⟩
  | some n =>
    have hn : n < s.val.length := (List.findIdx?_eq_some_iff_getElem.mp hf).1
    have hm := s.property
    have ht := UScalar.tryMkOpt_eq .Usize n
    simp only [UScalar.tryMk]
    cases e : UScalar.tryMkOpt .Usize n with
    | some i =>
      rw [e] at ht
      simp only [ofOption, bind_ok]
      exact ⟨some i, _, rfl, by simp [ht.1]⟩
    | none => rw [e] at ht; exfalso; apply ht; simp only [UScalar.inBounds]; scalar_tac

theorem rank_eq (s : Slice Admin) (id : Id) :
    ∃ o, rank s id = ok o ∧ o.map UScalar.val = rankOf s.val id := by
  obtain ⟨o, it, e, h⟩ := position_eq
    rank.closure.Insts.CoreOpsFunctionFnMutTupleShared2AdminBool id
    (fun a => a.active && a.id = id) (by
      intro a
      simp only [rank.closure.Insts.CoreOpsFunctionFnMutTupleShared2AdminBool.call_mut, same_id]
      cases a.active <;> simp) s
  refine ⟨o, ?_, h⟩
  unfold rank core.slice.Slice.iter
  simp only [bind_ok, e, uncurry_apply_pair]

theorem place_eq (s : Slice Admin) (id : Id) :
    ∃ o, place s id = ok o ∧ o.map UScalar.val = placeOf s.val id := by
  obtain ⟨o, it, e, h⟩ := position_eq
    place.closure.Insts.CoreOpsFunctionFnMutTupleShared2AdminBool id
    (fun a => a.id = id) (by
      intro a
      simp only [place.closure.Insts.CoreOpsFunctionFnMutTupleShared2AdminBool.call_mut, same_id,
        bind_ok]) s
  refine ⟨o, ?_, h⟩
  unfold place core.slice.Slice.iter
  simp only [bind_ok, e, uncurry_apply_pair]

/-! ## Who may make which list of another -/

/-- The administrator at `i` is still there, with as many changes. -/
def Kept (new old : List Admin) (i : ℕ) : Prop :=
  ∃ is was, new[i]? = some is ∧ old[i]? = some was ∧
    is.id = was.id ∧ is.changes = was.changes ∧ (was.active → is.active)

/-- The list tells of another change by the administrator at `i`. -/
def Newer (new old : List Admin) (i : ℕ) : Prop :=
  ∃ is was, new[i]? = some is ∧ old[i]? = some was ∧
    is.id = was.id ∧ was.changes.val < is.changes.val

/-- What the loop of `respects` does with one administrator. -/
theorem respects_loop_step (new s : Slice Admin) (k k1 : Usize) (hk1 : k + 1#usize = ok k1)
    (was : Admin) (hw : s.val[k.val]? = some was) :
    respects_loop ⟨⟨s, k.val⟩, k⟩ new =
      match new.val[k.val]? with
      | none => ok false
      | some is =>
        if is.id = was.id then
          if was.changes.val < is.changes.val then ok true
          else if is.changes = was.changes ∧ (was.active → is.active) then
            respects_loop ⟨⟨s, k.val + 1⟩, k1⟩ new
          else ok false
        else ok false := by
  obtain ⟨hlt, hw⟩ := List.getElem?_eq_some_iff.mp hw
  have hnext : core.slice.iter.IteratorSliceIter.next ⟨s, k.val⟩
      = ok (some was, ⟨s, k.val + 1⟩) := by
    unfold core.slice.iter.IteratorSliceIter.next
    have : k.val < s.len.val := by simpa using hlt
    rw [dite_eq_left this, ← hw]; rfl
  have hget : core.slice.Slice.get (core.slice.index.SliceIndexUsizeSlice Admin) new k
      = ok new.val[k.val]? := rfl
  rw [respects_loop]
  simp only [core.iter.adapters.enumerate.IteratorEnumerate.next, hnext, bind_ok,
    uncurry_apply_pair, hk1, hget]
  cases new.val[k.val]? with
  | none => rfl
  | some is =>
    simp only [same_id, bind_ok, decide_eq_true_eq]
    by_cases h1 : is.id = was.id
    · simp only [h1, ↓reduceIte]
      by_cases h2 : was.changes.val < is.changes.val
      · have : is.changes > was.changes := h2
        rw [ite_eq_left this, ite_eq_left h2]
      · have : ¬ is.changes > was.changes := h2
        rw [ite_eq_right this, ite_eq_right h2]
        by_cases h3 : is.changes = was.changes
        · have : (is.active ≥ was.active) ↔ (was.active → is.active) := by
            cases is.active <;> cases was.active <;> decide
          simp only [h3, ↓reduceIte, this, true_and]
        · simp only [h3, ↓reduceIte, false_and]
    · simp only [h1, ↓reduceIte]

theorem respects_loop_spec (new s : Slice Admin) (k : Usize) (hk : k.val ≤ s.val.length) :
    ∃ b, respects_loop ⟨⟨s, k.val⟩, k⟩ new = ok b ∧
      (b = true ↔ (∃ j, k.val ≤ j ∧ j < s.val.length ∧ Newer new.val s.val j ∧
          ∀ i, k.val ≤ i → i < j → Kept new.val s.val i) ∨
        ∀ i, k.val ≤ i → i < s.val.length → Kept new.val s.val i) := by
  generalize hd : s.val.length - k.val = d
  induction d generalizing k with
  | zero =>
    refine ⟨true, ?_, by simp only [true_iff]; right; intro i h1 h2; omega⟩
    have hnext : core.slice.iter.IteratorSliceIter.next ⟨s, k.val⟩ = ok (none, ⟨s, k.val⟩) := by
      unfold core.slice.iter.IteratorSliceIter.next
      have : ¬ k.val < s.len.val := by simp; omega
      rw [dite_eq_right this]
    rw [respects_loop]
    simp only [core.iter.adapters.enumerate.IteratorEnumerate.next, hnext, bind_ok,
      uncurry_apply_pair]
  | succ d ih =>
    have hlt : k.val < s.val.length := by omega
    have hmax := s.property
    obtain ⟨k1, ek, hk1⟩ : ∃ k1, k + 1#usize = ok k1 ∧ k1.val = k.val + 1 := by
      have := UScalar.add_spec (x := k) (y := 1#usize) (by scalar_tac)
      cases e : k + 1#usize <;> simp_all
    obtain ⟨b, eb, hb⟩ := ih k1 (by omega) (by omega)
    rw [hk1] at eb hb
    have hwas : s.val[k.val]? = some s.val[k.val] := List.getElem?_eq_getElem hlt
    rw [respects_loop_step new s k k1 ek _ hwas]
    generalize s.val[k.val] = was at hwas
    -- what `k` alone decides, and what is left to those after
    have after : ∀ P : ℕ → Prop, P k.val →
        ((∀ i, k.val ≤ i → i < s.val.length → P i) ↔
          ∀ i, k.val + 1 ≤ i → i < s.val.length → P i) := by
      intro P hP
      refine ⟨fun h i h1 h2 => h i (by omega) h2, fun h i h1 h2 => ?_⟩
      rcases Nat.eq_or_lt_of_le h1 with rfl | h3
      · exact hP
      · exact h i h3 h2
    cases his : new.val[k.val]? with
    | none =>
      refine ⟨false, rfl, ?_⟩
      have nk : ¬ Kept new.val s.val k.val := by rintro ⟨is, w, h, _⟩; simp [his] at h
      have nn : ¬ Newer new.val s.val k.val := by rintro ⟨is, w, h, _⟩; simp [his] at h
      simp only [Bool.false_eq_true, false_iff, not_or, not_exists, not_and, not_forall]
      refine ⟨fun j h1 h2 h3 => ?_, k.val, Nat.le_refl _, hlt, nk⟩
      rcases Nat.eq_or_lt_of_le h1 with rfl | h4
      · exact absurd h3 nn
      · exact ⟨k.val, Nat.le_refl _, h4, nk⟩
    | some is =>
      have kept : Kept new.val s.val k.val ↔
          is.id = was.id ∧ is.changes = was.changes ∧ (was.active → is.active) := by
        simp [Kept, his, hwas]
      have newer : Newer new.val s.val k.val ↔
          is.id = was.id ∧ was.changes.val < is.changes.val := by
        simp [Newer, his, hwas]
      have bad : ¬ Kept new.val s.val k.val → ¬ Newer new.val s.val k.val →
          ¬ ((∃ j, k.val ≤ j ∧ j < s.val.length ∧ Newer new.val s.val j ∧
            ∀ i, k.val ≤ i → i < j → Kept new.val s.val i) ∨
          ∀ i, k.val ≤ i → i < s.val.length → Kept new.val s.val i) := by
        rintro nk nn (⟨j, h1, h2, h3, h4⟩ | h)
        · rcases Nat.eq_or_lt_of_le h1 with rfl | h5
          · exact nn h3
          · exact nk (h4 k.val (Nat.le_refl _) h5)
        · exact nk (h k.val (Nat.le_refl _) hlt)
      by_cases h1 : is.id = was.id
      · by_cases h2 : was.changes.val < is.changes.val
        · refine ⟨true, by simp only [h1, h2, ↓reduceIte], ?_⟩
          simp only [true_iff]
          exact Or.inl ⟨k.val, Nat.le_refl _, hlt, newer.mpr ⟨h1, h2⟩, fun i _ _ => by omega⟩
        · by_cases h3 : is.changes = was.changes ∧ (was.active → is.active)
          · refine ⟨b, by simp only [h1, h2, ↓reduceIte]; rw [ite_eq_left h3]; exact eb, ?_⟩
            have hk : Kept new.val s.val k.val := kept.mpr ⟨h1, h3⟩
            have nn : ¬ Newer new.val s.val k.val := fun h => h2 (newer.mp h).2
            rw [hb, after _ hk]
            apply or_congr_left
            constructor
            · rintro ⟨j, h4, h5, h6, h7⟩
              refine ⟨j, by omega, h5, h6, fun i h8 h9 => ?_⟩
              rcases Nat.eq_or_lt_of_le h8 with rfl | h10
              · exact hk
              · exact h7 i h10 h9
            · rintro ⟨j, h4, h5, h6, h7⟩
              rcases Nat.eq_or_lt_of_le h4 with rfl | h8
              · exact absurd h6 nn
              · exact ⟨j, h8, h5, h6, fun i h9 h10 => h7 i (by omega) h10⟩
          · refine ⟨false, by simp only [h1, h2, ↓reduceIte]; rw [ite_eq_right h3], ?_⟩
            simp only [Bool.false_eq_true, false_iff]
            exact bad (fun h => h3 (kept.mp h).2) (fun h => h2 (newer.mp h).2)
      · refine ⟨false, by simp only [h1, ↓reduceIte], ?_⟩
        simp only [Bool.false_eq_true, false_iff]
        exact bad (fun h => h1 (kept.mp h).1) (fun h => h1 (newer.mp h).1)

/-- `respects` never fails. It accepts from an administrator of rank `r` the
lists that keep all those before them, or all those before one of them who made
another change since. -/
theorem respects_spec (new old : Slice Admin) (who : Id) :
    ∃ b, respects new old who = ok b ∧
      (b = true ↔ ∃ r, rankOf old.val who = some r ∧
        ((∃ j, j < r ∧ Newer new.val old.val j ∧ ∀ i, i < j → Kept new.val old.val i) ∨
          ∀ i, i < r → Kept new.val old.val i)) := by
  obtain ⟨o, eo, ho⟩ := rank_eq old who
  unfold respects
  simp only [eo, bind_ok]
  cases o with
  | none => exact ⟨false, rfl, by simp [← ho]⟩
  | some r =>
    simp only [Option.map_some] at ho
    have hr : r.val < old.val.length := (List.findIdx?_eq_some_iff_getElem.mp ho.symm).1
    have hs := core.slice.index.SliceIndexRangeToUsizeSlice.index.step_spec
      { «end» := r } old (by simp; omega)
    obtain ⟨s, es, hs, -⟩ : ∃ s, core.slice.index.SliceIndexRangeToUsizeSlice.index
        { «end» := r } old = ok s ∧ s.val = old.val.slice 0 r.val ∧ True := by
      cases e : core.slice.index.SliceIndexRangeToUsizeSlice.index { «end» := r } old <;>
        simp_all
    have hs : s.val = old.val.take r.val := by rw [hs]; simp [List.slice]
    have hl : s.val.length = r.val := by rw [hs, List.length_take]; omega
    obtain ⟨b, eb, hb⟩ := respects_loop_spec new s 0#usize (by simp)
    refine ⟨b, ?_, ?_⟩
    · simp only [Slice.index_SliceIndexRangeToUsizeSliceInst, es, bind_ok,
        core.slice.Slice.iter, core.iter.traits.iterator.Iterator.enumerate.trait_default,
        core.iter.traits.iterator.Iterator.enumerate.default]
      exact eb
    · have get : ∀ i, i < r.val → s.val[i]? = old.val[i]? := by
        intro i hi; rw [hs, List.getElem?_take_of_lt hi]
      have kept : ∀ i, i < r.val → (Kept new.val s.val i ↔ Kept new.val old.val i) := by
        intro i hi; simp only [Kept, get i hi]
      have newer : ∀ i, i < r.val → (Newer new.val s.val i ↔ Newer new.val old.val i) := by
        intro i hi; simp only [Newer, get i hi]
      rw [hb, hl, ← ho]
      constructor
      · rintro (⟨j, -, h1, h2, h3⟩ | h)
        · exact ⟨_, rfl, Or.inl ⟨j, h1, (newer j h1).mp h2,
            fun i hi => (kept i (by omega)).mp (h3 i (Nat.zero_le _) hi)⟩⟩
        · exact ⟨_, rfl, Or.inr fun i hi => (kept i hi).mp (h i (Nat.zero_le _) hi)⟩
      · rintro ⟨_, h, h'⟩
        cases h
        rcases h' with ⟨j, h1, h2, h3⟩ | h
        · exact Or.inl ⟨j, Nat.zero_le _, h1, (newer j h1).mpr h2,
            fun i _ hi => (kept i (by omega)).mpr (h3 i hi)⟩
        · exact Or.inr fun i _ hi => (kept i hi).mpr (h i hi)

/-- No one takes the role from an administrator named before them, unless
their list tells of another change by one of those. -/
theorem no_usurping (new old : Slice Admin) (who : Id) (r : ℕ)
    (h : respects new old who = ok true) (hr : rankOf old.val who = some r)
    (quiet : ∀ j, j < r → ¬ Newer new.val old.val j)
    (i : ℕ) (hi : i < r) (was : Admin) (hw : old.val[i]? = some was) (ha : was.active) :
    ∃ is, new.val[i]? = some is ∧ is.id = was.id ∧ is.active := by
  obtain ⟨b, e, hb⟩ := respects_spec new old who
  rw [h] at e
  obtain ⟨r', hr', h'⟩ := hb.mp (by simpa using e.symm)
  rw [hr] at hr'; cases hr'
  rcases h' with ⟨j, h1, h2, _⟩ | h'
  · exact absurd h2 (quiet j h1)
  · obtain ⟨is, w, h1, h2, h3, _, h4⟩ := h' i hi
    rw [hw] at h2; cases h2
    exact ⟨is, h1, h3, h4 ha⟩

/-- The limit of it: nothing proves such a change. A list by a later
administrator that tells of one by the first, who would have left, is
accepted. -/
theorem claimed_change (new old : Slice Admin) (who : Id) (r : ℕ)
    (hr : rankOf old.val who = some r) (h0 : 0 < r) (first is : Admin) (rest : List Admin)
    (ho : old.val = first :: rest) (hn : new.val = is :: rest)
    (hid : is.id = first.id) (hc : first.changes.val < is.changes.val) :
    respects new old who = ok true := by
  obtain ⟨b, e, hb⟩ := respects_spec new old who
  rw [e, hb.mpr ⟨r, hr, Or.inl ⟨0, h0, ⟨is, first, by simp [hn], by simp [ho], hid, hc⟩,
    fun i hi => absurd hi (Nat.not_lt_zero i)⟩⟩]

/-! ## A change always replaces what it was made from -/

theorem order1_self (a : Admin) : order1 a a = .eq := Std.ReflCmp.compare_self

/-- The first difference decides. -/
theorem order_gt (a b : List Admin) (i : ℕ) (x y : Admin)
    (same : ∀ j, j < i → a[j]? = b[j]?) (hx : a[i]? = some x) (hy : b[i]? = some y)
    (h : order1 x y = .gt) : order a b = .gt := by
  induction i generalizing a b with
  | zero =>
    cases a <;> cases b <;> simp at hx hy
    subst hx hy; rw [order, List.compareLex_cons_cons, h]; rfl
  | succ i ih =>
    cases a with
    | nil => simp at hx
    | cons a l =>
      cases b with
      | nil => simp at hy
      | cons b m =>
        have : a = b := by simpa using same 0 (by omega)
        subst this
        rw [order, List.compareLex_cons_cons, order1_self]
        exact ih l m (fun j hj => by simpa using same (j + 1) (by omega))
          (by simpa using hx) (by simpa using hy)

theorem order1_changes (x y : Admin) (hid : x.id = y.id) (h : y.changes.val < x.changes.val) :
    order1 x y = .gt := by
  unfold order1 compareLex
  dsimp only
  rw [hid, Std.ReflCmp.compare_self (cmp := List.compareLex (compareOn (UScalar.val (ty := .U8))))]
  simp only [Ordering.then, compareOn, Nat.compare_eq_gt.mpr h]

theorem order1_active (x y : Admin) (hid : x.id = y.id) (hc : x.changes = y.changes)
    (h1 : x.active = true) (h2 : y.active = false) : order1 x y = .gt := by
  unfold order1 compareLex
  dsimp only
  rw [hid, Std.ReflCmp.compare_self (cmp := List.compareLex (compareOn (UScalar.val (ty := .U8))))]
  simp only [Ordering.then, compareOn, hc, h1, h2, Nat.compare_eq_eq.mpr]
  rfl

theorem index_mut_eq (s : Slice Admin) (i : Usize) (hi : i.val < s.val.length) :
    Slice.index_mut_usize s i = ok (s.val[i.val], Slice.set s i) := by
  have h : s[i]? = some s.val[i.val] := List.getElem?_eq_getElem hi
  simp only [Slice.index_mut_usize, Slice.index_usize, h, bind_tc_ok]

theorem set_modify (s : Slice Admin) (i : Usize) (hi : i.val < s.val.length)
    (f : Admin → Admin) : (Slice.set s i (f s.val[i.val])).val = s.val.modify i.val f := by
  rw [Slice.set_val_eq]
  apply List.ext_getElem?
  intro j; rw [List.getElem?_modify, List.getElem?_set]
  grind

/-- `count` never fails: it changes how many changes `who` made. -/
theorem count_eq (s : Slice Admin) (who : Id) (n : U64) :
    ∃ s', count s who n = ok s' ∧ s'.val = match placeOf s.val who with
      | some i => s.val.modify i (fun a => { a with changes := n })
      | none => s.val := by
  obtain ⟨o, eo, ho⟩ := place_eq s who
  unfold count
  simp only [eo, bind_ok, ← ho]
  cases o with
  | none => exact ⟨s, rfl, rfl⟩
  | some i =>
    have hi : i.val < s.val.length := (List.findIdx?_eq_some_iff_getElem.mp ho.symm).1
    simp only [index_mut_eq s i hi, bind_ok, uncurry_apply_pair]
    exact ⟨_, rfl, set_modify s i hi (fun a => { a with changes := n })⟩

/-- `set` never fails while there is room: it names or removes `id`, whose
place does not change. -/
theorem set_eq (v : alloc.vec.Vec Admin) (id : Id) (active : Bool)
    (room : v.val.length < Usize.max) :
    ∃ b w, set v id active = ok (b, w) ∧ w.val = match placeOf v.val id with
      | some i => v.val.modify i (fun a => { a with active })
      | none => if active then v.val ++ [⟨id, 0#u64, active⟩] else v.val := by
  have hder : v.deref.val = v.val := by simp [alloc.vec.Vec.deref]
  obtain ⟨o, eo, ho⟩ := place_eq v.deref id
  rw [hder] at ho
  unfold set
  simp only [eo, bind_ok, ← ho]
  cases o with
  | none =>
    cases active with
    | false => exact ⟨false, v, rfl, rfl⟩
    | true =>
      generalize hx : (⟨id, 0#u64, true⟩ : Admin) = x
      obtain ⟨w, ew, hw⟩ : ∃ w, v.push x = ok w ∧ w.val = v.val ++ [x] := by
        have := alloc.vec.Vec.push_spec v x room
        cases e : v.push x <;> simp_all
      exact ⟨true, w, by simp only [↓reduceIte, ew, bind_ok], hw⟩
  | some i =>
    have hi : i.val < v.val.length := (List.findIdx?_eq_some_iff_getElem.mp ho.symm).1
    have e := index_mut_eq v.slice i hi
    have hm := set_modify v.slice i hi (fun a => { a with active })
    simp only [alloc.vec.Vec.index_mut, core.slice.index.Usize.index_mut, e, bind_tc_ok, pure,
      bind_ok]
    exact ⟨_, _, rfl, hm⟩

/-- `leave` fails only if they made as many changes as can be counted, which
`sensible` in `engine/groups.rs` rules out. -/
theorem leave_eq (s : Slice Admin) (who : Id)
    (room : ∀ a ∈ s.val, a.changes.val < U64.max) :
    ∃ s', leave s who = ok s' ∧ match rankOf s.val who with
      | none => s' = s
      | some i => ∃ was is, s.val[i]? = some was ∧ s'.val = s.val.set i is ∧
          is.id = was.id ∧ is.changes.val = was.changes.val + 1 ∧ is.active = false := by
  obtain ⟨o, eo, ho⟩ := rank_eq s who
  unfold leave
  simp only [eo, bind_ok, ← ho]
  cases o with
  | none => exact ⟨s, rfl, rfl⟩
  | some i =>
    have hi : i.val < s.val.length := (List.findIdx?_eq_some_iff_getElem.mp ho.symm).1
    have hr := room _ (List.getElem_mem hi)
    simp only [index_mut_eq s i hi, bind_ok, uncurry_apply_pair]
    generalize hs1 : Slice.set s i { s.val[i.val] with active := false } = s1
    have hv : s1.val = s.val.set i.val { s.val[i.val] with active := false } := by
      rw [← hs1, Slice.set_val_eq]
    have hi1 : i.val < s1.val.length := by rw [hv, List.length_set]; exact hi
    have hat : s1.val[i.val] = { s.val[i.val] with active := false } := by
      simp only [hv, List.getElem_set_self]
    have hu : Slice.index_usize s1 i = ok s1.val[i.val] := by
      have h : s1[i]? = some s1.val[i.val] := List.getElem?_eq_getElem hi1
      simp only [Slice.index_usize, h]
    obtain ⟨n, en, hn⟩ : ∃ n, s.val[i.val].changes + 1#u64 = ok n ∧
        n.val = s.val[i.val].changes.val + 1 := by
      have := UScalar.add_spec (x := s.val[i.val].changes) (y := 1#u64) (by scalar_tac)
      cases e : s.val[i.val].changes + 1#u64 <;> simp_all
    simp only [hu, index_mut_eq s1 i hi1, hat, bind_ok, en, uncurry_apply_pair]
    refine ⟨_, rfl, s.val[i.val], ⟨s.val[i.val].id, n, false⟩, List.getElem?_eq_getElem hi, ?_,
      rfl, hn, rfl⟩
    rw [Slice.set_val_eq, hv, List.set_set]

/-- An administrator who leaves makes a list that replaces the one they leave. -/
theorem leave_replaces (s : Slice Admin) (who : Id) (r : ℕ) (hr : rankOf s.val who = some r)
    (room : ∀ a ∈ s.val, a.changes.val < U64.max) :
    ∃ s', leave s who = ok s' ∧ compare s' s = ok .gt := by
  obtain ⟨s', e, h⟩ := leave_eq s who room
  rw [hr] at h
  obtain ⟨was, is, h1, h2, h3, h4, _⟩ := h
  have hl := (List.getElem?_eq_some_iff.mp h1).1
  refine ⟨s', e, ?_⟩
  rw [compare_eq, order_gt _ _ r is was _ _ h1 (order1_changes _ _ h3 (by omega))]
  · intro j hj; rw [h2, List.getElem?_set_ne (by omega)]
  · rw [h2, List.getElem?_set_self hl]

/-- Of two lists that name the same administrators up to rank `r`, the one
with more changes by that one, and none removed before them. -/
theorem outranks (l m : List Admin) (r : ℕ)
    (before : ∀ i, i < r → ∃ a b, l[i]? = some a ∧ m[i]? = some b ∧ b.id = a.id ∧
      b.changes = a.changes ∧ (a.active → b.active))
    (this : ∃ a b, l[r]? = some a ∧ m[r]? = some b ∧ b.id = a.id ∧
      a.changes.val < b.changes.val) :
    order m l = .gt ∧ ∀ i, i < r → Kept m l i := by
  refine ⟨?_, fun i hi => ?_⟩
  · by_cases h : ∃ i, i < r ∧ m[i]? ≠ l[i]?
    · classical
      obtain ⟨h1, h2⟩ := Nat.find_spec h
      have h3 := fun j hj => Nat.find_min h (m := j) hj
      generalize Nat.find h = i at h1 h2 h3
      obtain ⟨a, b, ha, hb, e1, e2, e3⟩ := before i h1
      refine order_gt m l i b a (fun j hj => ?_) hb ha ?_
      · have := h3 j hj; simp only [not_and, not_not] at this; exact this (by omega)
      · rw [ha, hb] at h2
        cases a; cases b; rename_i i1 c1 a1 i2 c2 a2
        simp only at e1 e2 e3; subst e1 e2
        cases a1 <;> cases a2 <;> simp at e3 h2
        exact order1_active _ _ rfl rfl rfl rfl
    · obtain ⟨a, b, ha, hb, e1, e2⟩ := this
      refine order_gt m l r b a (fun j hj => ?_) hb ha (order1_changes _ _ e1 e2)
      by_contra hne; exact h ⟨j, hj, hne⟩
  · obtain ⟨a, b, ha, hb, e1, e2, e3⟩ := before i hi
    exact ⟨b, a, hb, ha, e1, e2, e3⟩

/-- An administrator `me` names or removes `id`, whom they may overrule
(`GroupState::overrules`), and counts the change, as `Group::edit` does. The
list replaces the one it was made from, and whoever has that one accepts it. -/
theorem edit_replaces (v : alloc.vec.Vec Admin) (me id : Id) (active : Bool) (n : U64) (r : ℕ)
    (room : v.val.length < Usize.max) (once : (v.val.map (·.id)).Nodup)
    (hr : rankOf v.val me = some r)
    (may : ∀ j, rankOf v.val id = some j → r < j)
    (hn : ∀ a, v.val[r]? = some a → a.changes.val < n.val) :
    ∃ b w s, set v id active = ok (b, w) ∧ count w.deref me n = ok s ∧
      compare s v.deref = ok .gt ∧ respects s v.deref me = ok true := by
  have hder : ∀ w : alloc.vec.Vec Admin, w.deref.val = w.val := by simp [alloc.vec.Vec.deref]
  obtain ⟨b, w, ew, hw⟩ := set_eq v id active room
  obtain ⟨s, es, hs⟩ := count_eq w.deref me n
  refine ⟨b, w, s, ew, es, ?_⟩
  rw [hder] at hs
  generalize hl : v.val = l at *
  obtain ⟨hrl, hrp, -⟩ := List.findIdx?_eq_some_iff_getElem.mp hr
  simp only [Bool.and_eq_true, decide_eq_true_eq] at hrp
  -- the place of an id is the only one
  have unique : ∀ (i j : ℕ) (a c : Admin), l[i]? = some a → l[j]? = some c → a.id = c.id → i = j := by
    intro i j a c hi hj h
    have hi' := (List.getElem?_eq_some_iff.mp hi).1
    refine (List.Nodup.getElem?_inj (xs := l.map (·.id)) (by simpa using hi') once).mp ?_
    simp [hi, hj, h]
  -- `set` leaves each administrator where they are
  have at' : ∀ (i : ℕ) (a : Admin), l[i]? = some a → ∃ a', w.val[i]? = some a' ∧ a'.id = a.id ∧
      a'.changes = a.changes ∧ (a.active → a'.active ∨ a.id = id) := by
    intro i a hi
    have hi' := (List.getElem?_eq_some_iff.mp hi).1
    rw [hw]
    cases hp : placeOf l id with
    | none =>
      simp only
      split
      · exact ⟨a, by rw [List.getElem?_append_left hi']; exact hi, rfl, rfl, Or.inl⟩
      · exact ⟨a, hi, rfl, rfl, Or.inl⟩
    | some j =>
      obtain ⟨hj, hjp, -⟩ := List.findIdx?_eq_some_iff_getElem.mp hp
      simp only [decide_eq_true_eq] at hjp
      by_cases hij : j = i
      · subst hij
        rw [List.getElem?_eq_getElem hj, Option.some.injEq] at hi
        exact ⟨{ a with active }, by simp [hj, hi], rfl, rfl,
          fun _ => Or.inr (by rw [← hi]; exact hjp)⟩
      · exact ⟨a, by simp [hij, hi], rfl, rfl, Or.inl⟩
  have hme := List.getElem?_eq_getElem hrl
  -- so `count` finds `me` at their rank
  have hpl : placeOf w.val me = some r := by
    obtain ⟨a', h1, h2, -⟩ := at' r _ hme
    obtain ⟨h3, h4⟩ := List.getElem?_eq_some_iff.mp h1
    refine List.findIdx?_eq_some_iff_getElem.mpr ⟨h3, by simp [h4, h2, hrp.2], fun j hj => ?_⟩
    have hjl : j < l.length := by omega
    obtain ⟨b', g1, g2, -⟩ := at' j _ (List.getElem?_eq_getElem hjl)
    obtain ⟨g3, g4⟩ := List.getElem?_eq_some_iff.mp g1
    simp only [decide_eq_true_eq, g4, g2]
    intro h
    have := unique j r _ _ (List.getElem?_eq_getElem hjl) hme (h.trans hrp.2.symm)
    omega
  rw [hpl] at hs
  simp only at hs
  obtain ⟨gt, kept⟩ := outranks l s.val r (by
      intro i hi
      have hil : i < l.length := by omega
      obtain ⟨a', h1, h2, h3, h4⟩ := at' i _ (List.getElem?_eq_getElem hil)
      refine ⟨_, a', List.getElem?_eq_getElem hil, ?_, h2, h3, fun ha => ?_⟩
      · have : r ≠ i := by omega
        simp [hs, this, h1]
      · rcases h4 ha with h | h
        · exact h
        · exfalso
          have : rankOf l id = some i := by
            refine List.findIdx?_eq_some_iff_getElem.mpr ⟨hil, by simp [ha, h], fun j hj => ?_⟩
            have hjl : j < l.length := by omega
            simp only [Bool.and_eq_true, decide_eq_true_eq, not_and]
            intro _ h'
            have := unique j i _ _ (List.getElem?_eq_getElem hjl) (List.getElem?_eq_getElem hil)
              (h'.trans h.symm)
            omega
          have := may i this
          omega) (by
      obtain ⟨a', h1, h2, h3, -⟩ := at' r _ hme
      refine ⟨_, { a' with changes := n }, hme, ?_, h2, hn _ hme⟩
      rw [hs]; simp [h1])
  refine ⟨by rw [compare_eq, hder, hl, gt], ?_⟩
  obtain ⟨b, e, hb⟩ := respects_spec s v.deref me
  rw [hder, hl] at hb
  rw [e, hb.mpr ⟨r, hr, Or.inr kept⟩]

end hearth_client.admins
