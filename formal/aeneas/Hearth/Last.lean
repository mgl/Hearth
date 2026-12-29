module
public import Mathlib.Data.List.Basic
@[expose] public section

/-! What a memory of bounded size keeps. -/

/-- The last `n` elements of a list. -/
def last {α : Type _} (n : ℕ) (l : List α) : List α := l.drop (l.length - n)

theorem last_of_le {α : Type _} {n : ℕ} {l : List α} (h : l.length ≤ n) : last n l = l := by
  rw [last, Nat.sub_eq_zero_of_le h, List.drop_zero]

theorem length_last {α : Type _} (n : ℕ) (l : List α) : (last n l).length ≤ n := by
  rw [last, List.length_drop]; omega

theorem mem_of_mem_last {α : Type _} {n : ℕ} {l : List α} {x : α} (h : x ∈ last n l) : x ∈ l :=
  List.mem_of_mem_drop h

theorem last_append {α : Type _} (n : ℕ) (a t : List α) :
    last n (last n a ++ t) = last n (a ++ t) := by
  unfold last
  by_cases h : a.length ≤ n
  · rw [Nat.sub_eq_zero_of_le h, List.drop_zero]
  · have e : a ++ t = a.take (a.length - n) ++ (a.drop (a.length - n) ++ t) := by
      rw [← List.append_assoc, List.take_append_drop]
    conv_rhs => rw [e]
    generalize hp : a.take (a.length - n) = p
    generalize hq : a.drop (a.length - n) = q
    have hpq : p.length + q.length = a.length := by
      rw [← hp, ← hq, List.length_take, List.length_drop]; omega
    have hqn : q.length = n := by rw [← hq, List.length_drop]; omega
    have hk : (p ++ (q ++ t)).length - n = p.length + ((q ++ t).length - n) := by
      simp only [List.length_append]; omega
    rw [hk, ← List.drop_drop, List.drop_left' rfl, List.length_append]

/-- An element is kept until `n` others came after it. -/
theorem mem_last {α : Type _} {n : ℕ} (a t : List α) (x : α) (h : t.length < n) :
    x ∈ last n (a ++ [x] ++ t) := by
  rw [last, List.append_assoc, List.drop_append_of_le_length]
  · simp
  · simp only [List.length_append, List.length_singleton]; omega
