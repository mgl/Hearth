-- Not a `module`: the proof of `pad` looks into `List.resize`, that Aeneas
-- does not expose to those.
import Hearth.Bytes
import Hearth.Crypto.Funs
open Aeneas Aeneas.Std Result Hearth
open hearth_crypto

/-! The padding of `crates/crypto/src/prims.rs`: `unpad` undoes `pad`, and
takes nothing that `pad` could not have made. -/

namespace hearth_crypto.prims

/-- A one bit, then zeros. -/
def padded (d : List U8) (n : ℕ) : List U8 := d ++ 128#u8 :: List.replicate n 0#u8

/-- The literals in patterns and those elsewhere are the same bytes. -/
theorem lit_0 : (0#8#uscalar : U8) = 0#u8 := UScalar.eq_of_val_eq rfl
theorem lit_128 : (128#8#uscalar : U8) = 128#u8 := UScalar.eq_of_val_eq rfl

theorem padded_succ (d : List U8) (n : ℕ) : padded d (n + 1) = padded d n ++ [0#u8] := by
  simp [padded, List.replicate_succ']

/-- Where the content ends is never in doubt. -/
theorem padded_inj {d d' : List U8} : ∀ {n n' : ℕ}, padded d n = padded d' n' → d = d'
  | 0, 0, h => by simpa [padded] using h
  | n + 1, n' + 1, h => by
    rw [padded_succ, padded_succ] at h
    exact padded_inj (List.append_inj_left' h rfl)
  | 0, n' + 1, h => by
    rw [padded_succ] at h
    have := List.append_inj_right' (s₁ := d) (t₁ := [128#u8]) h rfl
    simp at this
  | n + 1, 0, h => by
    rw [padded_succ] at h
    have := List.append_inj_right' (s₂ := d') (t₂ := [128#u8]) h rfl
    simp at this

/-- `pad` fills whole blocks, and adds at most one of them. -/
theorem pad_spec (d : Slice U8) (block : Usize) (hb : 0 < block.val)
    (hm : d.length + block.val ≤ Usize.max) :
    pad d block ⦃ (v : alloc.vec.Vec U8) => ∃ n, v.val = padded d.val n ∧
      v.length % block.val = 0 ∧ v.length ≤ d.length + block.val ⦄ := by
  unfold pad
  step as ⟨i1, h1⟩
  have hi1 : i1.val = d.length + 1 := h1
  have hdiv : core.num.Usize.div_ceil i1 block ⦃ (z : Usize) =>
      i1.val ≤ z.val * block.val ∧ z.val * block.val < i1.val + block.val ⦄ :=
    UScalar.div_ceil.spec_bounds i1 block (by omega)
  step with hdiv as ⟨i2, h2, h2'⟩
  step as ⟨n, hn⟩
  have hw : (alloc.vec.Vec.with_capacity U8 n).val = [] := by simp [alloc.vec.Vec.with_capacity]
  have hw' : (alloc.vec.Vec.with_capacity U8 n).length = 0 := by simp [alloc.vec.Vec.length, hw]
  step as ⟨v1, hv1⟩
  rw [hw, List.nil_append] at hv1
  have l1 : v1.length = d.length := by simp only [alloc.vec.Vec.length, hv1, Slice.length]
  step as ⟨v2, hv2⟩
  step as ⟨v, hv⟩
  have l2 : v2.val.length = d.length + 1 := by simp [hv2, hv1, Slice.length]
  have hl : v.val.length = n.val := by rw [hv, List.resize_length]
  refine ⟨n.val - (d.length + 1), ?_, ?_, ?_⟩
  · rw [hv, List.resize, l2, List.take_of_length_le (by omega), hv2, hv1]
    simp [padded]
  · rw [alloc.vec.Vec.length, hl, hn]; exact Nat.mul_mod_left _ _
  · rw [alloc.vec.Vec.length, hl, hn]; omega

theorem pop_spec (A : Type _) (v : alloc.vec.Vec U8) :
    alloc.vec.Vec.pop A v ⦃ (o : Option U8) (v' : alloc.vec.Vec U8) => match o with
      | none => v.val = []
      | some x => v.val = v'.val ++ [x] ⦄ := by
  unfold alloc.vec.Vec.pop
  rcases List.eq_nil_or_concat v.val with hn | ⟨l, x, hx⟩
  · simp [WP.uncurry', hn]
  · simp [WP.uncurry', hx]

/-- `unpad` takes what is padded, whatever the size of the blocks, and gives
the content; it refuses everything else, and never panics. -/
theorem unpad_spec (v : alloc.vec.Vec U8) :
    unpad v ⦃ r => match r with
      | .Ok d => ∃ n, v.val = padded d.val n
      | .Err _ => ¬ ∃ d n, v.val = padded d n ⦄ := by
  unfold unpad unpad_loop
  step with pop_spec as ⟨o, v', ho⟩
  match o, ho with
  | none, ho => simp [show v.val = [] from ho, padded]
  | some x, ho =>
    simp only at ho ⊢
    have hlen : v'.length < v.length := by simp [alloc.vec.Vec.length, ho]
    split
    · have ih := unpad_spec v'
      apply WP.spec_mono ih
      rintro (d | e) h
      · obtain ⟨n, h⟩ := h
        exact ⟨n + 1, by rw [ho, h, padded_succ, lit_0]⟩
      · rintro ⟨d, n, hd⟩
        rw [ho, lit_0] at hd
        cases n with
        | zero => simp [padded] at hd
        | succ n =>
          rw [padded_succ] at hd
          exact h ⟨d, n, List.append_inj_left' hd rfl⟩
    · simp only [WP.spec_ok]
      exact ⟨0, by rw [ho, lit_128]; simp [padded]⟩
    · next h0 h1 =>
      simp only [WP.spec_ok]
      rintro ⟨d, n, hd⟩
      rw [ho] at hd
      cases n with
      | zero =>
        have := List.append_inj_right' (s₂ := d) (t₂ := [128#u8]) hd rfl
        rw [← lit_128] at this
        exact h1 (by simpa using this)
      | succ n =>
        rw [padded_succ] at hd
        have := List.append_inj_right' hd rfl
        rw [← lit_0] at this
        exact h0 (by simpa using this)
termination_by v.length

/-- What was padded comes back. -/
theorem unpad_pad (d : Slice U8) (block : Usize) (hb : 0 < block.val)
    (hm : d.length + block.val ≤ Usize.max) :
    (do let v ← pad d block; unpad v) ⦃ r => ∃ d', r = .Ok d' ∧ d'.val = d.val ⦄ := by
  step with pad_spec as ⟨v, n, hv, _, _⟩
  apply WP.spec_mono (unpad_spec v)
  rintro (d' | e) h
  · obtain ⟨n', h⟩ := h
    exact ⟨d', rfl, padded_inj (h.symm.trans hv)⟩
  · exact absurd ⟨d.val, n, hv⟩ h

end hearth_crypto.prims
