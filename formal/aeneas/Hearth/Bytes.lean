module
public import Aeneas
@[expose] public section
open Aeneas Aeneas.Std Result

/-! Bytes on the wire: what the proofs of both crates need about them. -/

namespace Hearth

/-- Appending bytes to a vector. -/
@[step]
theorem extend_spec (v : alloc.vec.Vec U8) (s : Slice U8)
    (h : v.length + s.length ≤ Usize.max) :
    alloc.vec.Vec.extend_from_slice core.clone.CloneU8 v s
      ⦃ (v' : alloc.vec.Vec U8) => v'.val = v.val ++ s.val ⦄ := by
  unfold alloc.vec.Vec.extend_from_slice
  rw [dite_eq_left h]
  apply WP.spec_bind (List.clone_spec (l := s.val) (by intro x _; rfl))
  intro s' hs
  simp only [WP.spec_ok]
  simp [hs.1]

theorem fromBE_getElem! (l : List Byte) (j : ℕ) :
    (BitVec.fromBEBytes l)[j]! = (l.reverse[j / 8]!).testBit (j % 8) := by
  simp only [BitVec.fromBEBytes, BitVec.getElem!_cast, BitVec.fromLEBytes_getElem!]

/-- Big-endian bytes read back give the number. -/
theorem fromBE_toBE {w : ℕ} (b : BitVec w) (e : 8 * b.toBEBytes.length = w) :
    (BitVec.fromBEBytes b.toBEBytes).cast e = b := by
  rw [BitVec.eq_iff]
  intro i hi
  rw [BitVec.getElem!_cast, fromBE_getElem!, BitVec.toBEBytes, List.reverse_reverse,
    BitVec.toLEBytes_getElem!_testBit _ _ _ (Nat.mod_lt _ (by decide)), Nat.div_add_mod]

/-- The number that big-endian bytes give has these bytes. -/
theorem toBE_fromBE {w : ℕ} (l : List Byte) (e : 8 * l.length = w) :
    ((BitVec.fromBEBytes l).cast e).toBEBytes = l := by
  subst e
  simp only [BitVec.cast_eq, BitVec.toBEBytes]
  rw [← List.reverse_reverse l]
  congr 1
  apply List.ext_getElem!
  · simp; omega
  intro i
  by_cases hi : i < l.length
  · rw [Byte.eq_iff]
    intro j hj
    rw [BitVec.toLEBytes_getElem!_testBit _ _ _ hj, List.reverse_reverse, fromBE_getElem!]
    congr 2 <;> omega
  · rw [List.getElem!_default _ _ (by simp; omega), List.getElem!_default _ _ (by simp; omega)]

theorem map_bv_mk (l : List Byte) :
    (l.map (@UScalar.mk UScalarTy.U8)).map U8.bv = l := by
  rw [List.map_map]; exact List.map_id l

theorem fromBE_eq {w : ℕ} (b : BitVec w) (l : List Byte) (h : l = b.toBEBytes)
    (e : 8 * l.length = w) : (BitVec.fromBEBytes l).cast e = b := by
  subst h; exact fromBE_toBE b e

theorem map_mk_bv (l : List U8) : (l.map U8.bv).map (@UScalar.mk UScalarTy.U8) = l := by
  rw [List.map_map]; exact List.map_id l

@[simp]
theorem u16_back (x : U16) :
    core.num.U16.from_be_bytes (core.num.U16.to_be_bytes x) = x := by
  rw [UScalar.eq_equiv_bv_eq]
  exact fromBE_eq x.bv _ (by simp only [core.num.U16.to_be_bytes, Array.from_val, map_bv_mk]) (by simp)

@[simp]
theorem u16_forth (a : Array U8 2#usize) :
    core.num.U16.to_be_bytes (core.num.U16.from_be_bytes a) = a := by
  apply Array.eq_iff .. |>.2
  simp only [core.num.U16.from_be_bytes, core.num.U16.to_be_bytes, Array.from_val]
  rw [toBE_fromBE, map_mk_bv]

@[simp]
theorem u32_back (x : U32) :
    core.num.U32.from_be_bytes (core.num.U32.to_be_bytes x) = x := by
  rw [UScalar.eq_equiv_bv_eq]
  exact fromBE_eq x.bv _ (by simp only [core.num.U32.to_be_bytes, Array.from_val, map_bv_mk]) (by simp)

@[simp]
theorem u32_forth (a : Array U8 4#usize) :
    core.num.U32.to_be_bytes (core.num.U32.from_be_bytes a) = a := by
  apply Array.eq_iff .. |>.2
  simp only [core.num.U32.from_be_bytes, core.num.U32.to_be_bytes, Array.from_val]
  rw [toBE_fromBE, map_mk_bv]

@[simp]
theorem u64_back (x : U64) :
    core.num.U64.from_be_bytes (core.num.U64.to_be_bytes x) = x := by
  rw [UScalar.eq_equiv_bv_eq]
  exact fromBE_eq x.bv _ (by simp only [core.num.U64.to_be_bytes, Array.from_val, map_bv_mk]) (by simp)

@[simp]
theorem u64_forth (a : Array U8 8#usize) :
    core.num.U64.to_be_bytes (core.num.U64.from_be_bytes a) = a := by
  apply Array.eq_iff .. |>.2
  simp only [core.num.U64.from_be_bytes, core.num.U64.to_be_bytes, Array.from_val]
  rw [toBE_fromBE, map_mk_bv]

theorem to16_spec (x : U16) :
    lift (core.num.U16.to_be_bytes x) ⦃ y => y = core.num.U16.to_be_bytes x ⦄ := by
  simp [lift]

theorem from16_spec (a : Array U8 2#usize) :
    lift (core.num.U16.from_be_bytes a) ⦃ x => x = core.num.U16.from_be_bytes a ⦄ := by
  simp [lift]

theorem to32_spec (x : U32) :
    lift (core.num.U32.to_be_bytes x) ⦃ y => y = core.num.U32.to_be_bytes x ⦄ := by
  simp [lift]

theorem from32_spec (a : Array U8 4#usize) :
    lift (core.num.U32.from_be_bytes a) ⦃ x => x = core.num.U32.from_be_bytes a ⦄ := by
  simp [lift]

theorem to64_spec (x : U64) :
    lift (core.num.U64.to_be_bytes x) ⦃ y => y = core.num.U64.to_be_bytes x ⦄ := by
  simp [lift]

theorem from64_spec (a : Array U8 8#usize) :
    lift (core.num.U64.from_be_bytes a) ⦃ x => x = core.num.U64.from_be_bytes a ⦄ := by
  simp [lift]

end Hearth
