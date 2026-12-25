import Hearth.Bytes
import Hearth.Crypto.Funs
open Aeneas Aeneas.Std Result Hearth
open hearth_crypto

/-! The chunks of a file, `crates/crypto/src/file.rs`: they cover it exactly,
and a blob opens when, and only when, it is that of a file of the size
announced, which it gives back whole. -/

namespace hearth_crypto.file

/-- Bytes of the file in a chunk. -/
def C : ℕ := 65520

theorem chunk_spec : CHUNK ⦃ (n : Usize) => n.val = 65520 ⦄ := by
  unfold CHUNK; step*

theorem sealed_chunk_spec : SEALED_CHUNK ⦃ (n : Usize) => n.val = 65536 ⦄ := by
  unfold SEALED_CHUNK
  step with chunk_spec as ⟨i, hi⟩
  step*

theorem max_file_spec : MAX_FILE ⦃ (n : U64) => n.val = 104857600 ⦄ := by
  unfold MAX_FILE; step*

/-- How many chunks a file of `n` bytes has. -/
def count (n : ℕ) : ℕ := max ((n + (C - 1)) / C) 1

theorem count_pos (n : ℕ) : 0 < count n := Nat.le_max_right _ _

theorem count_small {n : ℕ} (h : n ≤ C) : count n = 1 := by
  unfold count C at *; omega

theorem count_large {n : ℕ} (h : C < n) : count n = count (n - C) + 1 := by
  unfold count C at *; omega

theorem count_bound {n : ℕ} (h : n ≤ 104857600) : count n ≤ 1601 := by
  unfold count C; omega

theorem chunk_count_spec (size : U64) (h : size.val ≤ 104857600) :
    chunk_count size ⦃ (n : U32) => n.val = count size.val ⦄ := by
  unfold chunk_count
  step with chunk_spec as ⟨i, hi⟩
  step as ⟨i1, hi1⟩
  have hi1 : i1.val = 65520 := by
    rw [hi1, UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac), hi]
  have hdiv : core.num.U64.div_ceil size i1 ⦃ (z : U64) =>
      size.val ≤ z.val * i1.val ∧ z.val * i1.val < size.val + i1.val ⦄ :=
    UScalar.div_ceil.spec_bounds size i1 (by omega)
  step with hdiv as ⟨i2, h2, h2'⟩
  step as ⟨i3, hi3⟩
  have hi3 : i3.val = max i2.val 1 := by rw [hi3]; simp
  rw [hi1] at h2 h2'
  have hc : i3.val = count size.val := by unfold count C; omega
  have := count_bound h
  rw [UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac), hc]

theorem lift_spec {α : Type} (x : α) : lift x ⦃ y => y = x ⦄ := by simp [lift]

theorem sealed_size_spec (size : U64) (h : size.val ≤ 104857600) :
    sealed_size size ⦃ (n : U64) => n.val = size.val + 16 * count size.val ⦄ := by
  unfold sealed_size
  have := count_bound h
  step with chunk_count_spec as ⟨i, hi⟩
  step with lift_spec as ⟨i1, hi1⟩
  have hi1 : i1.val = count size.val := by rw [hi1]; simp [hi]
  step as ⟨i2, hi2⟩
  step as ⟨i3, hi3⟩
  omega

/-- A chunk starts where the one before ends, and the last ends with the file. -/
theorem chunk_range_spec (size : U64) (index : U32) (h : size.val ≤ 104857600)
    (hi : index.val < count size.val) :
    chunk_range size index ⦃ (r : core.ops.range.Range Usize) =>
      r.start.val = index.val * C ∧ r.end.val = min ((index.val + 1) * C) size.val ⦄ := by
  have hs : index.val * C ≤ size.val := by unfold count C at *; omega
  unfold chunk_range C at *
  step as ⟨i, hi⟩
  step with chunk_spec as ⟨i1, hi1⟩
  have hu : size.val ≤ Usize.max := by scalar_tac
  have hcast : ∀ x : Usize, x = UScalar.cast .Usize size → x.val = size.val := by
    intro x hx
    rw [hx, UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac)]
  have hi0 : i.val = index.val := by
    rw [hi, UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac)]
  step as ⟨i2, hi2⟩
  step as ⟨i3, hi3⟩
  step as ⟨start, hst⟩
  have hst : start.val = index.val * 65520 := by
    rw [hst]; simp only [core.cmp.impls.OrdUsize.min_val, hcast i3 hi3, hi2, hi0, hi1]; omega
  step as ⟨i4, hi4⟩
  step as ⟨i5, hi5⟩
  step as ⟨i6, hi6⟩
  refine ⟨hst, ?_⟩
  rw [hi6]; simp only [core.cmp.impls.OrdUsize.min_val, hcast i5 hi5, hi4, hst, hi1]; omega

/-- Writing `s` over the middle of an array. -/
theorem setSlice_mid (p m q s : List U8) (h : s.length = m.length) :
    (p ++ m ++ q).setSlice! p.length s = p ++ s ++ q := by
  simp only [List.setSlice!]
  have : min s.length ((p ++ m ++ q).length - p.length) = s.length := by simp; omega
  rw [this]
  simp [h, List.drop_append]

/-- The nonce of a chunk is its index. -/
def nonce (i : U32) : List U8 := List.replicate 8 0#u8 ++ (core.num.U32.to_be_bytes i).val

/-- What a chunk is bound to: its place, and how many there are. -/
def ad (i k : U32) : List U8 :=
  LABEL.val ++ (core.num.U32.to_be_bytes i).val ++ (core.num.U32.to_be_bytes k).val

theorem nonce_spec (i : U32) :
    FileCipher.nonce i ⦃ (n : Array U8 12#usize) => n.val = nonce i ⦄ := by
  unfold FileCipher.nonce
  step as ⟨s, back, _, _, hb⟩
  step with Hearth.to32_spec as ⟨a, ha⟩
  step as ⟨s1, hs1⟩
  step as ⟨s2, hs2⟩
  rw [hb, hs2, hs1, ha]
  have := setSlice_mid (List.replicate 8 0#u8) (List.replicate 4 0#u8) []
    (core.num.U32.to_be_bytes i).val (by simp)
  simpa [nonce, Array.to_slice, Array.repeat] using this

theorem label_length : LABEL.val.length = 14 := by simp [LABEL, Array.to_slice, Array.make]

theorem aad_spec (c : FileCipher) (i : U32) :
    c.aad i ⦃ (a : Array U8 22#usize) => a.val = ad i c.count ⦄ := by
  unfold FileCipher.aad
  have hlab := label_length
  step as ⟨s, back, _, _, hb⟩
  step as ⟨s1, hs1⟩
  step as ⟨s2, back1, _, _, hb1⟩
  step with Hearth.to32_spec as ⟨a2, ha2⟩
  step as ⟨s3, hs3⟩
  step as ⟨s4, hs4⟩
  step as ⟨s5, back2, _, _, hb2⟩
  step with Hearth.to32_spec as ⟨a4, ha4⟩
  step as ⟨s6, hs6⟩
  step as ⟨s7, hs7⟩
  have e1 : (back s1).val = LABEL.val ++ List.replicate 4 0#u8 ++ List.replicate 4 0#u8 := by
    rw [hb, hs1]
    have := setSlice_mid [] (List.replicate 14 0#u8) (List.replicate 8 0#u8) LABEL.val (by simp [hlab])
    simpa [Array.repeat] using this
  have e2 : (back1 s4).val = LABEL.val ++ (core.num.U32.to_be_bytes i).val ++
      List.replicate 4 0#u8 := by
    rw [hb1, e1, hs4, hs3, ha2]
    have := setSlice_mid LABEL.val (List.replicate 4 0#u8) (List.replicate 4 0#u8)
      (core.num.U32.to_be_bytes i).val (by simp)
    rw [hlab] at this
    simpa [Array.to_slice] using this
  rw [hb2, e2, hs7, hs6, ha4]
  have := setSlice_mid (LABEL.val ++ (core.num.U32.to_be_bytes i).val) (List.replicate 4 0#u8) []
    (core.num.U32.to_be_bytes c.count).val (by simp)
  simpa [ad, Array.to_slice, hlab] using this

/-- No two chunks under one key share a nonce. -/
theorem nonce_inj {i j : U32} (h : nonce i = nonce j) : i = j := by
  have h := (Array.eq_iff _ _).2 (List.append_cancel_left h)
  simpa using congrArg core.num.U32.from_be_bytes h

/-- Nor do two places, or files of another number of chunks, share what a
chunk is bound to. -/
theorem ad_inj {i j k l : U32} (h : ad i k = ad j l) : i = j ∧ k = l := by
  obtain ⟨h, hk⟩ := List.append_inj h (by simp)
  have h := (Array.eq_iff _ _).2 (List.append_cancel_left h)
  have hk := (Array.eq_iff _ _).2 hk
  exact ⟨by simpa using congrArg core.num.U32.from_be_bytes h,
    by simpa using congrArg core.num.U32.from_be_bytes hk⟩

/-- A chunk, sealed. -/
def one (c : FileCipher) (i : U32) (m : List U8) : List U8 :=
  c.aead.sealed (nonce i) (ad i c.count) m

theorem seal_spec (c : FileCipher) (i : U32) (m : Slice U8) (hi : i.val < c.count.val)
    (hm : m.length ≤ C) :
    c.seal i m ⦃ (v : alloc.vec.Vec U8) => v.val = one c i m.val ⦄ := by
  unfold FileCipher.seal
  unfold C at hm
  step
  step with chunk_spec as ⟨i1, hi1⟩
  step
  step as ⟨i3, hi3⟩
  have hw : (alloc.vec.Vec.with_capacity U8 i3).val = [] := by simp [alloc.vec.Vec.with_capacity]
  have hw' : (alloc.vec.Vec.with_capacity U8 i3).length = 0 := by simp [alloc.vec.Vec.length, hw]
  step as ⟨buf, hbuf⟩
  rw [hw, List.nil_append] at hbuf
  step with nonce_spec as ⟨n, hn⟩
  step with aad_spec as ⟨a, ha⟩
  step as ⟨s, hs⟩
  have hs : s.val = ad i c.count := by rw [hs]; simpa [Array.to_slice] using ha
  unfold prims.Aead.seal
  rw [dite_eq_left (by simp only [alloc.vec.Vec.length, hbuf]; scalar_tac)]
  simp [one, hn, hs, hbuf]

/-- `open` gives what was sealed for this place of this file, and refuses the
rest. -/
theorem open_spec (c : FileCipher) (i : U32) (b : Slice U8) :
    c.open i b ⦃ r => match r with
      | .Ok m => i.val < c.count.val ∧ m.length ≤ C ∧ b.val = one c i m.val
      | .Err _ => ¬ ∃ m : List U8, i.val < c.count.val ∧ m.length ≤ C ∧ b.val = one c i m ⦄ := by
  unfold FileCipher.open C
  by_cases hi : i.val < c.count.val
  · rw [ite_eq_right (by scalar_tac)]
    step with sealed_chunk_spec as ⟨i1, hi1⟩
    by_cases hb : b.length ≤ 65536
    · rw [ite_eq_right (by scalar_tac)]
      step with nonce_spec as ⟨n, hn⟩
      step with aad_spec as ⟨a, ha⟩
      step as ⟨s, hs⟩
      have hs : s.val = ad i c.count := by rw [hs]; simpa [Array.to_slice] using ha
      unfold prims.Aead.open_to_vec
      by_cases hex : ∃ m, c.aead.sealed n.val s.val m = b.val
      · rw [dite_eq_left hex]
        have hc : one c i hex.choose = b.val :=
          (congrArg₂ (fun x y => c.aead.sealed x y hex.choose) hn.symm hs.symm).trans
            hex.choose_spec
        have hv : (alloc.vec.Vec.from hex.choose (by
            have h1 := c.aead.sealed_length n.val s.val hex.choose
            rw [hex.choose_spec] at h1
            have := b.property
            omega)).val = hex.choose := by simp
        have hlen : hex.choose.length + 16 = b.length :=
          (c.aead.sealed_length _ _ _).symm.trans (congrArg List.length hc)
        simp only [WP.spec_ok]
        refine ⟨hi, ?_, ?_⟩
        · rw [alloc.vec.Vec.length, hv]; omega
        · rw [hv]; exact hc.symm
      · rw [dite_eq_right hex]
        simp only [WP.spec_ok]
        rintro ⟨m, -, -, he⟩
        exact hex ⟨m, by rw [hn, hs]; exact he.symm⟩
    · rw [ite_eq_left (by scalar_tac)]
      simp only [WP.spec_ok]
      rintro ⟨m, -, hm, he⟩
      apply hb
      rw [Slice.length, he, one, c.aead.sealed_length]
      omega
  · rw [ite_eq_left (by scalar_tac)]
    simp only [WP.spec_ok]
    exact fun ⟨m, h, _⟩ => hi h

/-- The chunks of `m` from the place `i` on, sealed, one after the other. -/
def blobFrom (c : FileCipher) (i : ℕ) (m : List U8) : List U8 :=
  if m.length ≤ C then one c ⟨BitVec.ofNat 32 i⟩ m
  else one c ⟨BitVec.ofNat 32 i⟩ (m.take C) ++ blobFrom c (i + 1) (m.drop C)
termination_by m.length
decreasing_by simp only [List.length_drop]; unfold C at *; omega

/-- The blob that holds a file. -/
def blob (c : FileCipher) (m : List U8) : List U8 := blobFrom c 0 m

theorem one_length (c : FileCipher) (i : U32) (m : List U8) :
    (one c i m).length = m.length + 16 := c.aead.sealed_length _ _ _

theorem blobFrom_length (c : FileCipher) (i : ℕ) (m : List U8) :
    (blobFrom c i m).length = m.length + 16 * count m.length := by
  unfold blobFrom
  split
  · next h => rw [one_length, count_small h]
  · next h =>
    have ih := blobFrom_length c (i + 1) (m.drop C)
    have hc := count_large (Nat.lt_of_not_le h)
    simp only [List.length_drop] at ih
    simp only [List.length_append, one_length, ih, List.length_take]
    omega
termination_by m.length
decreasing_by simp only [List.length_drop]; unfold C at *; omega

theorem u32_ofNat (i : U32) : (⟨BitVec.ofNat 32 i.val⟩ : U32) = i := by
  apply UScalar.eq_of_val_eq
  show (BitVec.ofNat 32 i.val).toNat = i.val
  rw [BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt (by scalar_tac)

theorem seal_loop_end (a : prims.Aead) (k : U32) (iter : core.ops.range.Range U32)
    (plain : Slice U8) (size : U64) (out : alloc.vec.Vec U8)
    (h : iter.end.val ≤ iter.start.val) :
    FileCipher.seal_all_loop iter a k plain size out ⦃ (out' : alloc.vec.Vec U8) =>
      out' = out ⦄ := by
  unfold FileCipher.seal_all_loop
  step with core.iter.range.IteratorRange.next_U32_none_spec as ⟨o, iter1, ho, hs⟩
  subst ho
  simp

theorem seal_loop_spec (a : prims.Aead) (k : U32) (iter : core.ops.range.Range U32)
    (plain : Slice U8) (size : U64) (out : alloc.vec.Vec U8)
    (hsize : size.val = plain.length) (hmax : size.val ≤ 104857600)
    (hk : k.val = count size.val) (hend : iter.end = k) (hi : iter.start.val < k.val)
    (hout : out.length + (blobFrom ⟨a, k⟩ iter.start.val
      (plain.val.drop (iter.start.val * C))).length ≤ 4294967295) :
    FileCipher.seal_all_loop iter a k plain size out ⦃ (out' : alloc.vec.Vec U8) =>
      out'.val = out.val ++ blobFrom ⟨a, k⟩ iter.start.val (plain.val.drop (iter.start.val * C)) ⦄ := by
  unfold FileCipher.seal_all_loop
  step with core.iter.range.IteratorRange.next_U32_some_spec as ⟨o, iter1, ho, hs, he⟩
  subst ho
  simp only
  step with chunk_range_spec as ⟨r, hr1, hr2⟩
  have hP : (plain.val.drop (iter.start.val * C)).length = size.val - iter.start.val * C := by
    rw [List.length_drop, hsize]
  have hst : iter.start.val * C ≤ size.val := by unfold count C at *; omega
  have hee : (iter.start.val + 1) * C = iter.start.val * C + C := by unfold C; omega
  step as ⟨s, hsv, hsl⟩
  have hsP : s.val = (plain.val.drop (iter.start.val * C)).take C := by
    rw [hsv, List.slice, hr1, hr2, hee]
    rcases Nat.le_total (iter.start.val * C + C) size.val with h | h
    · rw [Nat.min_eq_left h, Nat.add_sub_cancel_left]
    · rw [Nat.min_eq_right h, List.take_of_length_le (by omega), List.take_of_length_le (by omega)]
  step with seal_spec as ⟨v, hv⟩
  have hone : v.val = one ⟨a, k⟩ ⟨BitVec.ofNat 32 iter.start.val⟩
      ((plain.val.drop (iter.start.val * C)).take C) := by rw [hv, hsP, u32_ofNat]
  have hvl : v.val.length = s.val.length + 16 := by rw [hv, one_length]
  have hm : 4294967295 ≤ Usize.max := by scalar_tac
  have hek : iter1.end.val = k.val := by rw [he, hend]
  have hder : v.deref.val = v.val := by simp [alloc.vec.Vec.deref]
  rw [blobFrom] at hout ⊢
  split at hout <;> rename_i hC
  · rw [ite_eq_left hC]
    rw [List.take_of_length_le hC] at hone
    rw [← hone] at hout
    step with Hearth.extend_spec as ⟨out1, ho1⟩
    step with seal_loop_end as ⟨out2, ho2⟩
    · unfold count C at *; omega
    rw [ho2, ho1, ← hone, hder]
  · rw [ite_eq_right hC]
    rw [← hone, List.length_append] at hout
    step with Hearth.extend_spec as ⟨out1, ho1⟩
    rw [hder] at ho1
    have hd : (plain.val.drop (iter.start.val * C)).drop C
        = plain.val.drop (iter1.start.val * C) := by
      rw [List.drop_drop, hs, hee]
    rw [hd, ← hs] at hout ⊢
    have h1 : iter1.start.val < k.val := by unfold count C at *; omega
    have h2 : out1.val.length = out.length + v.val.length := by
      rw [ho1, List.length_append]
    step with seal_loop_spec as ⟨out2, ho2⟩
    rw [ho2, ho1, ← hone, List.append_assoc]
termination_by k.val - iter.start.val
decreasing_by omega

/-- Sealing a file whose chunks were counted right gives its blob. -/
theorem seal_all_spec (c : FileCipher) (m : Slice U8) (hm : m.length ≤ 104857600)
    (hc : c.count.val = count m.length) :
    c.seal_all m ⦃ (v : alloc.vec.Vec U8) => v.val = blob c m.val ⦄ := by
  unfold FileCipher.seal_all
  have hb := count_bound hm
  have hpos : 0 < count m.length := count_pos _
  step with lift_spec as ⟨size, hs⟩
  have hs : size.val = m.length := by
    rw [hs, UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac)]; rfl
  step with sealed_size_spec as ⟨i1, hi1⟩
  step with lift_spec as ⟨i2, hi2⟩
  have hw : (alloc.vec.Vec.with_capacity U8 i2).val = [] := by simp [alloc.vec.Vec.with_capacity]
  step with seal_loop_spec as ⟨v, hv⟩
  · show (alloc.vec.Vec.with_capacity U8 i2).val.length + (blobFrom _ 0 (m.val.drop (0 * C))).length ≤ _
    rw [hw, blobFrom_length]
    simp only [Nat.zero_mul, List.drop_zero, List.length_nil]
    simp only [Slice.length] at hm hb
    omega
  rw [hv, hw]
  simp [blob]

theorem next_chunk (rest : Slice U8) (size : Usize) (n : Usize) (hs : 0 < size.val) (hn : n.val < Usize.max)
    (hr : rest.val ≠ []) :
    core.iter.adapters.enumerate.IteratorEnumerate.next
      (core.slice.iter.Chunks.Insts.CoreIterTraitsIteratorIteratorSharedASlice U8)
      ⟨⟨rest, size⟩, n⟩ ⦃ o iter => ∃ s rest' n', o = some (n, s) ∧ iter = ⟨⟨rest', size⟩, n'⟩ ∧
        n'.val = n.val + 1 ∧ s.val = rest.val.take size.val ∧
        rest'.val = rest.val.drop size.val ⦄ := by
  unfold core.iter.adapters.enumerate.IteratorEnumerate.next
  simp only [core.slice.iter.Chunks.Insts.CoreIterTraitsIteratorIteratorSharedASlice.next, hr,
    ↓reduceIte]
  refine WP.spec_bind (Pₘ := fun p => p = (some (Slice.from (rest.val.take size.val) (by
      have := rest.property; simp only [List.length_take]; omega)),
    (⟨Slice.from (rest.val.drop size.val) (by
      have := rest.property; simp only [List.length_drop]; omega), size⟩ :
      core.slice.iter.Chunks U8))) (by simp) ?_
  rintro _ rfl
  step as ⟨n', hn'⟩
  exact ⟨_, _, _, rfl, rfl, hn', by simp, by simp⟩

theorem open_loop_end (c : FileCipher) (rest : Slice U8) (size n : Usize) (out : alloc.vec.Vec U8)
    (hr : rest.val = []) :
    FileCipher.open_all_loop ⟨⟨rest, size⟩, n⟩ c out ⦃ r => r = .Ok out ⦄ := by
  unfold FileCipher.open_all_loop core.iter.adapters.enumerate.IteratorEnumerate.next
  simp [core.slice.iter.Chunks.Insts.CoreIterTraitsIteratorIteratorSharedASlice.next, hr]

/-- Opening what is left of a blob, that `n` bytes of the file are left for. -/
theorem open_loop_spec (c : FileCipher) (rest : Slice U8) (size i : Usize)
    (out : alloc.vec.Vec U8) (n : ℕ) (hsz : size.val = 65536) (hn : n ≤ 104857600)
    (hr : rest.length = n + 16 * count n) (hi : i.val + count n = c.count.val)
    (hout : out.length + n ≤ 104857600) :
    FileCipher.open_all_loop ⟨⟨rest, size⟩, i⟩ c out ⦃ r => match r with
      | .Ok f => ∃ m, m.length = n ∧ rest.val = blobFrom c i.val m ∧ f.val = out.val ++ m
      | .Err _ => ¬ ∃ m, m.length = n ∧ rest.val = blobFrom c i.val m ⦄ := by
  have hpos : 0 < count n := count_pos _
  have hcm : c.count.val < 4294967296 := by scalar_tac
  have hum : 4294967295 ≤ Usize.max := by scalar_tac
  have hne : rest.val ≠ [] := by
    intro h; simp only [Slice.length, h, List.length_nil] at hr; omega
  unfold FileCipher.open_all_loop
  step with next_chunk rest size i (by omega) (by omega) hne as
    ⟨o, iter1, s, rest', i', ho, hit, hi', hs, hrest'⟩
  subst ho hit
  simp only
  step with lift_spec as ⟨i1, hi1⟩
  have hi1 : i1.val = i.val := by
    rw [hi1, UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac)]
  have hi1' : (⟨BitVec.ofNat 32 i.val⟩ : U32) = i1 := by rw [← hi1, u32_ofNat]
  step with open_spec as ⟨r, hr'⟩
  have hlen : s.length = min 65536 rest.length := by
    simp only [Slice.length, hs, hsz, List.length_take]
  cases r with
  | Err e =>
    simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_ok,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
    refine WP.spec_bind (Pₘ := fun _ => True) (by simp) fun v _ => ?_
    simp only [WP.spec_ok]
    rintro ⟨m, hm, hb⟩
    apply hr'
    rw [hs, hsz, hb, blobFrom]
    split
    · next h =>
      refine ⟨m, by omega, h, ?_⟩
      rw [List.take_of_length_le (by rw [one_length]; unfold C at h; omega), hi1']
    · next h =>
      refine ⟨m.take C, by omega, by simp, ?_⟩
      have : (one c ⟨BitVec.ofNat 32 i.val⟩ (m.take C)).length = 65536 := by
        rw [one_length, List.length_take]; unfold C at *; omega
      rw [List.take_append_of_le_length (by omega), List.take_of_length_le (by omega), hi1']
  | Ok f =>
    obtain ⟨-, hf, hsf⟩ := hr'
    have hfl : f.val.length + 16 = s.length := by rw [Slice.length, hsf, one_length]
    have hder : f.deref.val = f.val := by simp [alloc.vec.Vec.deref]
    simp only [core.result.Result.Insts.CoreOpsTry.branch, bind_ok]
    step with Hearth.extend_spec as ⟨out1, ho1⟩
    rw [hder] at ho1
    have hol : out1.length = out.length + f.val.length := by
      show out1.val.length = _
      rw [ho1, List.length_append]
    by_cases hC : n ≤ C
    · have h1 := count_small hC
      have he : rest'.val = [] := by
        rw [hrest', List.drop_eq_nil_iff]
        simp only [Slice.length] at hr
        unfold C at hC
        omega
      apply WP.spec_mono (open_loop_end c rest' size i' out1 he)
      rintro _ rfl
      refine ⟨f.val, by unfold C at hC; omega, ?_, ho1⟩
      rw [blobFrom, ite_eq_left hf, hi1', ← hsf, hs, List.take_of_length_le]
      simp only [Slice.length] at hr
      unfold C at hC
      omega
    · have h1 := count_large (Nat.lt_of_not_le hC)
      have hc1 : 0 < count (n - C) := count_pos _
      have hCv : C = 65520 := by simp [C]
      have hfC : f.val.length = C := by omega
      have hrl : rest'.length = n - C + 16 * count (n - C) := by
        simp only [Slice.length] at hr
        rw [Slice.length, hrest', List.length_drop]
        omega
      have ih := open_loop_spec c rest' size i' out1 (n - C) hsz (by omega) hrl (by omega)
        (by omega)
      have hcut : rest.val = one c i1 f.val ++ rest'.val := by
        rw [← hsf, hs, hrest', List.take_append_drop]
      apply WP.spec_mono ih
      rintro (g | e) h
      · obtain ⟨m, hm, hb, hg⟩ := h
        refine ⟨f.val ++ m, by rw [List.length_append]; omega, ?_, ?_⟩
        · rw [blobFrom, ite_eq_right (by rw [List.length_append]; omega), ← hfC,
            List.take_left, List.drop_left, hi1', ← hi', ← hb, hcut]
        · rw [hg, ho1, List.append_assoc]
      · rintro ⟨m, hm, hb⟩
        apply h
        refine ⟨m.drop C, by rw [List.length_drop, hm], ?_⟩
        rw [hrest', hb, blobFrom, ite_eq_right (by omega), hi']
        have : (one c ⟨BitVec.ofNat 32 i.val⟩ (m.take C)).length = size.val := by
          rw [one_length, List.length_take]; omega
        rw [← this, List.drop_left]
termination_by n
decreasing_by unfold C at *; omega

/-- For a file of the size announced, `open_all` gives the file whose blob
this is, whole, and refuses anything else: chunks missing, added, in another
order or from another file. It never panics. -/
theorem open_all_spec (c : FileCipher) (b : Slice U8) (size : U64)
    (hs : size.val ≤ 104857600) (hc : c.count.val = count size.val) :
    c.open_all b size ⦃ r => match r with
      | .Ok f => f.length = size.val ∧ b.val = blob c f.val
      | .Err _ => ¬ ∃ m : List U8, m.length = size.val ∧ b.val = blob c m ⦄ := by
  unfold FileCipher.open_all
  step with lift_spec as ⟨i1, hi1⟩
  have hi1 : i1.val = b.length := by
    have hb := b.len.hBounds
    rw [hi1, UScalar.cast_val_eq]
    apply Nat.mod_eq_of_lt
    rcases System.Platform.numBits_eq with h | h <;>
      simp only [UScalarTy.numBits, h] at hb ⊢ <;> omega
  step with sealed_size_spec as ⟨i2, hi2⟩
  by_cases hl : i1 = i2
  · have hl' : b.length = size.val + 16 * count size.val := by rw [← hi1, hl, hi2]
    simp only [hl, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte]
    step with lift_spec as ⟨i3, hi3⟩
    step with sealed_chunk_spec as ⟨i4, hi4⟩
    have hw : (alloc.vec.Vec.with_capacity U8 i3).val = [] := by
      simp [alloc.vec.Vec.with_capacity]
    have hw' : (alloc.vec.Vec.with_capacity U8 i3).length = 0 := by
      simp [alloc.vec.Vec.length, hw]
    unfold core.slice.Slice.chunks core.iter.traits.iterator.Iterator.enumerate.trait_default
      core.iter.traits.iterator.Iterator.enumerate.default
    rw [ite_eq_right (by omega)]
    simp only [bind_ok]
    have := open_loop_spec c b i4 0#usize (alloc.vec.Vec.with_capacity U8 i3) size.val hi4 hs hl'
      (by simp [hc]) (by omega)
    apply WP.spec_mono this
    rintro (f | e) h
    · obtain ⟨m, hm, hb, hf⟩ := h
      rw [hw, List.nil_append] at hf
      subst hf
      exact ⟨hm, hb⟩
    · exact h
  · have : (i1 != i2) = true := by simpa using hl
    simp only [this, ↓reduceIte, WP.spec_ok]
    rintro ⟨m, hm, hb⟩
    apply hl
    apply UScalar.eq_of_val_eq
    rw [hi1, hi2, Slice.length, hb, blob, blobFrom_length, hm]

/-- One file for a blob. -/
theorem blobFrom_inj (c : FileCipher) (i : ℕ) (m m' : List U8) (hl : m.length = m'.length)
    (h : blobFrom c i m = blobFrom c i m') : m = m' := by
  rw [blobFrom.eq_def c i m, blobFrom.eq_def c i m'] at h
  by_cases hC : m.length ≤ C
  · rw [ite_eq_left hC, ite_eq_left (by omega)] at h
    exact c.aead.sealed_inj _ _ _ _ h
  · rw [ite_eq_right hC, ite_eq_right (by omega)] at h
    obtain ⟨h1, h2⟩ := List.append_inj h (by simp only [one_length, List.length_take, hl])
    have h1 := c.aead.sealed_inj _ _ _ _ h1
    have h2 := blobFrom_inj c (i + 1) (m.drop C) (m'.drop C) (by simp [hl]) h2
    rw [← List.take_append_drop C m, h1, h2, List.take_append_drop]
termination_by m.length
decreasing_by simp only [List.length_drop]; unfold C at *; omega

/-- What `new` prepares counts the chunks right. -/
theorem new_spec (key : Array U8 32#usize) (size : U64) (h : size.val ≤ 104857600) :
    FileCipher.new key size ⦃ (c : FileCipher) => c.count.val = count size.val ⦄ := by
  unfold FileCipher.new
  step with lift_spec as ⟨s, hs⟩
  step with lift_spec as ⟨s1, hs1⟩
  step as ⟨s2, back, hs2, hb⟩
  have hk : prims.hkdf s s1 LABEL s2 ⦃ _ => True ⦄ := by simp [prims.hkdf]
  step with hk as ⟨s3⟩
  have ha : prims.Aead.new (back s3) ⦃ _ => True ⦄ := by simp [prims.Aead.new]
  step with ha as ⟨aead⟩
  have hz : Array.Insts.ZeroizeZeroize.zeroize
      (zeroize.Zeroize.Blanket U8.Insts.ZeroizeDefaultIsZeroes) (back s3) ⦃ _ => True ⦄ := by
    unfold Array.Insts.ZeroizeZeroize.zeroize
    refine WP.spec_bind (List.mapM_with_length_spec (post := fun _ _ => True) ?_) (by simp)
    intro i hi
    simp [zeroize.Zeroize.Blanket.zeroize]
  step with hz as ⟨z⟩
  step with chunk_count_spec as ⟨n, hn⟩
  exact hn

/-- A file of any size up to the limit, sealed then opened with its key,
comes back whole. -/
theorem round_trip (key : Array U8 32#usize) (m : Slice U8) (size : U64)
    (hs : size.val = m.length) (hm : m.length ≤ 104857600) :
    (do let c ← FileCipher.new key size
        let b ← c.seal_all m
        c.open_all b.deref size) ⦃ r => ∃ f, r = .Ok f ∧ f.val = m.val ⦄ := by
  step with new_spec as ⟨c, hc⟩
  step with seal_all_spec as ⟨b, hb⟩
  have hder : b.deref.val = b.val := by simp [alloc.vec.Vec.deref]
  apply WP.spec_mono (open_all_spec c b.deref size (by omega) hc)
  rintro (f | e) h
  · obtain ⟨hl, h⟩ := h
    refine ⟨f, rfl, ?_⟩
    rw [hder, hb] at h
    exact (blobFrom_inj c 0 _ _ (by rw [← Slice.length, ← hs, ← hl]) h).symm
  · exact absurd ⟨m.val, hs.symm, by rw [hder, hb]⟩ h

end hearth_crypto.file
