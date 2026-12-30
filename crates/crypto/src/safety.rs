//! Safety numbers: a 60-digit code both parties can compare out of band to
//! detect a man-in-the-middle (the code is symmetric).

use crate::identity::IdentityKey;
use crate::prims::sha256;

fn half(pk: &IdentityKey) -> String {
    let mut h = sha256(&[b"hearth-safety-v1", pk]);
    for _ in 0..1024 {
        h = sha256(&[&h, pk]);
    }
    (0..6)
        .map(|i| {
            let c = &h[i * 5..i * 5 + 5];
            let v = c.iter().fold(0u64, |a, &b| (a << 8) | u64::from(b)) % 100_000;
            format!("{v:05}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn safety_number(a: &IdentityKey, b: &IdentityKey) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    format!("{} {}", half(x), half(y))
}

#[test]
#[cfg_attr(miri, ignore = "minutes under Miri")]
fn symmetric() {
    let a = [1u8; 32];
    let b = [2u8; 32];
    assert_eq!(safety_number(&a, &b), safety_number(&b, &a));
    assert_eq!(safety_number(&a, &b).split(' ').count(), 12);
}
