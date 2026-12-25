module
public import Aeneas
@[expose] public section
open Aeneas Aeneas.Std Result

/-! Types of other crates that the code of `hearth-proto` names. -/

/-- What an error of the system holds is not looked at. -/
@[rust_type "core::io::error::Error"]
def core.io.error.Error : Type := Unit

/-- The elements that `Vec::drain` takes out. -/
@[rust_type "alloc::vec::drain::Drain"]
def alloc.vec.drain.Drain (T : Type _) (_A : Type _) : Type _ := List T
