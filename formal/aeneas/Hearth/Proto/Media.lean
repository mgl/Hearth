module
public import Hearth.Bytes
public import Hearth.Proto.Funs
@[expose] public section
open Aeneas Aeneas.Std Result Hearth
open hearth_proto

/-! The media packets of `crates/proto/src/media.rs`: `parse` takes exactly
the packets that `write` starts, and gives back what it wrote. -/

namespace hearth_proto.media

def MediaKind.byte : MediaKind → U8
  | .Voice => 1#u8
  | .Video => 2#u8
  | .Control => 3#u8
  | .Sound => 4#u8

/-- The header on the wire: kind, epoch, sender, counter. -/
def layout (h : MediaHeader) : List U8 :=
  h.kind.byte :: ((core.num.U32.to_be_bytes h.epoch).val ++ h.sender.val ++
    (core.num.U64.to_be_bytes h.counter).val)

@[simp]
theorem layout_length (h : MediaHeader) : (layout h).length = 21 := by
  simp [layout]

theorem byte_inj {a b : MediaKind} (h : a.byte = b.byte) : a = b := by
  rw [UScalar.eq_equiv_bv_eq] at h
  cases a <;> cases b <;> first | rfl | exact absurd h (by decide)

theorem layout_inj {a b : MediaHeader} (h : layout a = layout b) : a = b := by
  simp only [layout, List.cons.injEq] at h
  obtain ⟨hk, h⟩ := h
  obtain ⟨h, hc⟩ := List.append_inj h (by simp)
  obtain ⟨he, hs⟩ := List.append_inj h (by simp)
  have he := congrArg core.num.U32.from_be_bytes ((Array.eq_iff _ _).2 he)
  have hc := congrArg core.num.U64.from_be_bytes ((Array.eq_iff _ _).2 hc)
  simp only [u32_back, u64_back] at he hc
  have hs := (Array.eq_iff _ _).2 hs
  have hk := byte_inj hk
  cases a; cases b
  simp_all

/-- `MediaKind::of` gives the kind whose byte comes first, if any. -/
@[step]
theorem of_spec (pkt : Slice U8) :
    MediaKind.of pkt ⦃ (o : Option MediaKind) =>
      ∀ k, o = some k ↔ pkt.val.head? = some k.byte ⦄ := by
  unfold MediaKind.of
  simp only [core.slice.Slice.first, core.option.Option.Insts.CoreOpsTry_traitTry.branch,
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual]
  cases hh : pkt.val.head? with
  | none => simp
  | some b =>
    simp only [Option.some.injEq, bind_ok]
    split
    · simp only [WP.spec_ok]; intro k; rw [UScalar.eq_equiv_bv_eq]; cases k <;>
        first | exact iff_of_true rfl rfl | exact iff_of_false (by simp) (by decide)
    · simp only [WP.spec_ok]; intro k; rw [UScalar.eq_equiv_bv_eq]; cases k <;>
        first | exact iff_of_true rfl rfl | exact iff_of_false (by simp) (by decide)
    · simp only [WP.spec_ok]; intro k; rw [UScalar.eq_equiv_bv_eq]; cases k <;>
        first | exact iff_of_true rfl rfl | exact iff_of_false (by simp) (by decide)
    · simp only [WP.spec_ok]; intro k; rw [UScalar.eq_equiv_bv_eq]; cases k <;>
        first | exact iff_of_true rfl rfl | exact iff_of_false (by simp) (by decide)
    · next h1 h2 h3 h4 =>
      simp only [WP.spec_ok]
      rintro (_ | _ | _ | _) <;> simp only [reduceCtorEq, false_iff, MediaKind.byte]
      exacts [h1, h2, h3, h4]

theorem header_len_spec : HEADER_LEN ⦃ (n : Usize) => n.val = 21 ⦄ := by
  unfold HEADER_LEN
  step*

theorem discriminant_byte (k : MediaKind) :
    IScalar.hcast .U8 (read_discriminant k) = k.byte := by
  apply UScalar.eq_of_val_eq
  rw [IScalar.hcast_val_eq]
  cases k <;> simp [read_discriminant, MediaKind.read_discriminant, MediaKind.byte]

/-- `write` appends the header. -/
@[step]
theorem write_spec (h : MediaHeader) (out : alloc.vec.Vec U8)
    (hl : out.length + 21 ≤ Usize.max) :
    h.write out ⦃ (out' : alloc.vec.Vec U8) => out'.val = out.val ++ layout h ⦄ := by
  unfold MediaHeader.write
  step as ⟨i, hi⟩
  step as ⟨out1, h1⟩
  have l1 : out1.length = out.length + 1 := by simp [alloc.vec.Vec.length, h1]
  step as ⟨a, ha⟩
  step as ⟨s, hs⟩
  have ls : s.val = (core.num.U32.to_be_bytes h.epoch).val := by
    rw [hs]; simp [ha, core.num.U32.to_be_bytes, Array.to_slice]
  step as ⟨out2, h2⟩
  have l2 : out2.length = out.length + 5 := by
    have : s.val.length = 4 := by simp [ls]
    simp only [alloc.vec.Vec.length] at l1 ⊢
    rw [h2, List.length_append]; omega
  step as ⟨s1, hs1⟩
  have ls1 : s1.val = h.sender.val := by rw [hs1]; simp [Array.to_slice]
  step as ⟨out3, h3⟩
  have l3 : out3.length = out.length + 13 := by
    have : s1.val.length = 8 := by simp [ls1]
    simp only [alloc.vec.Vec.length] at l2 ⊢
    rw [h3, List.length_append]; omega
  step as ⟨a1, ha1⟩
  step as ⟨s2, hs2⟩
  have ls2 : s2.val = (core.num.U64.to_be_bytes h.counter).val := by
    rw [hs2]; simp [ha1, core.num.U64.to_be_bytes, Array.to_slice]
  step as ⟨out4, h4⟩
  have hk : i = h.kind.byte := hi.trans (discriminant_byte _)
  rw [h4, h3, h2, h1, ls, ls1, ls2, hk]
  simp [layout]

/-- A packet cut where the fields of the header end. -/
theorem cut (l : List U8) (b : U8) (h : l.head? = some b) :
    l = b :: (l.slice 1 5 ++ l.slice 5 13 ++ l.slice 13 21) ++ l.drop 21 := by
  match l, h with
  | x :: l, h =>
    simp only [List.head?_cons, Option.some.injEq] at h
    subst h
    simp only [List.slice, List.drop_succ_cons, List.drop_zero, List.cons_append,
      List.append_assoc]
    congr 1
    have e := fun n k => (List.take_append_drop n (l.drop k)).symm
    simp only [List.drop_drop] at e
    conv_lhs => rw [← List.drop_zero (l := l), e 4 0, e 8 (0 + 4), e 8 (0 + 4 + 8)]
    rfl

/-- Whatever comes, `parse` does not panic. It takes the packet when it
starts with a header, has room for the tag that follows, and is not too long:
then it gives this header, its bytes, and what follows. -/
theorem parse_spec (pkt : Slice U8) :
    MediaHeader.parse pkt ⦃ r => match r with
      | .Ok (h, head, body) => pkt.val = layout h ++ body.val ∧ head.val = layout h ∧
          16 ≤ body.length ∧ pkt.length ≤ 1100
      | .Err _ => ¬ ∃ h body, pkt.val = layout h ++ body ∧ 16 ≤ body.length ∧
          pkt.length ≤ 1100 ⦄ := by
  unfold MediaHeader.parse
  step with header_len_spec as ⟨i1, hi1⟩
  step as ⟨i2, hi2⟩
  have hmax : MAX_MEDIA_PACKET.val = 1100 := by simp [global_simps]
  by_cases hshort : pkt.length < 37
  · simp only [show pkt.len < i2 by scalar_tac, ↓reduceIte, WP.spec_ok, not_exists, not_and]
    intro h body he hb _
    have : pkt.length = 21 + body.length := by simp [Slice.length, he]
    omega
  by_cases hlong : pkt.length > 1100
  · simp only [show ¬ pkt.len < i2 by scalar_tac, show pkt.len > MAX_MEDIA_PACKET by scalar_tac,
      ↓reduceIte, WP.spec_ok, not_exists, not_and]
    intros; omega
  simp only [show ¬ pkt.len < i2 by scalar_tac, show ¬ pkt.len > MAX_MEDIA_PACKET by scalar_tac,
    ↓reduceIte]
  step as ⟨o, ho⟩
  cases o with
  | none =>
    simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_ok,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
    refine WP.spec_bind (Pₘ := fun _ => True) (by simp) fun v _ => ?_
    simp only [WP.spec_ok, not_exists, not_and]
    intro h body he
    exact absurd ((ho h.kind).2 (by simp [he, layout])) (by simp)
  | some k =>
    have hk := (ho k).1 rfl
    simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_ok]
    step as ⟨s, hs, _⟩
    step as ⟨r1, hr1⟩
    cases r1 with
    | Err e => scalar_tac
    | Ok a =>
    simp only [core.result.Result.unwrap, bind_ok]
    step with Hearth.from32_spec as ⟨epoch, hep⟩
    step as ⟨s1, hs1, _⟩
    step as ⟨r2, hr2⟩
    cases r2 with
    | Err e => scalar_tac
    | Ok sender =>
    simp only [bind_ok]
    step as ⟨s2, hs2, _⟩
    step as ⟨r3, hr3⟩
    cases r3 with
    | Err e => scalar_tac
    | Ok a1 =>
    simp only [bind_ok]
    step with Hearth.from64_spec as ⟨counter, hco⟩
    step as ⟨s3, hs3, _⟩
    step as ⟨s4, hs4, hl4⟩
    have hhead : k.byte :: (pkt.val.slice 1 5 ++ pkt.val.slice 5 13 ++ pkt.val.slice 13 21)
        = layout { kind := k, epoch, sender, counter } := by
      simp only [layout, hep, hco, u32_forth, u64_forth, hr1.1, hr2.1, hr3.1, hs, hs1, hs2]
    have hc := cut _ _ hk
    rw [hhead] at hc
    have hs4' : s4.val = pkt.val.drop 21 := by rw [hs4, hi1]
    refine ⟨by rw [hs4']; exact hc, ?_, by omega, by omega⟩
    rw [hs3, hi1]
    simp only [List.slice, List.drop_zero, Nat.sub_zero]
    conv_lhs => rw [hc]
    rw [List.take_append_of_le_length (by simp), List.take_of_length_le (by simp)]

/-- A packet that `write` starts is parsed as what it wrote, and `parse` takes
no other. -/
theorem parse_iff (pkt : Slice U8) (h : MediaHeader) (body : List U8)
    (hb : 16 ≤ body.length) (hl : pkt.length ≤ 1100) (he : pkt.val = layout h ++ body) :
    MediaHeader.parse pkt ⦃ r => ∃ head rest, r = .Ok (h, head, rest) ∧ rest.val = body ⦄ := by
  apply WP.spec_mono (parse_spec pkt)
  rintro (⟨h', head, rest⟩ | e) hr
  · obtain ⟨hp, -, -, -⟩ := hr
    rw [he] at hp
    obtain ⟨h1, h2⟩ := List.append_inj hp (by simp)
    exact ⟨head, rest, by rw [layout_inj h1], h2.symm⟩
  · exact absurd ⟨h, body, he, hb, hl⟩ hr

/-- The time of the relay, then the packet. -/
theorem stamp_spec (ms : U32) (pkt : Slice U8) (h : pkt.length + 4 ≤ Usize.max) :
    stamp ms pkt ⦃ (d : alloc.vec.Vec U8) =>
      d.val = (core.num.U32.to_be_bytes ms).val ++ pkt.val ⦄ := by
  unfold stamp
  have hs : STAMP_LEN.val = 4 := by simp [global_simps]
  step as ⟨i, hi⟩
  step with Hearth.to32_spec as ⟨a, ha⟩
  step as ⟨s, hs⟩
  have ls : s.val = (core.num.U32.to_be_bytes ms).val := by
    rw [hs, ha]; simp [Array.to_slice]
  have l : s.val.length = 4 := by simp [ls]
  step as ⟨out1, h1⟩
  · simp only [alloc.vec.Vec.with_capacity, Slice.length]
    simp only [Slice.length] at h
    have : (alloc.vec.Vec.new U8).length = 0 := by simp
    omega
  have h1 : out1.val = s.val := by simpa [alloc.vec.Vec.with_capacity] using h1
  have l1 : out1.length = 4 := by simp only [alloc.vec.Vec.length, h1, l]
  step as ⟨d, hd⟩
  rw [hd, h1, ls]

/-- `unstamp` takes apart what `stamp` made, and nothing else. -/
theorem unstamp_spec (d : Slice U8) :
    unstamp d ⦃ (o : Option (U32 × Slice U8)) => ∀ ms pkt,
      o = some (ms, pkt) ↔ d.val = (core.num.U32.to_be_bytes ms).val ++ pkt.val ⦄ := by
  unfold unstamp
  simp only [core.slice.Slice.split_first_chunk]
  split
  · next h =>
    simp only [bind_ok, core.option.Option.Insts.CoreOpsTry_traitTry.branch]
    step with Hearth.from32_spec as ⟨i, hi⟩
    intro ms pkt
    simp only [Option.some.injEq, Prod.mk.injEq]
    constructor
    · rintro ⟨rfl, rfl⟩
      rw [hi, u32_forth]
      simp
    · intro he
      have ha : (Array.from (n := 4#usize) (d.val.take 4) (by simp; scalar_tac)) =
          core.num.U32.to_be_bytes ms := by
        rw [Array.eq_iff, Array.from_val, he, List.take_append_of_le_length (by simp),
          List.take_of_length_le (by simp)]
      constructor
      · rw [hi]; exact (congrArg _ ha).trans (u32_back ms)
      · rw [Slice.eq_iff]; simp [he]
  · next h =>
    simp only [bind_ok, core.option.Option.Insts.CoreOpsTry_traitTry.branch,
      core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual, WP.spec_ok]
    intro ms pkt
    simp only [reduceCtorEq, false_iff]
    intro he
    apply h
    simp [Slice.length, he]

end hearth_proto.media
