module
public import Hearth.Bytes
public import Hearth.Proto.Funs
@[expose] public section
open Aeneas Aeneas.Std Result Hearth
open hearth_proto

/-! The media packets of `crates/proto/src/media.rs`: the first byte holds
the kind and the version, `parse` takes exactly the packets that `write`
starts with a kind and a version that go together, and gives back what it
wrote. -/

namespace hearth_proto.media

def MediaKind.code : MediaKind → Nat
  | .Voice => 1
  | .Video => 2
  | .Control => 3
  | .Sound => 4

def Version.code : Version → Nat
  | .Only => 0
  | .Full => 1
  | .Light => 2

/-- The first byte as a number: the kind in the low half, the version in the
high half. -/
def first (k : MediaKind) (v : Version) : Nat := k.code + 16 * v.code

/-- The first byte of a packet. -/
def tag (k : MediaKind) (v : Version) : U8 := ⟨BitVec.ofNat 8 (first k v)⟩

theorem tag_val (k : MediaKind) (v : Version) : (tag k v).val = first k v := by
  cases k <;> cases v <;> rfl

/-- What a reader takes: only the first version says what is for all the
members of a call. -/
def Taken (k : MediaKind) (v : Version) : Prop := k = .Control → v = .Only

theorem first_inj {k k' : MediaKind} {v v' : Version} (h : first k v = first k' v') :
    k = k' ∧ v = v' := by
  cases k <;> cases k' <;> cases v <;> cases v' <;>
    simp [first, MediaKind.code, Version.code] at h ⊢

theorem and15 (b : U8) : (b &&& 15#u8).val = b.val % 16 := by
  rw [UScalar.val_and]
  exact Nat.and_two_pow_sub_one_eq_mod b.val 4

theorem lit : ((⟨0#8⟩ : U8).val = 0 ∧ (⟨1#8⟩ : U8).val = 1 ∧ (⟨2#8⟩ : U8).val = 2) ∧
    (⟨3#8⟩ : U8).val = 3 ∧ (⟨4#8⟩ : U8).val = 4 := by
  refine ⟨⟨rfl, rfl, rfl⟩, rfl, rfl⟩

theorem kind_eq_spec (a b : MediaKind) :
    MediaKind.Insts.CoreCmpPartialEqMediaKind.eq a b ⦃ r => r ↔ a = b ⦄ := by
  unfold MediaKind.Insts.CoreCmpPartialEqMediaKind.eq
  cases a <;> cases b <;> simp [MediaKind.read_discriminant]

/-- `read_kind` takes the byte of a kind and a version it knows, when the two
go together, and no other: a version above 2 is refused, and so is a kind
outside 1..4. -/
@[step]
theorem read_kind_spec (b : U8) :
    read_kind b ⦃ o => ∀ k v, o = some (k, v) ↔ b.val = first k v ∧ Taken k v ⦄ := by
  unfold read_kind
  simp only [lift, bind_ok]
  have ha := and15 b
  split
  case h_5 =>
    next x1 x2 x3 x4 =>
    have h1 : (b &&& 15#u8).val ≠ 1 := fun h => x1 (UScalar.eq_of_val_eq h)
    have h2 : (b &&& 15#u8).val ≠ 2 := fun h => x2 (UScalar.eq_of_val_eq h)
    have h3 : (b &&& 15#u8).val ≠ 3 := fun h => x3 (UScalar.eq_of_val_eq h)
    have h4 : (b &&& 15#u8).val ≠ 4 := fun h => x4 (UScalar.eq_of_val_eq h)
    rw [ha] at h1 h2 h3 h4
    simp only [WP.spec_ok]
    intro k v
    cases k <;> cases v <;>
      simp [first, MediaKind.code, Version.code, Taken] <;> omega
  all_goals
    next hk =>
    step as ⟨i1, hi1⟩
    rw [Nat.shiftRight_eq_div_pow] at hi1
    rw [hk] at ha
    simp only [lit] at ha
    clear hk
    split
    case h_4 =>
      next x0 x1 x2 =>
      have h0 : i1.val ≠ 0 := fun h => x0 (UScalar.eq_of_val_eq h)
      have h1 : i1.val ≠ 1 := fun h => x1 (UScalar.eq_of_val_eq h)
      have h2 : i1.val ≠ 2 := fun h => x2 (UScalar.eq_of_val_eq h)
      simp only [WP.spec_ok]
      intro k v
      cases k <;> cases v <;>
        simp [first, MediaKind.code, Version.code, Taken] <;> omega
    all_goals
      simp only [lit] at hi1
      try
        refine WP.spec_bind (core.cmp.PartialEq.ne.trait_default.spec _ _ _
          (kind_eq_spec _ _)) fun bb hb => ?_
        simp at hb
        subst hb
      simp
      intro k v
      cases k <;> cases v <;>
        simp [first, MediaKind.code, Version.code, Taken] <;> omega

theorem kind_code (k : MediaKind) :
    (IScalar.hcast .U8 (read_discriminant k)).val = k.code := by
  rw [IScalar.hcast_val_eq]
  cases k <;> simp [read_discriminant, MediaKind.read_discriminant, MediaKind.code]

theorem version_code (v : Version) :
    (IScalar.hcast .U8 (read_discriminant v)).val = v.code := by
  rw [IScalar.hcast_val_eq]
  cases v <;> simp [read_discriminant, Version.read_discriminant, Version.code]

/-- `kind_byte` gives the first byte of a packet. -/
@[step]
theorem kind_byte_spec (k : MediaKind) (v : Version) :
    kind_byte k v ⦃ i => i = tag k v ⦄ := by
  unfold kind_byte
  step*
  have hi : i = ⟨BitVec.ofNat 8 k.code⟩ :=
    UScalar.eq_of_val_eq (by rw [i_post, kind_code]; cases k <;> rfl)
  have h1 : i1 = ⟨BitVec.ofNat 8 v.code⟩ :=
    UScalar.eq_of_val_eq (by rw [i1_post, version_code]; cases v <;> rfl)
  have h2 : i2 = ⟨BitVec.ofNat 8 (16 * v.code)⟩ :=
    UScalar.eq_of_val_eq (by rw [i2_post, h1]; cases v <;> first | rfl | (simp [Version.code, U8.size, U8.numBits]; done) | (simp [Version.code, U8.size, U8.numBits]; rfl))
  rw [hi, h2]
  cases k <;> cases v <;> rfl

theorem tag_inj {k k' : MediaKind} {v v' : Version} (h : tag k v = tag k' v') :
    k = k' ∧ v = v' :=
  first_inj (by rw [← tag_val, ← tag_val, h])

/-- `MediaKind::of` gives the kind that the first byte holds, when a reader
takes this byte. -/
@[step]
theorem of_spec (pkt : Slice U8) :
    MediaKind.of pkt ⦃ (o : Option MediaKind) =>
      ∀ k, o = some k ↔ ∃ v, pkt.val.head? = some (tag k v) ∧ Taken k v ⦄ := by
  unfold MediaKind.of
  simp only [core.slice.Slice.first, core.option.Option.Insts.CoreOpsTry_traitTry.branch,
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual]
  cases hh : pkt.val.head? with
  | none => simp
  | some b =>
    simp only [Option.some.injEq, bind_ok]
    step as ⟨o, ho⟩
    cases o with
    | none =>
      simp only [core.option.Option.map, WP.spec_ok, reduceCtorEq, false_iff, not_exists, not_and]
      rintro k v rfl ht
      exact absurd ((ho k v).2 ⟨tag_val k v, ht⟩) (by simp)
    | some kv =>
      obtain ⟨k', v'⟩ := kv
      obtain ⟨hb, ht⟩ := (ho k' v').1 rfl
      have hb : b = tag k' v' := UScalar.eq_of_val_eq (hb.trans (tag_val _ _).symm)
      subst hb
      simp [core.option.Option.map,
        MediaKind.of.closure.Insts.CoreOpsFunctionFnOnceTuplePairMediaKindVersionMediaKind.call_once]
      intro k
      constructor
      · rintro rfl; exact ⟨v', rfl, ht⟩
      · rintro ⟨v, hv, -⟩; exact (tag_inj hv).1

/-- `Version::of` gives the version that the first byte holds, when a reader
takes this byte. -/
@[step]
theorem version_of_spec (pkt : Slice U8) :
    Version.of pkt ⦃ (o : Option Version) =>
      ∀ v, o = some v ↔ ∃ k, pkt.val.head? = some (tag k v) ∧ Taken k v ⦄ := by
  unfold Version.of
  simp only [core.slice.Slice.first, core.option.Option.Insts.CoreOpsTry_traitTry.branch,
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual]
  cases hh : pkt.val.head? with
  | none => simp
  | some b =>
    simp only [Option.some.injEq, bind_ok]
    step as ⟨o, ho⟩
    cases o with
    | none =>
      simp only [core.option.Option.map, WP.spec_ok, reduceCtorEq, false_iff, not_exists, not_and]
      rintro v k rfl ht
      exact absurd ((ho k v).2 ⟨tag_val k v, ht⟩) (by simp)
    | some kv =>
      obtain ⟨k', v'⟩ := kv
      obtain ⟨hb, ht⟩ := (ho k' v').1 rfl
      have hb : b = tag k' v' := UScalar.eq_of_val_eq (hb.trans (tag_val _ _).symm)
      subst hb
      simp [core.option.Option.map,
        Version.of.closure.Insts.CoreOpsFunctionFnOnceTuplePairMediaKindVersionVersion.call_once]
      intro v
      constructor
      · rintro rfl; exact ⟨k', rfl, ht⟩
      · rintro ⟨k, hk, -⟩; exact (tag_inj hk).2

/-- A byte whose high half is above 2 is of no version that the code knows:
the packet is of no kind and of no version. -/
theorem unknown_version (b : U8) (h : 3 ≤ b.val / 16) : read_kind b ⦃ o => o = none ⦄ := by
  apply WP.spec_mono (read_kind_spec b)
  rintro (_ | ⟨k, v⟩) ho
  · rfl
  · have := ((ho k v).1 rfl).1
    cases k <;> cases v <;> simp [first, MediaKind.code, Version.code] at this <;> omega

/-- The header on the wire: kind and version, epoch, sender, counter. -/
def layout (h : MediaHeader) : List U8 :=
  tag h.kind h.version :: ((core.num.U32.to_be_bytes h.epoch).val ++ h.sender.val ++
    (core.num.U64.to_be_bytes h.counter).val)

@[simp]
theorem layout_length (h : MediaHeader) : (layout h).length = 21 := by
  simp [layout]

theorem layout_inj {a b : MediaHeader} (h : layout a = layout b) : a = b := by
  simp only [layout, List.cons.injEq] at h
  obtain ⟨hk, h⟩ := h
  obtain ⟨h, hc⟩ := List.append_inj h (by simp)
  obtain ⟨he, hs⟩ := List.append_inj h (by simp)
  have he := congrArg core.num.U32.from_be_bytes ((Array.eq_iff _ _).2 he)
  have hc := congrArg core.num.U64.from_be_bytes ((Array.eq_iff _ _).2 hc)
  simp only [u32_back, u64_back] at he hc
  have hs := (Array.eq_iff _ _).2 hs
  obtain ⟨hk, hv⟩ := tag_inj hk
  cases a; cases b
  simp_all

theorem header_len_spec : HEADER_LEN ⦃ (n : Usize) => n.val = 21 ⦄ := by
  unfold HEADER_LEN
  step*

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
  rw [h4, h3, h2, h1, ls, ls1, ls2, hi]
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
starts with a header whose kind and version go together, has room for the tag
that follows, and is not too long: then it gives this header, its bytes, and
what follows. -/
theorem parse_spec (pkt : Slice U8) :
    MediaHeader.parse pkt ⦃ r => match r with
      | .Ok (h, head, body) => pkt.val = layout h ++ body.val ∧ head.val = layout h ∧
          Taken h.kind h.version ∧ 16 ≤ body.length ∧ pkt.length ≤ 1100
      | .Err _ => ¬ ∃ h body, pkt.val = layout h ++ body ∧ Taken h.kind h.version ∧
          16 ≤ body.length ∧ pkt.length ≤ 1100 ⦄ := by
  unfold MediaHeader.parse
  step with header_len_spec as ⟨i1, hi1⟩
  step as ⟨i2, hi2⟩
  have hmax : MAX_MEDIA_PACKET.val = 1100 := by simp [global_simps]
  by_cases hshort : pkt.length < 37
  · simp only [show pkt.len < i2 by scalar_tac, ↓reduceIte, WP.spec_ok, not_exists, not_and]
    intro h body he _ hb _
    have : pkt.length = 21 + body.length := by simp [Slice.length, he]
    omega
  by_cases hlong : pkt.length > 1100
  · simp only [show ¬ pkt.len < i2 by scalar_tac, show pkt.len > MAX_MEDIA_PACKET by scalar_tac,
      ↓reduceIte, WP.spec_ok, not_exists, not_and]
    intros; omega
  simp only [show ¬ pkt.len < i2 by scalar_tac, show ¬ pkt.len > MAX_MEDIA_PACKET by scalar_tac,
    ↓reduceIte]
  step as ⟨b, hb⟩
  have hhd : pkt.val.head? = some b := by
    have hne : pkt.val ≠ [] := by intro h; simp [Slice.length, h] at hshort
    obtain ⟨x, l, hp⟩ := List.exists_cons_of_ne_nil hne
    simp [hb, hp]
  step as ⟨o, ho⟩
  cases o with
  | none =>
    simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_ok,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
    refine WP.spec_bind (Pₘ := fun _ => True) (by simp) fun v _ => ?_
    simp only [WP.spec_ok, not_exists, not_and]
    intro h body he ht
    have hbt : b = tag h.kind h.version := by
      rw [he] at hhd; simpa [layout] using hhd.symm
    exact absurd ((ho h.kind h.version).2 ⟨by rw [hbt, tag_val], ht⟩) (by simp)
  | some kv =>
    obtain ⟨k, v⟩ := kv
    obtain ⟨hbv, ht⟩ := (ho k v).1 rfl
    have hk : pkt.val.head? = some (tag k v) := by
      rw [hhd, UScalar.eq_of_val_eq (hbv.trans (tag_val k v).symm)]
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
    have hhead : tag k v :: (pkt.val.slice 1 5 ++ pkt.val.slice 5 13 ++ pkt.val.slice 13 21)
        = layout { kind := k, version := v, epoch, sender, counter } := by
      simp only [layout, hep, hco, u32_forth, u64_forth, hr1.1, hr2.1, hr3.1, hs, hs1, hs2]
    have hc := cut _ _ hk
    rw [hhead] at hc
    have hs4' : s4.val = pkt.val.drop 21 := by rw [hs4, hi1]
    refine ⟨by rw [hs4']; exact hc, ?_, ht, by omega, by omega⟩
    rw [hs3, hi1]
    simp only [List.slice, List.drop_zero, Nat.sub_zero]
    conv_lhs => rw [hc]
    rw [List.take_append_of_le_length (by simp), List.take_of_length_le (by simp)]

/-- A packet that `write` starts, with a kind and a version that go together,
is parsed as what it wrote: kind, version, epoch, sender and counter. -/
theorem parse_iff (pkt : Slice U8) (h : MediaHeader) (body : List U8)
    (ht : Taken h.kind h.version)
    (hb : 16 ≤ body.length) (hl : pkt.length ≤ 1100) (he : pkt.val = layout h ++ body) :
    MediaHeader.parse pkt ⦃ r => ∃ head rest, r = .Ok (h, head, rest) ∧ rest.val = body ⦄ := by
  apply WP.spec_mono (parse_spec pkt)
  rintro (⟨h', head, rest⟩ | e) hr
  · obtain ⟨hp, -, -, -, -⟩ := hr
    rw [he] at hp
    obtain ⟨h1, h2⟩ := List.append_inj hp (by simp)
    exact ⟨head, rest, by rw [layout_inj h1], h2.symm⟩
  · exact absurd ⟨h, body, he, ht, hb, hl⟩ hr

/-- `write` does not look at what goes together, `parse` does: a packet of
control that says another version than the first is refused. -/
theorem parse_refuses (pkt : Slice U8) (h : MediaHeader) (body : List U8)
    (ht : ¬ Taken h.kind h.version) (he : pkt.val = layout h ++ body) :
    MediaHeader.parse pkt ⦃ r => ∃ e, r = .Err e ⦄ := by
  apply WP.spec_mono (parse_spec pkt)
  rintro (⟨h', head, rest⟩ | e) hr
  · obtain ⟨hp, -, ht', -, -⟩ := hr
    rw [he] at hp
    obtain ⟨h1, -⟩ := List.append_inj hp (by simp)
    rw [layout_inj h1] at ht
    exact absurd ht' ht
  · exact ⟨e, rfl⟩

/-- A packet whose first byte says a version that the code does not know is
refused, whatever the rest. -/
theorem parse_unknown_version (pkt : Slice U8) (b : U8) (hb : pkt.val.head? = some b)
    (hv : 3 ≤ b.val / 16) :
    MediaHeader.parse pkt ⦃ r => ∃ e, r = .Err e ⦄ := by
  apply WP.spec_mono (parse_spec pkt)
  rintro (⟨h, head, rest⟩ | e) hr
  · obtain ⟨hp, -, -, -, -⟩ := hr
    rw [hp] at hb
    have hbt : b = tag h.kind h.version := by simpa [layout] using hb.symm
    have hf := tag_val h.kind h.version
    rw [← hbt] at hf
    generalize h.kind = k at hf
    generalize h.version = v at hf
    cases k <;> cases v <;> simp [first, MediaKind.code, Version.code] at hf <;> omega
  · exact ⟨e, rfl⟩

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
