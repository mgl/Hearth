//! What postcard writes for a type, as text: the fields of its types in
//! order, and the variants of its enums. Whatever changes this text changes
//! the format; a value kept in a file would only show it for what it holds.

use serde::de::value::{Error, U32Deserializer};
use serde::de::{
    DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer, MapAccess,
    SeqAccess, VariantAccess, Visitor,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub fn of<T: DeserializeOwned>() -> String {
    let (mut types, mut root) = (Types::default(), String::new());
    // each time, the enums show another variant
    while root.is_empty() || types.unfinished {
        root.clear();
        types.unfinished = false;
        T::deserialize(Shape(&mut types, &mut root)).expect("a type that takes any value");
    }
    let mut text = format!("{root}\n");
    for (name, fields) in types.structs {
        for fields in fields {
            let _ = write!(text, "\nstruct {name}\n{fields}");
        }
    }
    for (name, variants) in types.enums {
        let name = name.split(':').next().unwrap_or_default();
        let _ = writeln!(text, "\nenum {name}");
        for (i, v) in variants.iter().enumerate() {
            let _ = writeln!(text, "  {i} {}", v.shape);
        }
    }
    text
}

/// Whether types of the shape `now` read what those of the shape `then` wrote:
/// they are the same, but for variants added at the end of enums.
pub fn reads(now: &str, then: &str) -> bool {
    let types = |shape: &str| -> Vec<Vec<String>> {
        let lines: Vec<_> = shape.lines().map(String::from).collect();
        lines.split(String::is_empty).map(<[_]>::to_vec).collect()
    };
    let now = types(now);
    types(then).iter().all(|t| {
        let more = t[0].starts_with("enum ");
        now.iter().any(|n| n == t || more && n.starts_with(t))
    })
}

#[derive(Default)]
struct Types {
    /// By name; two may have the same one.
    structs: BTreeMap<&'static str, BTreeSet<String>>,
    /// By name and variants, for the same reason.
    enums: BTreeMap<String, Vec<Variant>>,
    /// An enum met has more to show.
    unfinished: bool,
}

#[derive(Clone, Default)]
struct Variant {
    shape: String,
    /// It was shown, and so was all that it holds.
    done: bool,
}

/// Gives any value, and writes what it is asked for.
struct Shape<'a>(&'a mut Types, &'a mut String);

macro_rules! plain {
    ($($deserialize:ident $visit:ident $value:expr;)*) => {$(
        fn $deserialize<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
            self.1.push_str(&stringify!($visit)["visit_".len()..]);
            v.$visit($value)
        }
    )*};
}

impl<'de> Deserializer<'de> for Shape<'_> {
    type Error = Error;

    plain! {
        deserialize_bool visit_bool false;
        deserialize_i8 visit_i8 0;
        deserialize_i16 visit_i16 0;
        deserialize_i32 visit_i32 0;
        deserialize_i64 visit_i64 0;
        deserialize_u8 visit_u8 0;
        deserialize_u16 visit_u16 0;
        deserialize_u32 visit_u32 0;
        deserialize_u64 visit_u64 0;
        deserialize_i128 visit_i128 0;
        deserialize_u128 visit_u128 0;
        deserialize_f32 visit_f32 0.0;
        deserialize_f64 visit_f64 0.0;
        deserialize_char visit_char 'a';
        deserialize_str visit_str "";
        deserialize_string visit_str "";
        deserialize_bytes visit_bytes &[];
        deserialize_byte_buf visit_bytes &[];
    }

    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.1.push_str("()");
        v.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_unit(v)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.1.push_str("option ");
        v.visit_some(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let mut items = Vec::new();
        let value = v.visit_seq(Items(self.0, &mut items, 1))?;
        let _ = write!(self.1, "[{}]", items.concat());
        Ok(value)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value, Error> {
        let mut items = Vec::new();
        let value = v.visit_seq(Items(self.0, &mut items, n))?;
        let _ = match items.iter().all(|i| *i == items[0]) {
            true => write!(self.1, "[{}; {n}]", items[0]),
            false => write!(self.1, "({})", items.join(", ")),
        };
        Ok(value)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        n: usize,
        v: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_tuple(n, v)
    }

    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let mut items = Vec::new();
        let value = v.visit_map(Items(self.0, &mut items, 1))?;
        let _ = write!(self.1, "{{{}}}", items.join(": "));
        Ok(value)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        let mut items = Vec::new();
        let value = v.visit_seq(Items(self.0, &mut items, fields.len()))?;
        let lines = fields.iter().zip(items);
        let lines = lines.map(|(f, i)| format!("  {f}: {i}\n")).collect();
        self.0.structs.entry(name).or_default().insert(lines);
        self.1.push_str(name);
        Ok(value)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        let key = format!("{name}: {}", variants.join(" "));
        let all = self.0.enums.entry(key.clone()).or_default();
        all.resize(variants.len(), Variant::default());
        let index = all.iter().position(|v| !v.done).unwrap_or(0);
        // should it hold itself, it shows the next one there
        all[index].done = true;
        let before = std::mem::take(&mut self.0.unfinished);
        let mut shape = variants[index].to_string();
        let value = v.visit_enum(Chosen(self.0, &mut shape, index as u32))?;
        let done = !self.0.unfinished;
        let all = self.0.enums.get_mut(&key).expect("just met");
        all[index] = Variant { shape, done };
        self.0.unfinished = before || all.iter().any(|v| !v.done);
        self.1.push_str(name);
        Ok(value)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        unreachable!("postcard writes no name")
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        unreachable!("postcard cannot skip")
    }

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        unreachable!("postcard cannot tell types")
    }

    fn is_human_readable(&self) -> bool {
        false
    }
}

/// So many values, and the shape of each.
struct Items<'a>(&'a mut Types, &'a mut Vec<String>, usize);

impl Items<'_> {
    fn next<'de, S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        let mut shape = String::new();
        let value = seed.deserialize(Shape(self.0, &mut shape))?;
        self.1.push(shape);
        Ok(value)
    }
}

impl<'de> SeqAccess<'de> for Items<'_> {
    type Error = Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        if self.1.len() >= self.2 {
            return Ok(None);
        }
        self.next(seed).map(Some)
    }
}

impl<'de> MapAccess<'de> for Items<'_> {
    type Error = Error;

    fn next_key_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        self.next_element_seed(seed)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        self.next(seed)
    }
}

/// The variant that an enum shows.
struct Chosen<'a>(&'a mut Types, &'a mut String, u32);

impl<'de, 'a> EnumAccess<'de> for Chosen<'a> {
    type Error = Error;
    type Variant = Shape<'a>;

    fn variant_seed<S: DeserializeSeed<'de>>(
        self,
        seed: S,
    ) -> Result<(S::Value, Shape<'a>), Error> {
        let index: U32Deserializer<Error> = self.2.into_deserializer();
        Ok((seed.deserialize(index)?, Shape(self.0, self.1)))
    }
}

impl<'de> VariantAccess<'de> for Shape<'_> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        Ok(())
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, Error> {
        self.1.push(' ');
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value, Error> {
        self.1.push(' ');
        self.deserialize_tuple(n, v)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        let mut items = Vec::new();
        let value = v.visit_seq(Items(self.0, &mut items, fields.len()))?;
        let fields = fields.iter().zip(items);
        let fields: Vec<_> = fields.map(|(f, i)| format!("{f}: {i}")).collect();
        let _ = write!(self.1, " {{ {} }}", fields.join(", "));
        Ok(value)
    }
}

#[test]
fn a_shape_tells_all_that_postcard_writes() {
    #[derive(serde::Deserialize)]
    #[expect(dead_code, reason = "only read as types")]
    struct Outer {
        inner: Option<Vec<Inner>>,
        pair: (u8, String),
        #[serde(skip)]
        skipped: u8,
        map: BTreeMap<[u8; 4], ()>,
    }
    #[derive(serde::Deserialize)]
    #[expect(dead_code, reason = "only read as types")]
    enum Inner {
        A,
        B(Deep),
        C { x: bool, y: i64 },
        D(u8, u8),
    }
    #[derive(serde::Deserialize)]
    #[expect(dead_code, reason = "only read as types")]
    enum Deep {
        E,
        F(f32),
    }
    let shape = "Outer

struct Outer
  inner: option [Inner]
  pair: (u8, str)
  map: {[u8; 4]: ()}

enum Deep
  0 E
  1 F f32

enum Inner
  0 A
  1 B Deep
  2 C { x: bool, y: i64 }
  3 D [u8; 2]
";
    assert_eq!(of::<Outer>(), shape);
}

#[test]
fn only_variants_at_the_end_leave_old_values_readable() {
    let then = "S\n\nstruct S\n  a: E\n\nenum E\n  0 A\n  1 B u8\n";
    assert!(reads(then, then));
    let more = then.replace("\n\nenum", "\n\nstruct T\n  x: u8\n\nenum") + "  2 C T\n";
    assert!(reads(&more, then));
    for (from, to) in [
        ("B u8", "B u16"),
        ("0 A\n  1 B u8", "0 B u8\n  1 A"),
        ("a: E", "a: E\n  b: u8"),
        ("\n  1 B u8", ""),
        ("S\n\n", "[S]\n\n"),
    ] {
        assert!(!reads(&then.replacen(from, to, 1), then), "{to}");
    }
}
