import Hearth.Crypto.Funs
import Hearth.Crypto.File

/-! The nonce of a media packet (`crates/crypto/src/media.rs`, `nonce`): the
epoch of the key, then the counter of the packet. -/

open Aeneas Aeneas.Std Result hearth_crypto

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

end hearth_crypto.media
