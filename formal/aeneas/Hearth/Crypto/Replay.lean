import Hearth.Crypto.Funs

open Aeneas Aeneas.Std Result hearth_crypto
open hearth_crypto.replay

namespace hearth_crypto.replay

/-- Bit `p` of the ring. -/
def isSet (s : Slice U64) (p : ℕ) : Bool := (s.val[p / 64]!).bv.getLsbD (p % 64)

def sizeOf (w : ReplayWindow) : ℕ := w.bits.length * 64

@[step]
theorem size_spec (w : ReplayWindow) (h : sizeOf w ≤ U64.max) :
    w.size ⦃ (n : U64) => n.val = sizeOf w ⦄ := by
  unfold ReplayWindow.size sizeOf at *
  step*

@[step]
theorem bit_spec (w : ReplayWindow) (c : U64) (h : sizeOf w ≤ U64.max) (h0 : 0 < sizeOf w) :
    w.bit c ⦃ (word : Usize) (b : U64) =>
      word.val = c.val % sizeOf w / 64 ∧ word.val < w.bits.length ∧
      b.bv = BitVec.twoPow 64 (c.val % sizeOf w % 64) ⦄ := by
  unfold ReplayWindow.bit
  step*
  have hlt : c.val % sizeOf w < sizeOf w := Nat.mod_lt _ h0
  have hw : i1.val < w.bits.length := by
    rw [i1_post, at_post, i_post]; unfold sizeOf at *; omega
  have h2 : i2.val = i1.val := by
    rw [i2_post]; exact UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac)
  refine ⟨by rw [h2, i1_post, at_post, i_post], by omega, ?_⟩
  exact i4_post1.trans (by rw [i3_post, at_post, i_post]; rfl)

/-- Setting a bit. -/
theorem isSet_or (s : Slice U64) (p q : ℕ) (hp : p / 64 < s.length) (x b : U64)
    (hx : x.bv = (s.val[p / 64]!).bv ||| b.bv) (hb : b.bv = BitVec.twoPow 64 (p % 64))
    (s' : Slice U64) (hs : s'.val = s.val.set (p / 64) x) :
    isSet s' q = (isSet s q || decide (q = p)) := by
  unfold isSet
  rw [hs]
  by_cases h : q / 64 = p / 64
  · rw [h]
    simp only [List.getElem!_eq_getElem?_getD, List.getElem?_set_self hp, Option.getD_some, hx, hb,
      BitVec.getLsbD_or, BitVec.getLsbD_twoPow]
    congr 1
    have : q % 64 < 64 := Nat.mod_lt _ (by decide)
    rw [Bool.eq_iff_iff]; simp; omega
  · have : q ≠ p := by rintro rfl; exact h rfl
    simp [List.getElem!_eq_getElem?_getD, List.getElem?_set_ne (Ne.symm h), this]

/-- Clearing a bit. -/
theorem isSet_andNot (s : Slice U64) (p q : ℕ) (hp : p / 64 < s.length) (x b : U64)
    (hx : x.bv = (s.val[p / 64]!).bv &&& ~~~ b.bv) (hb : b.bv = BitVec.twoPow 64 (p % 64))
    (s' : Slice U64) (hs : s'.val = s.val.set (p / 64) x) :
    isSet s' q = (isSet s q && decide (q ≠ p)) := by
  unfold isSet
  rw [hs]
  by_cases h : q / 64 = p / 64
  · rw [h]
    simp only [List.getElem!_eq_getElem?_getD, List.getElem?_set_self hp, Option.getD_some, hx, hb,
      BitVec.getLsbD_and, BitVec.getLsbD_not, BitVec.getLsbD_twoPow]
    congr 1
    have : q % 64 < 64 := Nat.mod_lt _ (by decide)
    rw [Bool.eq_iff_iff]; simp; omega
  · have : q ≠ p := by rintro rfl; exact h rfl
    simp [List.getElem!_eq_getElem?_getD, List.getElem?_set_ne (Ne.symm h), this]

theorem test_bit (s : Slice U64) (p : ℕ) (b y : U64)
    (hb : b.bv = BitVec.twoPow 64 (p % 64)) (hy : y.bv = (s.val[p / 64]!).bv &&& b.bv) :
    y = 0#u64 ↔ isSet s p = false := by
  unfold isSet
  have hp : p % 64 < 64 := Nat.mod_lt _ (by decide)
  rw [UScalar.eq_equiv_bv_eq]
  have hy' : UScalar.bv y = (s.val[p / 64]!).bv &&& BitVec.twoPow 64 (p % 64) :=
    hy.trans (by rw [hb])
  constructor
  · intro h
    have := congrArg (fun v => BitVec.getLsbD v (p % 64)) (hy'.symm.trans h)
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_twoPow, hp] at this
    simpa using this
  · intro h
    refine hy'.trans ?_
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_twoPow]
    by_cases hip : p % 64 = i
    · subst hip; rw [h]; simp
    · simp [hip]

/-- What the loop of `mark` does: it clears the bits of the packets skipped. -/
@[step]
theorem mark_loop_spec (iter : core.ops.range.Range U64) (o : Option U64) (s : Slice U64)
    (h : s.length * 64 ≤ U64.max) (h0 : 0 < s.length) :
    ReplayWindow.mark_loop iter o s ⦃ (s' : Slice U64) =>
      s'.length = s.length ∧
      ∀ p, isSet s' p = true ↔ isSet s p = true ∧
        ∀ k, iter.start.val ≤ k → k < iter.end.val → p ≠ k % (s.length * 64) ⦄ := by
  unfold ReplayWindow.mark_loop
  by_cases hlt : iter.start.val < iter.end.val
  · step with core.iter.range.IteratorRange.next_U64_some_spec as ⟨o1, iter1, ho, hs, he⟩
    subst ho
    simp only
    have e : sizeOf { top := o, bits := s } = s.length * 64 := rfl
    step as ⟨word, b, hw, hwl, hb⟩
    simp only [e] at *
    step as ⟨i, hi⟩
    step as ⟨i1, hi1⟩
    step as ⟨i2, _, hi2⟩
    step as ⟨s1, hs1⟩
    have hl : s1.length = s.length := by simp [hs1]
    have hn : iter.start.val % (s.length * 64) / 64 < s.length := by omega
    have hc := fun q => isSet_andNot s (iter.start.val % (s.length * 64)) q hn i2 b
      (hi2.trans (by rw [hi1, hi]; simp [hw, hn])) hb s1 (by simp [hs1, hw])
    step as ⟨s', hl', hs'⟩
    refine ⟨by omega, fun p => ?_⟩
    rw [hs' p, hc p, hl, hs, he]
    simp only [Bool.and_eq_true, decide_eq_true_eq]
    constructor
    · rintro ⟨⟨h1, h2⟩, h3⟩
      refine ⟨h1, fun k hk1 hk2 => ?_⟩
      rcases Nat.eq_or_lt_of_le hk1 with rfl | hk
      · exact h2
      · exact h3 k hk hk2
    · rintro ⟨h1, h2⟩
      exact ⟨⟨h1, h2 _ (le_refl _) hlt⟩, fun k hk1 hk2 => h2 k (by omega) hk2⟩
  · step with core.iter.range.IteratorRange.next_U64_none_spec as ⟨o1, iter1, ho, hs⟩
    subst ho
    simp only [WP.spec_ok, true_and]
    intro p; constructor
    · intro hp; exact ⟨hp, fun k h1 h2 => by omega⟩
    · exact fun hp => hp.1
termination_by iter.end.val - iter.start.val
decreasing_by scalar_decr_tac

/-- What the window knows once the packets of `S` came: the last one, and
which of those less than a window behind it came. -/
structure Knows (w : ReplayWindow) (S : Set ℕ) : Prop where
  size_pos : 0 < sizeOf w
  size_max : sizeOf w ≤ U64.max
  empty : w.top = none → S = ∅ ∧ ∀ p, isSet w.bits p = false
  last : ∀ t, w.top = some t → t.val ∈ S ∧ (∀ c ∈ S, c ≤ t.val) ∧
    ∀ c, c ≤ t.val → t.val < c + sizeOf w → (isSet w.bits (c % sizeOf w) = true ↔ c ∈ S)

/-- Neither come already, nor a window or more behind the last one. -/
def New (size : ℕ) (S : Set ℕ) (c : ℕ) : Prop := c ∉ S ∧ ∀ t ∈ S, t < c + size

/-- A new window knows of no packet. -/
theorem new_spec (size : U64) (h : size.val % 64 = 0) (h0 : 0 < size.val)
    (hm : size.val / 64 ≤ Usize.max) :
    ReplayWindow.new size ⦃ (w : ReplayWindow) =>
      Knows w ∅ ∧ sizeOf w = size.val ⦄ := by
  unfold ReplayWindow.new
  step as ⟨i, hi⟩
  step as ⟨i1, hi1⟩
  have h1 : i1.val = size.val / 64 := by
    rw [hi1, UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac), hi]
  step as ⟨v, hv⟩
  step as ⟨s, hs, hsv⟩
  have hl : s.length = size.val / 64 := by rw [hs]; omega
  have hsz : sizeOf { top := none, bits := s } = size.val := by simp only [sizeOf, hl]; omega
  refine ⟨⟨by omega, by rw [hsz]; scalar_tac, fun _ => ⟨rfl, fun p => ?_⟩, by simp⟩, hsz⟩
  simp only [isSet, hsv, hv, List.getElem!_eq_getElem?_getD, List.getElem?_replicate]
  split <;> simp

/-- `check` tells whether a packet is new. -/
@[step]
theorem check_spec (w : ReplayWindow) (S : Set ℕ) (h : Knows w S) (c : U64) :
    w.check c ⦃ (b : Bool) => b = true ↔ New (sizeOf w) S c.val ⦄ := by
  unfold ReplayWindow.check
  have hp := h.size_pos
  have hm := h.size_max
  step as ⟨word, b, hw, hwl, hb⟩
  cases ht : w.top with
  | none =>
    simp [New, (h.empty ht).1]
  | some t =>
    obtain ⟨hin, hle, hbits⟩ := h.last t ht
    simp only
    split
    · simp only [WP.spec_ok, true_iff]
      refine ⟨fun hc => ?_, fun k hk => ?_⟩
      · have := hle _ hc; scalar_tac
      · have := hle _ hk; scalar_tac
    · step as ⟨i, hi⟩
      step as ⟨i1, hi1⟩
      split
      · step as ⟨i2, hi2⟩
        step as ⟨i3, _, hi3⟩
        have hb' := hbits c.val (by scalar_tac) (by scalar_tac)
        have hn : c.val % sizeOf w / 64 < w.bits.length := by omega
        have := test_bit w.bits (c.val % sizeOf w) b i3 hb (hi3.trans (by rw [hi2]; simp [hw, hn]))
        simp only [decide_eq_true_eq, this, New]
        constructor
        · intro hf
          exact ⟨fun hc => by simp [hb'.2 hc] at hf, fun k hk => by have := hle _ hk; scalar_tac⟩
        · rintro ⟨hc, -⟩
          simpa using fun x => hc (hb'.1 x)
      · simp only [WP.spec_ok, Bool.false_eq_true, false_iff, New, not_and, not_forall]
        exact fun _ => ⟨t.val, hin, by scalar_tac⟩

theorem max_spec (o : Option U64) (c : U64) :
    core.cmp.Ord.max.trait_default (core.option.Option.Insts.CoreCmpOrd core.cmp.OrdU64) o (some c)
      ⦃ (r : Option U64) => r = match o with
        | none => some c
        | some t => if c.val < t.val then some t else some c ⦄ := by
  simp only [core.cmp.Ord.max.trait_default, core.cmp.Ord.max.default, core.cmp.Ord.max_body,
    core.cmp.PartialOrd.lt_body]
  cases o with
  | none => simp [core.option.Option.Insts.CoreCmpPartialOrdOption.partial_cmp]
  | some t =>
    simp only [core.option.Option.Insts.CoreCmpPartialOrdOption.partial_cmp]
    have hcmp : liftFun2 core.cmp.impls.PartialOrdU64.partial_cmp c t =
        ok (some (compare c.val t.val)) := rfl
    by_cases hlt : c.val < t.val <;>
      simp [hcmp, Nat.compare_eq_lt, hlt]

theorem filter_spec (t c : U64) :
    core.option.Option.filter
      ReplayWindow.mark.closure.Insts.CoreOpsFunctionFnOnceTupleShared2U64Bool (some t) c
      ⦃ (o : Option U64) => o = if c.val > t.val then some t else none ⦄ := by
  simp only [core.option.Option.filter,
    ReplayWindow.mark.closure.Insts.CoreOpsFunctionFnOnceTupleShared2U64Bool.call_once]
  by_cases h : c.val > t.val
  · have : c > t := by scalar_tac
    simp [h, this]
  · have : ¬ c > t := by scalar_tac
    simp [h, this]

/-- Two packets less than a window apart have different bits. -/
theorem mod_ne {a b n : ℕ} (h : a < b) (hn : b < a + n) : a % n ≠ b % n := by
  intro he
  have hd := (Nat.modEq_iff_dvd' h.le).1 he
  have := Nat.le_of_dvd (by omega) hd
  omega

theorem mod_eq {a b n t : ℕ} (ha : a ≤ t) (hb : b ≤ t) (ha' : t < a + n) (hb' : t < b + n)
    (h : a % n = b % n) : a = b := by
  rcases Nat.lt_trichotomy a b with hl | he | hl
  · exact absurd h (mod_ne hl (by omega))
  · exact he
  · exact absurd h.symm (mod_ne hl (by omega))

/-- `mark` adds a packet to those that came, unless it is too old to be told
apart: `check` says so first. -/
@[step]
theorem mark_spec (w : ReplayWindow) (S : Set ℕ) (h : Knows w S) (c : U64)
    (hc : ∀ t ∈ S, t < c.val + sizeOf w) :
    w.mark c ⦃ (w' : ReplayWindow) => Knows w' (insert c.val S) ∧ sizeOf w' = sizeOf w ⦄ := by
  unfold ReplayWindow.mark
  have hp := h.size_pos
  have hm := h.size_max
  have hlen : 0 < w.bits.length := by unfold sizeOf at hp; omega
  -- What sets the bit of `c`, once those of the packets skipped are clear.
  have put : ∀ (s s1 : Slice U64) (word : Usize) (b i i1 : U64), s.length = w.bits.length →
      word.val = c.val % sizeOf w / 64 → b.bv = BitVec.twoPow 64 (c.val % sizeOf w % 64) →
      (hi : word.val < s.length) → i = s.val[word.val] → i1.bv = i.bv ||| b.bv →
      s1 = s.set word i1 →
      s1.length = w.bits.length ∧
        ∀ q, isSet s1 q = true ↔ isSet s q = true ∨ q = c.val % sizeOf w := by
    intro s s1 word b i i1 hl hw hb hi he h1 hs
    refine ⟨by simp [hs, hl], fun q => ?_⟩
    have hn : c.val % sizeOf w / 64 < s.length := by omega
    rw [isSet_or s (c.val % sizeOf w) q hn i1 b
      (h1.trans (by rw [he]; simp [hw, hn])) hb s1 (by simp [hs, hw])]
    simp
  have hszs : ∀ s : Slice U64, s.length = w.bits.length → ∀ o, sizeOf ⟨o, s⟩ = sizeOf w := by
    intro s hl o; simp [sizeOf, hl]
  cases ht : w.top with
  | none =>
    simp only [core.option.Option.filter]
    step with max_spec as ⟨o1, ho1⟩
    step as ⟨word, b, hw, hwl, hb⟩
    step as ⟨i, hi⟩
    step as ⟨i1, _, hi1⟩
    step as ⟨s, hs⟩
    obtain ⟨hl, hq⟩ := put w.bits s word b i i1 rfl hw hb hwl hi hi1 hs
    obtain ⟨hS, hz⟩ := h.empty ht
    have hsz := hszs s hl o1
    refine ⟨⟨by omega, by omega, by simp [ho1], ?_⟩, hsz⟩
    intro t' ht'
    rw [hsz]
    simp only [ho1, Option.some.injEq] at ht'
    subst ht' hS
    refine ⟨by simp, by simp, fun d hd hd' => ?_⟩
    simp only [hq, hz]
    constructor
    · rintro (h | h)
      · simp at h
      · simp [mod_eq hd (le_refl _) hd' (by omega) h]
    · intro h; right; simp at h; rw [h]
  | some t =>
    obtain ⟨hin, hle, hbits⟩ := h.last t ht
    have hct := hc _ hin
    by_cases hgt : c.val > t.val
    · step with filter_spec as ⟨o, ho⟩
      rw [ite_eq_left hgt] at ho
      subst ho
      step as ⟨i, hi⟩
      step as ⟨i1, hi1⟩
      split
      · -- The whole window is behind: all the bits are clear.
        step with core.slice.Slice.fill.spec as ⟨s, hsl, hsz⟩
        step with max_spec as ⟨o1, ho1⟩
        simp only [show ¬ c.val < t.val by omega, ↓reduceIte] at ho1
        have hs0 := hszs s hsl o1
        step as ⟨word, b, hw, hwl, hb⟩
        rw [hs0] at hw hb
        step as ⟨i2, hi2⟩
        step as ⟨i3, _, hi3⟩
        step as ⟨s1, hs1⟩
        obtain ⟨hl, hq⟩ := put s s1 word b i2 i3 hsl hw hb hwl hi2 hi3 hs1
        have hsz1 := hszs s1 hl o1
        have hz : ∀ p, isSet s p = false := by
          intro p
          simp only [isSet, hsz, List.getElem!_eq_getElem?_getD, List.getElem?_replicate]
          split <;> simp
        refine ⟨⟨by omega, by omega, by simp [ho1], ?_⟩, hsz1⟩
        intro t' ht'
        rw [hsz1]
        simp only [ho1, Option.some.injEq] at ht'
        subst ht'
        refine ⟨by simp, ?_, fun d hd hd' => ?_⟩
        · rintro d (rfl | hd)
          · exact le_refl _
          · have := hle d hd; omega
        simp only [hq, hz, Bool.false_eq_true, false_or, Set.mem_insert_iff]
        constructor
        · intro h; left; exact mod_eq hd (le_refl _) hd' (by omega) h
        · rintro (h | h)
          · rw [h]
          · have := hle d h; scalar_tac
      · -- The bits of the packets skipped are cleared.
        step as ⟨i2, hi2⟩
        step as ⟨s, hsl, hsb⟩
        · exact hm
        step with max_spec as ⟨o1, ho1⟩
        simp only [show ¬ c.val < t.val by omega, ↓reduceIte] at ho1
        have hs0 := hszs s hsl o1
        step as ⟨word, b, hw, hwl, hb⟩
        rw [hs0] at hw hb
        step as ⟨i3, hi3⟩
        step as ⟨i4, _, hi4⟩
        step as ⟨s1, hs1⟩
        obtain ⟨hl, hq⟩ := put s s1 word b i3 i4 hsl hw hb hwl hi3 hi4 hs1
        have hsz1 := hszs s1 hl o1
        have hsb' : ∀ p, isSet s p = true ↔ isSet w.bits p = true ∧
            ∀ k, t.val < k → k < c.val → p ≠ k % sizeOf w := by
          intro p
          rw [hsb p]
          exact and_congr_right fun _ => forall_congr' fun k => by rw [hi2]; rfl
        refine ⟨⟨by omega, by omega, by simp [ho1], ?_⟩, hsz1⟩
        intro t' ht'
        rw [hsz1]
        simp only [ho1, Option.some.injEq] at ht'
        subst ht'
        refine ⟨by simp, ?_, fun d hd hd' => ?_⟩
        · rintro d (rfl | hd)
          · exact le_refl _
          · have := hle d hd; omega
        simp only [hq, hsb', Set.mem_insert_iff]
        have hin' : isSet w.bits (d % sizeOf w) = true → d ≤ t.val → d ∈ S :=
          fun hb hdt => (hbits d hdt (by omega)).1 hb
        constructor
        · rintro (⟨hb, hsk⟩ | he)
          · rcases Nat.lt_or_ge t.val d with hdt | hdt
            · rcases Nat.eq_or_lt_of_le hd with he | hdc
              · exact .inl he
              · exact absurd rfl (hsk d hdt hdc)
            · exact .inr (hin' hb hdt)
          · exact .inl (mod_eq hd (le_refl _) hd' (by omega) he)
        · rintro (he | hdS)
          · right; rw [he]
          · have hdt := hle d hdS
            refine .inl ⟨(hbits d hdt (by omega)).2 hdS, fun k hk hkc => ?_⟩
            exact mod_ne (by omega) (by omega)
    · -- A late packet: the last one stays.
      step with filter_spec as ⟨o, ho⟩
      rw [ite_eq_right hgt] at ho
      subst ho
      step with max_spec as ⟨o1, ho1⟩
      have ho1' : o1 = some t := by
        rw [ho1]
        split
        · rfl
        · congr 1; scalar_tac
      step as ⟨word, b, hw, hwl, hb⟩
      step as ⟨i, hi⟩
      step as ⟨i1, _, hi1⟩
      step as ⟨s, hs⟩
      obtain ⟨hl, hq⟩ := put w.bits s word b i i1 rfl hw hb hwl hi hi1 hs
      have hsz := hszs s hl o1
      refine ⟨⟨by omega, by omega, by simp [ho1'], ?_⟩, hsz⟩
      intro t' ht'
      rw [hsz]
      simp only [ho1', Option.some.injEq] at ht'
      subst ht'
      refine ⟨by simp [hin], ?_, fun d hd hd' => ?_⟩
      · rintro d (rfl | hd)
        · omega
        · exact hle d hd
      simp only [hq, hbits d hd hd', Set.mem_insert_iff]
      constructor
      · rintro (h | h)
        · exact .inr h
        · exact .inl (mod_eq hd (by omega) hd' hct h)
      · rintro (h | h)
        · right; rw [h]
        · exact .inl h

/-- What the calls do with each packet: check it, and mark it when it is new
(and opens, which only takes some of these away). Gives the packets taken. -/
def run (w : ReplayWindow) : List U64 → Result (ReplayWindow × List ℕ)
  | [] => ok (w, [])
  | c :: cs => do
    let new ← w.check c
    if new then do
      let w ← w.mark c
      let (w, taken) ← run w cs
      ok (w, c.val :: taken)
    else run w cs

theorem run_spec (cs : List U64) : ∀ (w : ReplayWindow) (S : Set ℕ), Knows w S →
    run w cs ⦃ (_, taken) => taken.Nodup ∧ ∀ c ∈ taken, c ∉ S ⦄ := by
  induction cs with
  | nil => intro w S _; simp [run]
  | cons c cs ih =>
    intro w S h
    unfold run
    step as ⟨new, hnew⟩
    split
    · next hn =>
      obtain ⟨hc, hold⟩ := hnew.1 hn
      step as ⟨w1, hw1, _⟩
      step with ih w1 _ hw1 as ⟨w2, taken, hd, hS⟩
      constructor
      · exact List.nodup_cons.2 ⟨fun hin => hS _ hin (by simp), hd⟩
      · intro d hd'
        rcases List.mem_cons.1 hd' with rfl | hd'
        · exact hc
        · exact fun hin => hS d hd' (by simp [hin])
    · exact ih w S h

/-- Whatever comes, in whatever order, a window of any size never panics and
takes each packet once at most. -/
theorem taken_once (size : U64) (h : size.val % 64 = 0) (h0 : 0 < size.val)
    (hm : size.val / 64 ≤ Usize.max) (cs : List U64) :
    (do let w ← ReplayWindow.new size; run w cs) ⦃ (_, taken) => taken.Nodup ⦄ := by
  step with new_spec size h h0 hm as ⟨w, hw, _⟩
  step with run_spec cs w ∅ hw as ⟨w', taken, hd, _⟩
  exact hd

end hearth_crypto.replay
