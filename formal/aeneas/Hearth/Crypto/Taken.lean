import Hearth.Crypto.Funs
import Hearth.Last

/-! The first messages already taken (`crates/crypto/src/taken.rs`): a first
message is taken once, until 4,096 others came after it under the same signed
prekey, or that prekey is gone. -/

open Aeneas Aeneas.Std Result hearth_crypto

namespace hearth_crypto.taken

abbrev Key := Array U8 32#usize

/-- What is remembered under a signed prekey, the oldest first. -/
def keys (t : Taken) (spk : U32) : List Key :=
  match t.by_spk.elems spk with
  | some q => q.elems.val
  | none => []

/-- Memory stays bounded. -/
def Good (t : Taken) : Prop := ∀ spk, (keys t spk).length ≤ 4096

/-- Nothing taken yet. -/
def empty : Taken := ⟨⟨fun _ => none⟩⟩

theorem good_empty : Good empty := fun _ => Nat.zero_le _

/-! ## What the functions do -/

theorem array_eq (a b : Key) :
    core.array.equality.PartialEqArray.eq core.cmp.PartialEqU8 a b = ok (decide (a = b)) := by
  have go : ∀ l m : List U8, l.length = m.length →
      List.allM (fun (x, y) => do let b ← core.cmp.PartialEqU8.ne x y; ok (¬ b : Bool))
        (List.zip l m) = ok (decide (l = m)) := by
    intro l
    induction l with
    | nil =>
      intro m h
      cases m with
      | nil => simp; rfl
      | cons y m => simp at h
    | cons x l ih =>
      intro m h
      cases m with
      | nil => simp at h
      | cons y m =>
        have := ih m (by simpa using h)
        by_cases hxy : x = y
        · simp_all
        · simp_all; rfl
  unfold core.array.equality.PartialEqArray.eq
  rw [ite_eq_left (by simp)]
  refine (go _ _ (by simp)).trans ?_
  simp [Array.eq_iff]

theorem anyEq_eq (x : Key) (l : List Key) :
    anyEq (Array.Insts.CoreCmpPartialEqArray 32#usize core.cmp.PartialEqU8) x l
      = ok (decide (x ∈ l)) := by
  induction l with
  | nil => simp [anyEq]
  | cons y l ih =>
    simp only [anyEq, array_eq, bind_ok, ih]
    by_cases h : y = x
    · simp [h]
    · simp [h, Ne.symm h]

theorem key_eq {V A : Type _} (m : alloc.collections.btree.map.BTreeMap U32 V A) (k : U32) :
    m.key (core.borrow.Borrow.Blanket U32) k = if (m.elems k).isSome then some k else none := by
  unfold alloc.collections.btree.map.BTreeMap.key
  have hb : ∀ x : U32, (core.borrow.Borrow.Blanket U32).borrow x = ok x := fun _ => rfl
  by_cases h : (m.elems k).isSome
  · have he : ∃ k', (m.elems k').isSome ∧
        (core.borrow.Borrow.Blanket U32).borrow k' = ok k := ⟨k, h, rfl⟩
    rw [dite_eq_left he, ite_eq_left h]
    have := he.choose_spec.2
    rw [hb, Result.ok.injEq] at this
    rw [this]
  · rw [dite_eq_right, ite_eq_right h]
    rintro ⟨k', hs, e⟩
    rw [hb, Result.ok.injEq] at e
    exact h (e ▸ hs)

theorem contains_spec (t : Taken) (spk : U32) (e : Key) :
    contains t spk e = ok (decide (e ∈ keys t spk)) := by
  unfold contains alloc.collections.btree.map.BTreeMap.get
  rw [key_eq]
  cases h : t.by_spk.elems spk with
  | none => simp [keys, h]
  | some q => simp [keys, h, alloc.collections.vec_deque.VecDeque.contains, anyEq_eq]

/-- What `forget` does, when nothing goes wrong; and nothing does. -/
theorem forget_spec (t : Taken) (spk : U32) (h : Good t) :
    ∃ t', forget t spk = ok t' ∧ Good t' ∧
      ∀ s, keys t' s = if s = spk then [] else keys t s := by
  have hk : ∃ t', forget t spk = ok t' ∧ ∀ s, keys t' s = if s = spk then [] else keys t s := by
    unfold forget alloc.collections.btree.map.BTreeMap.remove
    rw [key_eq]
    cases hs : t.by_spk.elems spk with
    | none =>
      refine ⟨t, by simp, fun s => ?_⟩
      split
      · next e => rw [e, keys, hs]
      · rfl
    | some q =>
      refine ⟨_, by simp only [Option.isSome_some, ↓reduceIte, bind_ok, uncurry_apply_pair]; rfl,
        fun s => ?_⟩
      by_cases e : s = spk <;> simp [keys, alloc.collections.btree.map.BTreeMap.update, e]
  obtain ⟨t', r, k⟩ := hk
  refine ⟨t', r, fun s => ?_, k⟩
  rw [k]; split
  · exact Nat.zero_le _
  · exact h s

/-- The end of `add`, once there is a queue for the prekey. -/
theorem push_spec (q : alloc.collections.vec_deque.VecDeque Key alloc.alloc.Global) (e : Key)
    (h : q.elems.val.length ≤ 4096) :
    ∃ q1 n, q.push_back e = ok q1 ∧ q1.len = ok n ∧
      if n > TAKEN_PER_SPK then
        ∃ o q2, q1.pop_front = ok (o, q2) ∧ q2.elems.val = last 4096 (q.elems.val ++ [e])
      else q1.elems.val = last 4096 (q.elems.val ++ [e]) := by
  have hmax : (4097 : ℕ) < Usize.max := by scalar_tac
  obtain ⟨v, ev, hv⟩ : ∃ v, q.elems.push e = ok v ∧ v.val = q.elems.val ++ [e] := by
    have := alloc.vec.Vec.push_spec q.elems e (by omega)
    cases e : q.elems.push e <;> simp_all
  have hlen : v.val.length = q.elems.val.length + 1 := by simp [hv]
  refine ⟨⟨v⟩, v.len, by simp only [alloc.collections.vec_deque.VecDeque.push_back, ev, bind_ok],
    rfl, ?_⟩
  split
  · next hc =>
    have hc : v.val.length = 4097 := by simp only [TAKEN_PER_SPK] at hc; scalar_tac
    refine ⟨_, _, rfl, ?_⟩
    rw [← hv, last, hc]
    simp
  · next hc =>
    have hc : v.val.length ≤ 4096 := by simp only [TAKEN_PER_SPK] at hc; scalar_tac
    show v.val = _
    rw [← hv, last_of_le hc]

/-- What `add` does, when nothing goes wrong; and nothing does. -/
theorem add_spec (t : Taken) (spk : U32) (e : Key) (h : Good t) :
    ∃ t', add t spk e = ok t' ∧ Good t' ∧
      ∀ s, keys t' s = if s = spk then last 4096 (keys t spk ++ [e]) else keys t s := by
  have hk : ∃ t', add t spk e = ok t' ∧
      ∀ s, keys t' s = if s = spk then last 4096 (keys t spk ++ [e]) else keys t s := by
    -- the queue of the prekey, or a new one, and the map without it
    obtain ⟨o, m, q, r0, r1, hq, hother⟩ : ∃ o m q,
        alloc.collections.btree.map.BTreeMap.remove
          alloc.alloc.Global.Insts.CoreAllocAllocatorClone
          (core.borrow.Borrow.Blanket U32) core.cmp.OrdU32 core.cmp.OrdU32 t.by_spk spk
            = ok (o, m) ∧
        core.option.Option.unwrap_or_default
          (alloc.collections.vec_deque.VecDequeTGlobal.Insts.CoreDefaultDefault Key) o = ok q ∧
        q.elems.val = keys t spk ∧ ∀ s, s ≠ spk → m.elems s = t.by_spk.elems s := by
      unfold alloc.collections.btree.map.BTreeMap.remove
      rw [key_eq]
      cases hs : t.by_spk.elems spk with
      | some q =>
        refine ⟨some q, t.by_spk.update spk none, q, by simp [hs], rfl, by simp [keys, hs], ?_⟩
        intro s hne; simp [alloc.collections.btree.map.BTreeMap.update, hne]
      | none =>
        exact ⟨none, t.by_spk, ⟨alloc.vec.Vec.new Key⟩, by simp, rfl,
          by simp [keys, hs, alloc.vec.Vec.new], fun _ _ => rfl⟩
    obtain ⟨q1, n, r2, r3, hq1⟩ := push_spec q e (by rw [hq]; exact h spk)
    obtain ⟨q2, r4, hq2⟩ : ∃ q2,
        (if n > TAKEN_PER_SPK then do let (_, keys3) ← q1.pop_front; ok keys3 else ok q1) = ok q2 ∧
        q2.elems.val = last 4096 (keys t spk ++ [e]) := by
      rw [hq] at hq1
      split at hq1
      · next hc =>
        obtain ⟨_, q2, r4, hq2⟩ := hq1
        exact ⟨q2, by rw [ite_eq_left hc, r4, bind_ok, uncurry_apply_pair], hq2⟩
      · next hc => exact ⟨q1, by rw [ite_eq_right hc], hq1⟩
    refine ⟨⟨m.update spk (some q2)⟩, ?_, fun s => ?_⟩
    · unfold add
      simp only [r0, r1, r2, r3, bind_ok, uncurry_apply_pair]
      rw [r4]
      simp only [alloc.collections.btree.map.BTreeMap.insert, bind_ok, uncurry_apply_pair]
    · by_cases hs : s = spk
      · simp [keys, alloc.collections.btree.map.BTreeMap.update, hs]
        rw [hq2]; rfl
      · simp [keys, alloc.collections.btree.map.BTreeMap.update, hs, hother s hs]
  obtain ⟨t', r, k⟩ := hk
  refine ⟨t', r, fun s => ?_, k⟩
  rw [k]; split
  · exact length_last _ _
  · exact h s

/-! ## Any use of a prekey store -/

/-- What a prekey store does to this memory. -/
inductive Event
  /-- A first message is taken under a signed prekey. -/
  | take (spk : U32) (ephemeral : Key)
  /-- A signed prekey is removed. -/
  | remove (spk : U32)

noncomputable def step (t : Taken) : Event → Result Taken
  | .take spk e => add t spk e
  | .remove spk => forget t spk

noncomputable def run (t : Taken) : List Event → Result Taken
  | [] => ok t
  | ev :: evs => do
    let t ← step t ev
    run t evs

/-- The first messages taken under a signed prekey. -/
def takenUnder (spk : U32) (evs : List Event) : List Key :=
  evs.filterMap fun
    | .take s e => if s = spk then some e else none
    | .remove _ => none

/-- Nothing goes wrong, and memory stays bounded. -/
theorem run_good (evs : List Event) (t : Taken) (h : Good t) :
    ∃ t', run t evs = ok t' ∧ Good t' := by
  induction evs generalizing t with
  | nil => exact ⟨t, rfl, h⟩
  | cons ev evs ih =>
    obtain ⟨t1, r1, h1⟩ : ∃ t1, step t ev = ok t1 ∧ Good t1 := by
      cases ev with
      | take s e => obtain ⟨t1, r, g, _⟩ := add_spec t s e h; exact ⟨t1, r, g⟩
      | remove s => obtain ⟨t1, r, g, _⟩ := forget_spec t s h; exact ⟨t1, r, g⟩
    obtain ⟨t2, r2, h2⟩ := ih t1 h1
    exact ⟨t2, by simp only [run, r1, bind_ok, r2], h2⟩

/-- As long as a signed prekey is there, its last 4,096 first messages are
remembered, whatever happens under the others. -/
theorem run_keys (evs : List Event) (t t' : Taken) (spk : U32) (h : Good t)
    (kept : .remove spk ∉ evs) (r : run t evs = ok t') :
    keys t' spk = last 4096 (keys t spk ++ takenUnder spk evs) := by
  induction evs generalizing t with
  | nil =>
    simp only [run, Result.ok.injEq] at r
    subst r
    simp [takenUnder, last_of_le (h spk)]
  | cons ev evs ih =>
    rw [List.mem_cons, not_or] at kept
    cases ev with
    | take s e =>
      obtain ⟨t1, r1, g1, k1⟩ := add_spec t s e h
      simp only [run, step, r1, bind_ok] at r
      rw [ih t1 g1 kept.2 r, k1]
      by_cases hs : s = spk
      · subst hs
        rw [ite_eq_left rfl, last_append, List.append_assoc]
        simp [takenUnder]
      · rw [ite_eq_right (Ne.symm hs)]
        simp [takenUnder, hs]
    | remove s =>
      obtain ⟨t1, r1, g1, k1⟩ := forget_spec t s h
      have hs : spk ≠ s := fun e => kept.1 (e ▸ rfl)
      simp only [run, step, r1, bind_ok] at r
      rw [ih t1 g1 kept.2 r, k1, ite_eq_right hs]
      simp [takenUnder]

/-- A first message that was taken is not taken again, whatever happens in
between, as long as its signed prekey is there and fewer than 4,096 others
were taken under it. -/
theorem taken_once (t : Taken) (h : Good t) (spk : U32) (e : Key) (evs : List Event)
    (kept : .remove spk ∉ evs) (few : (takenUnder spk evs).length < 4096) :
    ∃ t1 t2, add t spk e = ok t1 ∧ run t1 evs = ok t2 ∧ contains t2 spk e = ok true := by
  obtain ⟨t1, r1, g1, k1⟩ := add_spec t spk e h
  obtain ⟨t2, r2, _⟩ := run_good evs t1 g1
  refine ⟨t1, t2, r1, r2, ?_⟩
  rw [contains_spec, run_keys evs t1 t2 spk g1 kept r2, k1, ite_eq_left rfl, last_append,
    decide_eq_true (mem_last _ _ _ few)]

/-- Only first messages that were taken are refused. -/
theorem refused_was_taken (evs : List Event) (t : Taken) (spk : U32) (e : Key)
    (r : run empty evs = ok t) (c : contains t spk e = ok true) : .take spk e ∈ evs := by
  have go : ∀ (evs : List Event) (t0 : Taken), Good t0 → run t0 evs = ok t →
      e ∈ keys t spk → e ∈ keys t0 spk ∨ .take spk e ∈ evs := by
    intro evs
    induction evs with
    | nil => intro t0 _ r m; simp only [run, Result.ok.injEq] at r; exact Or.inl (r ▸ m)
    | cons ev evs ih =>
      intro t0 h r m
      cases ev with
      | take s x =>
        obtain ⟨t1, r1, g1, k1⟩ := add_spec t0 s x h
        simp only [run, step, r1, bind_ok] at r
        rcases ih t1 g1 r m with m | m
        · rw [k1] at m
          split at m
          · next hs =>
            subst hs
            rcases List.mem_append.mp (mem_of_mem_last m) with m | m
            · exact Or.inl m
            · rw [List.mem_singleton] at m; subst m; exact Or.inr (List.mem_cons_self ..)
          · exact Or.inl m
        · exact Or.inr (List.mem_cons_of_mem _ m)
      | remove s =>
        obtain ⟨t1, r1, g1, k1⟩ := forget_spec t0 s h
        simp only [run, step, r1, bind_ok] at r
        rcases ih t1 g1 r m with m | m
        · rw [k1] at m
          split at m
          · simp at m
          · exact Or.inl m
        · exact Or.inr (List.mem_cons_of_mem _ m)
  rw [contains_spec, Result.ok.injEq, decide_eq_true_eq] at c
  rcases go evs empty good_empty r c with m | m
  · simp [keys, empty] at m
  · exact m

end hearth_crypto.taken
