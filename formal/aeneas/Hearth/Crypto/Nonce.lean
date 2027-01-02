import Hearth.Crypto.Funs
import Hearth.Crypto.File
import Hearth.Crypto.Chain

/-! The nonce of a media packet (`crates/crypto/src/media.rs`, `nonce`): the
epoch of the key, then the counter of the packet. And the counters that a
sender gives to its packets (`not_before`, `count`): each is above the one
before, wherever the packets are said to start. -/

open Aeneas Aeneas.Std Result hearth_crypto
open hearth_crypto.sender_key (ok_of_spec)

namespace hearth_crypto.media

/-- The epoch, then the counter. -/
def nonceOf (epoch : U32) (counter : U64) : List U8 :=
  (core.num.U32.to_be_bytes epoch).val ++ (core.num.U64.to_be_bytes counter).val

theorem nonce_spec (epoch : U32) (counter : U64) :
    nonce epoch counter ⦃ (n : Array U8 12#usize) => n.val = nonceOf epoch counter ⦄ := by
  unfold nonce
  step as ⟨s, back, h1, h2, hb⟩
  step with Hearth.to32_spec as ⟨a, ha⟩
  step as ⟨s1, hs1⟩
  step as ⟨s2, hs2⟩
  step as ⟨s3, back1, h3, h4, hb1⟩
  step with Hearth.to64_spec as ⟨a1, ha1⟩
  step as ⟨s4, hs4⟩
  step as ⟨s5, hs5⟩
  have e1 : (back s2).val = (core.num.U32.to_be_bytes epoch).val ++ List.replicate 8 0#u8 := by
    rw [hb, hs2, hs1, ha]
    have := file.setSlice_mid [] (List.replicate 4 0#u8) (List.replicate 8 0#u8)
      (core.num.U32.to_be_bytes epoch).val (by simp)
    simpa [Array.to_slice, Array.repeat] using this
  rw [hb1, e1, hs5, hs4, ha1]
  have := file.setSlice_mid (core.num.U32.to_be_bytes epoch).val (List.replicate 8 0#u8) []
    (core.num.U64.to_be_bytes counter).val (by simp)
  simpa [nonceOf, Array.to_slice] using this

/-- No two packets share a nonce, unless they have the same epoch and the
same counter. -/
theorem nonce_inj {e e' : U32} {c c' : U64} (h : nonceOf e c = nonceOf e' c') :
    e = e' ∧ c = c' := by
  obtain ⟨he, hc⟩ := List.append_inj h (by simp)
  have he := (Array.eq_iff _ _).2 he
  have hc := (Array.eq_iff _ _).2 hc
  exact ⟨by simpa using congrArg core.num.U32.from_be_bytes he,
    by simpa using congrArg core.num.U64.from_be_bytes hc⟩

/-- `not_before` gives the larger of the two: never less than the counter. -/
@[step]
theorem not_before_spec (counter «at» : U64) :
    not_before counter «at» ⦃ r => r.val = max counter.val «at».val ⦄ := by
  unfold not_before
  simp

/-- `count` gives the counter to the packet, and moves it by the frames of
the packet, one at least: as long as that fits in 64 bits. -/
@[step]
theorem count_spec (counter frames : U64)
    (h : counter.val + max frames.val 1 ≤ U64.max) :
    count counter frames ⦃ r => r.1 = counter ∧ r.2.val = counter.val + max frames.val 1 ⦄ := by
  unfold count
  simp only [lift, bind_ok]
  have hm : (core.cmp.impls.OrdU64.max frames 1#u64).val = max frames.val 1 := by simp
  step as ⟨c, hc⟩
  simp [hc, hm]

/-- When it does not fit, `count` stops there (a panic of the program, when
it is built to check its additions): no counter is given. -/
theorem count_full (counter frames : U64)
    (h : U64.max < counter.val + max frames.val 1) :
    count counter frames = fail .integerOverflow := by
  unfold count
  simp only [lift, bind_ok]
  have hm : (core.cmp.impls.OrdU64.max frames 1#u64).val = max frames.val 1 := by simp
  have ha : counter + core.cmp.impls.OrdU64.max frames 1#u64 = fail .integerOverflow := by
    have hn : ¬ UScalar.inBounds .U64 (counter.val + max frames.val 1) := by
      simp only [UScalar.inBounds]; scalar_tac
    have ho := UScalar.tryMkOpt_eq .U64 (counter.val + max frames.val 1)
    show UScalar.add _ _ = _
    rw [UScalar.add, hm, UScalar.tryMk]
    cases ht : UScalar.tryMkOpt .U64 (counter.val + max frames.val 1) with
    | none => simp [ofOption]
    | some y => rw [ht] at ho; exact absurd ho.2 hn
  rw [ha]
  simp

theorem bind_ok_inv {α β : Type _} {m : Result α} {f : α → Result β} {r : β}
    (h : (m >>= f) = ok r) : ∃ x, m = ok x ∧ f x = ok r := by
  cases e : m <;> simp_all

/-- What a sender does for a packet (`MediaSender::seal_at`, then
`seal_kind`; without a place, `seal_kind` alone): the counter of the
packet, and the counter after it. -/
def sealed (counter : U64) (packet : Option U64 × U64) : Result (U64 × U64) := do
  let c ← match packet.1 with
    | some «at» => not_before counter «at»
    | none => ok counter
  count c packet.2

/-- The counters of the packets that a sender seals one after the other, and
its counter at the end. -/
def sealedAll (counter : U64) : List (Option U64 × U64) → Result (List U64 × U64)
  | [] => ok ([], counter)
  | p :: l => do
    let (u, c) ← sealed counter p
    let (us, c') ← sealedAll c l
    ok (u :: us, c')

theorem sealed_ok {counter : U64} {packet : Option U64 × U64} {u c : U64}
    (h : sealed counter packet = ok (u, c)) : counter.val ≤ u.val ∧ u.val < c.val := by
  obtain ⟨a, frames⟩ := packet
  have key : ∀ c0 : U64, count c0 frames = ok (u, c) → c0.val = u.val ∧ u.val < c.val := by
    intro c0 h
    by_cases hf : c0.val + max frames.val 1 ≤ U64.max
    · obtain ⟨r, hr, h1, h2⟩ := ok_of_spec (count_spec c0 frames hf)
      rw [h, ok.injEq] at hr
      subst hr
      simp only at h1 h2
      rw [h1]
      omega
    · rw [count_full c0 frames (by omega)] at h
      simp at h
  unfold sealed at h
  cases a with
  | none =>
    simp only [bind_ok] at h
    have := key counter h
    omega
  | some a =>
    obtain ⟨c0, hc0, hm⟩ := ok_of_spec (not_before_spec counter a)
    simp only [hc0, bind_ok] at h
    have := key c0 h
    omega

/-- Whatever packets a sender seals and wherever each is said to start, the
counters that it gives go up: each is above all those before it, none is
below where the sender started, and the sender ends above them all. -/
theorem sealedAll_increasing (l : List (Option U64 × U64)) (counter : U64)
    (us : List U64) (c : U64) (h : sealedAll counter l = ok (us, c)) :
    us.Pairwise (fun a b => a.val < b.val) ∧
      (∀ u ∈ us, counter.val ≤ u.val ∧ u.val < c.val) ∧ counter.val ≤ c.val := by
  induction l generalizing counter us c with
  | nil =>
    simp only [sealedAll, ok.injEq, Prod.mk.injEq] at h
    obtain ⟨rfl, rfl⟩ := h
    simp
  | cons p l ih =>
    simp only [sealedAll] at h
    obtain ⟨⟨u, c1⟩, hs, h⟩ := bind_ok_inv h
    obtain ⟨⟨us', c'⟩, hl, h⟩ := bind_ok_inv h
    simp at h
    obtain ⟨rfl, rfl⟩ := h
    obtain ⟨h1, h2⟩ := sealed_ok hs
    obtain ⟨i1, i2, i3⟩ := ih c1 us' c' hl
    refine ⟨List.pairwise_cons.2 ⟨fun b hb => ?_, i1⟩, ?_, by omega⟩
    · have := (i2 b hb).1; omega
    · intro x hx
      rcases List.mem_cons.1 hx with rfl | hx
      · omega
      · have := i2 x hx; omega

/-- So no nonce serves twice for the packets that a sender seals under a
key, whatever their places. -/
theorem sealedAll_nonces (l : List (Option U64 × U64)) (epoch : U32) (counter : U64)
    (us : List U64) (c : U64) (h : sealedAll counter l = ok (us, c)) :
    (us.map (nonceOf epoch)).Nodup := by
  have hp := (sealedAll_increasing l counter us c h).1
  have hn : us.Nodup := hp.imp fun h e => by rw [e] at h; omega
  exact hn.map fun a b hab => (nonce_inj hab).2

end hearth_crypto.media
