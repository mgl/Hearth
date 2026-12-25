import Hearth.Client.Funs

/-! The messages already taken (`crates/client/src/seen.rs`): a message is
taken once, until 20,000 others came after it. -/

open Aeneas Aeneas.Std Result hearth_client

namespace hearth_client.seen

abbrev Id := Array U8 16#usize

/-- The last 20,000 of a list. -/
def last (l : List Id) : List Id := l.drop (l.length - 20000)

/-- The queue and the set hold the same ids, each once, 20,000 at most. -/
structure Good (s : Seen) : Prop where
  same : s.set.elems = { x | x ∈ s.ids.elems.val }
  once : s.ids.elems.val.Nodup
  few : s.ids.elems.val.length ≤ 20000

/-- Nothing seen yet. -/
theorem good_empty : Good ⟨⟨alloc.vec.Vec.new Id⟩, ⟨∅⟩⟩ := by
  constructor <;> simp [alloc.vec.Vec.new]

theorem contains_spec (s : Seen) (id : Id) (h : Good s) :
    contains s id ⦃ b => b = true ↔ id ∈ s.ids.elems.val ⦄ := by
  unfold contains std.collections.hash.set.HashSet.contains
  simp [h.same, core.borrow.Borrow.Blanket.borrow]

/-- What `mark` does, when nothing goes wrong; and nothing does. -/
theorem mark_spec (s : Seen) (id : Id) (h : Good s) :
    ∃ fresh s', mark s id = ok (fresh, s') ∧ Good s' ∧
      (fresh = true ↔ id ∉ s.ids.elems.val) ∧
      s'.ids.elems.val =
        if id ∈ s.ids.elems.val then s.ids.elems.val else last (s.ids.elems.val ++ [id]) := by
  obtain ⟨same, once, few⟩ := h
  unfold mark std.collections.hash.set.HashSet.insert
  have hin : id ∈ s.set.elems ↔ id ∈ s.ids.elems.val := by rw [same]; rfl
  classical
  by_cases hid : id ∈ s.ids.elems.val
  · have hn : ¬ (id ∉ s.set.elems) := by rw [hin]; exact not_not_intro hid
    rw [decide_eq_false hn]
    refine ⟨false, ⟨s.ids, ⟨s.set.elems ∪ {id}⟩⟩,
      by simp only [bind_ok, uncurry_apply_pair, Bool.false_eq_true, ↓reduceIte], ⟨?_, once, few⟩, by simp [hid], (ite_eq_left hid).symm⟩
    ext x
    show x ∈ s.set.elems ∪ {id} ↔ x ∈ s.ids.elems.val
    rw [same]; simp only [Set.mem_union, Set.mem_singleton_iff]
    constructor
    · rintro (hx | rfl); exacts [hx, hid]
    · exact Or.inl
  · have hn : id ∉ s.set.elems := by rw [hin]; exact hid
    rw [decide_eq_true hn]
    have hmax : (20001 : ℕ) < Usize.max := by scalar_tac
    obtain ⟨v, ev, hv⟩ : ∃ v, s.ids.elems.push id = ok v ∧ v.val = s.ids.elems.val ++ [id] := by
      have := alloc.vec.Vec.push_spec s.ids.elems id (by omega)
      cases e : s.ids.elems.push id <;> simp_all
    have hlen : v.len.val = s.ids.elems.val.length + 1 := by simp [hv]
    have hnodup : v.val.Nodup := by
      rw [hv, List.nodup_append]
      refine ⟨once, by simp, ?_⟩
      rintro a ha b hb rfl; rw [List.mem_singleton] at hb; exact hid (hb ▸ ha)
    have hset : ∀ x, x ∈ s.set.elems ∪ {id} ↔ x ∈ v.val := by
      intro x; rw [hv, same]
      simp only [Set.mem_union, Set.mem_singleton_iff, List.mem_append, List.mem_singleton]
      rfl
    simp only [bind_ok, uncurry_apply_pair, ↓reduceIte, alloc.collections.vec_deque.VecDeque.push_back, ev,
      alloc.collections.vec_deque.VecDeque.len]
    by_cases hfull : s.ids.elems.val.length = 20000
    · have hc : v.len > SEEN_IDS := by simp only [SEEN_IDS]; scalar_tac
      rw [ite_eq_left hc]
      obtain ⟨a, l, hl⟩ : ∃ a l, s.ids.elems.val = a :: l := by
        cases hs : s.ids.elems.val with
        | nil => rw [hs] at hfull; simp at hfull
        | cons a l => exact ⟨a, l, rfl⟩
      have hv' : v.val = a :: (l ++ [id]) := by rw [hv, hl]; rfl
      rw [hv'] at hnodup
      have hll : l.length + 1 = 20000 := by simpa [hl] using hfull
      simp only [alloc.collections.vec_deque.VecDeque.pop_front, bind_ok, hv', List.head?_cons,
        uncurry_apply_pair, std.collections.hash.set.HashSet.remove]
      have hb : ∀ x : Id, core.borrow.Borrow.Blanket.borrow x = ok x := fun _ => rfl
      have hfrom : ∀ h, (alloc.vec.Vec.from (a :: (l ++ [id])).tail h).val = l ++ [id] := by simp
      simp only [hb]
      refine ⟨true, _, rfl, ⟨?_, ?_, ?_⟩, by simp [hid], ?_⟩ <;> rw [hfrom]
      · ext x
        show (x ∈ s.set.elems ∪ {id} ∧ (ok x : Result Id) ≠ ok a) ↔ x ∈ l ++ [id]
        rw [hset, hv', List.mem_cons]
        have ha := (List.nodup_cons.mp hnodup).1
        constructor
        · rintro ⟨rfl | hx, hne⟩
          · exact absurd rfl hne
          · exact hx
        · intro hx
          refine ⟨Or.inr hx, fun e => ha ?_⟩
          rw [Result.ok.injEq] at e; exact e ▸ hx
      · exact (List.nodup_cons.mp hnodup).2
      · rw [List.length_append]; simp only [List.length_singleton]; omega
      · rw [ite_eq_right hid, hl]
        have e : (a :: (l ++ [id])).length - 20000 = 1 := by
          simp only [List.length_cons, List.length_append, List.length_nil]; omega
        show _ = last (a :: (l ++ [id]))
        rw [last, e]; rfl
    · have hc : ¬ v.len > SEEN_IDS := by simp only [SEEN_IDS]; scalar_tac
      rw [ite_eq_right hc]
      have hl : v.val.length = s.ids.elems.val.length + 1 := by rw [hv]; simp
      refine ⟨true, _, rfl, ⟨Set.ext hset, hnodup, by show v.val.length ≤ _; omega⟩,
        by simp [hid], ?_⟩
      show v.val = _
      rw [ite_eq_right hid, ← hv, last, hl, Nat.sub_eq_zero_of_le (by omega), List.drop_zero]

theorem last_append (a t : List Id) : last (last a ++ t) = last (a ++ t) := by
  unfold last
  generalize 20000 = n
  by_cases h : a.length ≤ n
  · rw [Nat.sub_eq_zero_of_le h, List.drop_zero]
  · have e : a ++ t = a.take (a.length - n) ++ (a.drop (a.length - n) ++ t) := by
      rw [← List.append_assoc, List.take_append_drop]
    conv_rhs => rw [e]
    generalize hp : a.take (a.length - n) = p
    generalize hq : a.drop (a.length - n) = q
    have hpq : p.length + q.length = a.length := by
      rw [← hp, ← hq, List.length_take, List.length_drop]; omega
    have hqn : q.length = n := by rw [← hq, List.length_drop]; omega
    have hk : (p ++ (q ++ t)).length - n = p.length + ((q ++ t).length - n) := by
      simp only [List.length_append]; omega
    rw [hk, ← List.drop_drop, List.drop_left' rfl, List.length_append]

/-- Marks each id of a list, one after the other. -/
noncomputable def run (s : Seen) : List Id → Result (List Bool × Seen)
  | [] => ok ([], s)
  | id :: ids => do
    let (fresh, s) ← mark s id
    let (l, s) ← run s ids
    ok (fresh :: l, s)

theorem run_spec (ids : List Id) (s : Seen) (h : Good s) :
    ∃ l s', run s ids = ok (l, s') ∧ Good s' ∧
      ∃ t, t.length ≤ ids.length ∧ s'.ids.elems.val = last (s.ids.elems.val ++ t) := by
  induction ids generalizing s with
  | nil =>
    refine ⟨_, _, rfl, h, [], Nat.le_refl _, ?_⟩
    rw [List.append_nil, last, Nat.sub_eq_zero_of_le h.few, List.drop_zero]
  | cons id ids ih =>
    obtain ⟨fresh, s1, r1, h1, _, e1⟩ := mark_spec s id h
    obtain ⟨l, s2, r2, h2, t, ht, e2⟩ := ih s1 h1
    refine ⟨fresh :: l, s2, ?_, h2, ?_⟩
    · simp only [run, r1, r2, bind_ok, uncurry_apply_pair]
    split at e1
    · exact ⟨t, by rw [List.length_cons]; omega, by rw [e2, e1]⟩
    · refine ⟨id :: t, by simp only [List.length_cons]; omega, ?_⟩
      rw [e2, e1, last_append, List.append_assoc]; rfl

/-- A message taken is not taken again, whatever the messages that come in
between, as long as there are fewer than 20,000 of them. -/
theorem taken_once (s s1 : Seen) (id : Id) (h : Good s) (ht : mark s id = ok (true, s1))
    (ids : List Id) (hl : ids.length < 20000) :
    ∃ l s2 s3, run s1 ids = ok (l, s2) ∧ mark s2 id = ok (false, s3) := by
  obtain ⟨b, s', m, g1, new, e1⟩ := mark_spec s id h
  rw [ht, Result.ok.injEq, Prod.mk.injEq] at m
  obtain ⟨rfl, rfl⟩ := m
  rw [ite_eq_right (new.mp rfl)] at e1
  obtain ⟨l, s2, r, g2, t, tl, e2⟩ := run_spec ids s1 g1
  obtain ⟨b, s3, m3, _, hb, _⟩ := mark_spec s2 id g2
  refine ⟨l, s2, s3, r, ?_⟩
  have : id ∈ s2.ids.elems.val := by
    rw [e2, e1, last_append, last, List.append_assoc, List.drop_append_of_le_length]
    · simp
    · simp only [List.length_append, List.length_singleton]; omega
  cases b with
  | false => exact m3
  | true => exact absurd this (hb.mp rfl)

end hearth_client.seen
