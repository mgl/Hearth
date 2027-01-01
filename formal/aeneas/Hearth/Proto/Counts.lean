import Hearth.Proto.Funs

/-! What a blob and a message cost (`crates/proto/src/lib.rs`): the tokens
and the chunks of a blob, and how many recipients a message goes to at once.
Relays and apps count with the same functions. -/

open Aeneas Aeneas.Std Result hearth_proto

namespace hearth_proto

/-- What a function gives, when it is known to give something. -/
theorem ok_of_spec {α : Type _} {m : Result α} {p : α → Prop} (h : m ⦃ x => p x ⦄) :
    ∃ x, m = ok x ∧ p x := by
  cases e : m <;> simp_all

theorem sat_sub_val (x y : U64) : (core.num.U64.saturating_sub x y).val = x.val - y.val := by
  have hx : x.val < 2 ^ 64 := by scalar_tac
  simp only [core.num.U64.saturating_sub, UScalar.saturating_sub, UScalar.val]
  simp
  have : (2 : ℕ) ^ 64 = 18446744073709551616 := by norm_num
  omega

/-- The tokens of a blob, of any size that a file may have: a token for each
mebibyte, begun or whole. -/
theorem tokens_spec (size : U64) (h : size.val ≤ 68719476736) :
    blob_tokens size ⦃ t => t.val = (size.val + 1048575) / 1048576 ⦄ := by
  unfold blob_tokens
  simp only [TOKEN_BYTES]
  step as ⟨i, hi⟩
  step as ⟨i1, hi1⟩
  rw [Nat.ceilDiv_eq_add_pred_div, hi] at hi1
  have hb : i1.val ≤ 65536 := by rw [hi1]; omega
  rw [UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac), hi1]
  omega

/-- Its chunks: one for each 64 KiB, begun or whole. -/
theorem chunks_spec (size : U64) (h : size.val ≤ 68719476736) :
    blob_chunks size ⦃ c => c.val = (size.val + 65535) / 65536 ⦄ := by
  unfold blob_chunks
  simp only [BLOB_CHUNK, lift, bind_ok]
  step as ⟨i, hi⟩
  have hc : (UScalar.cast UScalarTy.U64 i).val = 65536 := by
    rw [UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac), hi]
  step as ⟨i1, hi1⟩
  rw [Nat.ceilDiv_eq_add_pred_div, hc] at hi1
  have hb : i1.val ≤ 1048576 := by rw [hi1]; omega
  rw [UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac), hi1]
  omega

/-- The length of a chunk, whatever the size and the place: what is left of
the blob there, 64 KiB at most. It never panics. -/
theorem chunk_len_spec (size : U64) (index : U32) :
    blob_chunk_len size index ⦃ n => n.val = min (size.val - index.val * 65536) 65536 ⦄ := by
  unfold blob_chunk_len
  simp only [BLOB_CHUNK, lift, bind_ok]
  step as ⟨i, hi⟩
  have hc : (UScalar.cast UScalarTy.U64 i).val = 65536 := by
    rw [UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by scalar_tac), hi]
  have hf : (core.convert.num.FromU64U32.from index).val = index.val := by simp
  step as ⟨start, hs⟩
  rw [hf, hc] at hs
  have hm : (core.cmp.impls.OrdU64.min (core.num.U64.saturating_sub size start)
      (UScalar.cast UScalarTy.U64 i)).val = min (size.val - index.val * 65536) 65536 := by
    rw [core.cmp.impls.OrdU64.min_val, sat_sub_val, hc, hs]
  rw [UScalar.cast_val_mod_pow_of_inBounds_eq _ _ (by rw [hm]; scalar_tac), hm]

/-- What a blob has in its chunk `i`. -/
def chunkLen (size i : ℕ) : ℕ := min (size - i * 65536) 65536

theorem sum_chunks (size n : ℕ) :
    ((List.range n).map (chunkLen size)).sum = min size (n * 65536) := by
  induction n with
  | zero => simp
  | succ n ih =>
    rw [List.range_succ, List.map_append, List.sum_append, ih]
    simp only [List.map_cons, List.map_nil, List.sum_cons, List.sum_nil, chunkLen]
    omega

/-- The chunks of a blob are the blob: those that `blob_chunks` counts hold
something, 64 KiB at most, the others nothing, and together they have as many
bytes as the blob, so that a relay that takes each chunk with its length takes
what was paid for and no more. -/
theorem chunks_cover (size : U64) (h : size.val ≤ 68719476736) :
    ∃ c, blob_chunks size = ok c ∧
      (∀ index : U32, ∃ n, blob_chunk_len size index = ok n ∧ n.val = chunkLen size.val index.val ∧
        n.val ≤ 65536 ∧ (0 < n.val ↔ index.val < c.val)) ∧
      ((List.range c.val).map (chunkLen size.val)).sum = size.val := by
  obtain ⟨c, hc, hcv⟩ := ok_of_spec (chunks_spec size h)
  refine ⟨c, hc, fun index => ?_, ?_⟩
  · obtain ⟨n, hn, hnv⟩ := ok_of_spec (chunk_len_spec size index)
    refine ⟨n, hn, hnv, by omega, ?_⟩
    rw [hnv, hcv]; omega
  · rw [sum_chunks, hcv]; omega

/-- A blob that a relay takes costs the tokens of one request at most. -/
theorem tokens_of_a_blob (size : U64) (h : size.val ≤ 104923136) :
    blob_tokens size ⦃ t => t.val ≤ 128 ∧ size.val ≤ t.val * 1048576 ∧
      t.val * 1048576 < size.val + 1048576 ⦄ := by
  refine WP.spec_mono (tokens_spec size (by omega)) ?_
  intro t ht
  omega

theorem payload_fits_eq (len : Usize) : payload_fits len = ok (decide (len.val ≤ 131072)) := by
  unfold payload_fits
  simp only [MAX_PAYLOAD]
  obtain ⟨i, hi, hiv⟩ := ok_of_spec
    (UScalar.mul_spec (x := 128#usize) (y := 1024#usize) (by scalar_tac))
  simp only [hi, bind_ok, Result.ok.injEq, decide_eq_decide]
  constructor <;> intro h <;> scalar_tac

/-- How many recipients a message goes to at once: as many as the cost of
one request allows, one at least, 256 at most. -/
theorem recipients_spec (len : Usize) (h : len.val + 256 ≤ Usize.max) :
    recipients_at_once len ⦃ r => r.val = max 1 (min 256 (4194304 / (len.val + 256))) ⦄ := by
  unfold recipients_at_once
  simp only [MESSAGE_COST, SEND_COST, MAX_RECIPIENTS]
  step as ⟨i, hi⟩
  step as ⟨i1, hi1⟩
  step as ⟨i2, hi2⟩
  step as ⟨i3, hi3⟩
  simp only [core.cmp.impls.OrdUsize.clamp, UScalar.clamp]
  simp [massert]
  have hv : i3.val = 4194304 / (len.val + 256) := by rw [hi3, hi2, hi1, hi]
  split
  · simp only [WP.spec_ok]; scalar_tac
  · split
    · simp only [WP.spec_ok]; scalar_tac
    · simp only [WP.spec_ok]; omega

/-- A message that may be sent goes to one recipient at least and 256 at
most at once, and what the relay counts for it, a payload and 256 bytes for
each, is never more than the cost of one request. More recipients would be:
the apps send as few requests as that allows. -/
theorem one_request (len : Usize) (fits : payload_fits len = ok true) :
    recipients_at_once len ⦃ r => 1 ≤ r.val ∧ r.val ≤ 256 ∧
      r.val * (len.val + 256) ≤ 4194304 ∧
      (r.val = 256 ∨ 4194304 < (r.val + 1) * (len.val + 256)) ⦄ := by
  rw [payload_fits_eq, Result.ok.injEq, decide_eq_true_eq] at fits
  refine WP.spec_mono (recipients_spec len (by scalar_tac)) ?_
  intro r hr
  have hpos : 0 < len.val + 256 := by omega
  have hq := Nat.div_mul_le_self 4194304 (len.val + 256)
  have hq' : 4194304 < (len.val + 256) * (4194304 / (len.val + 256) + 1) :=
    Nat.lt_mul_div_succ 4194304 hpos
  generalize 4194304 / (len.val + 256) = q at *
  have hge : 31 ≤ q := by
    by_contra hlt
    have h1 : (len.val + 256) * (q + 1) ≤ 131328 * 31 := Nat.mul_le_mul (by omega) (by omega)
    omega
  by_cases hs : q ≤ 256
  · have e : r.val = q := by omega
    rw [e]
    exact ⟨by omega, hs, hq, Or.inr (by rw [Nat.mul_comm]; exact hq')⟩
  · have e : r.val = 256 := by omega
    rw [e]
    refine ⟨by omega, Nat.le_refl _, ?_, Or.inl rfl⟩
    exact (Nat.mul_le_mul_right _ (by omega)).trans hq

end hearth_proto
