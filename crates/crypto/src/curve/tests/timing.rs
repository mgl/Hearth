use super::*;
use std::hint::black_box;
use std::time::Instant;

/// The highest |t| that is not taken as a difference.
const SAME: f64 = 10.0;

fn samples() -> usize {
    let asked = std::env::var("HEARTH_TIMING_SAMPLES").ok();
    asked.and_then(|n| n.parse().ok()).unwrap_or(200_000)
}

/// Welch's t of two sets of times, and the difference of their means.
fn welch(sets: &[Vec<f64>; 2]) -> (f64, f64) {
    let stats = sets.each_ref().map(|set| {
        let n = set.len() as f64;
        let mean = set.iter().sum::<f64>() / n;
        let var = set.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
        (mean, var / n)
    });
    let [(fixed, a), (random, b)] = stats;
    ((random - fixed) / (a + b).sqrt(), random - fixed)
}

/// The highest |t| between the times of `work` on what `fixed` gives
/// and on what `drawn` gives: over all the times, then without the
/// longest ones, which are mostly the machine doing something else.
fn t_of<I>(name: &str, fixed: impl Fn() -> I, drawn: impl Fn() -> I, work: impl Fn(&I)) -> f64 {
    let n = samples();
    let classes: Vec<bool> = (0..n).map(|_| random::<1>()[0] & 1 == 1).collect();
    let make = |&class: &bool| if class { drawn() } else { fixed() };
    let inputs: Vec<I> = classes.iter().map(make).collect();
    for input in inputs.iter().take(1000) {
        work(black_box(input));
    }
    let time = |input: &I| {
        let start = Instant::now();
        work(black_box(input));
        start.elapsed().as_nanos() as f64
    };
    let times: Vec<f64> = inputs.iter().map(time).collect();
    let mut sorted = times.clone();
    sorted.sort_by(f64::total_cmp);
    let mut worst: f64 = 0.0;
    let mut line = format!("{name}: {n} samples, median {} ns;", sorted[n / 2]);
    for kept in [100, 99, 95, 90, 75, 50] {
        let most = sorted[(n * kept / 100).min(n - 1)];
        let mut sets = [Vec::new(), Vec::new()];
        for (time, class) in times.iter().zip(&classes) {
            if *time <= most {
                sets[usize::from(*class)].push(*time);
            }
        }
        if sets.iter().any(|set| set.len() < 2) {
            continue;
        }
        let (t, ns) = welch(&sets);
        line += &format!(" {kept}%: t={t:+.2} ({ns:+.1} ns)");
        worst = worst.max(t.abs());
    }
    println!("{line}");
    worst
}

fn any() -> Scalar {
    scalar(&[&random::<32>()])
}

/// One that is not like the others, and one that is.
fn fixed() -> [(&'static str, Scalar); 3] {
    [
        ("one", Scalar::ONE),
        ("minus one", -Scalar::ONE),
        ("a number", scalar(&[b"fixed"])),
    ]
}

#[test]
#[ignore = "a measure, which takes minutes and a quiet machine"]
fn the_time_to_make_a_key_tells_nothing_of_its_secret_number() {
    for (name, secret) in fixed() {
        let name = format!("SigningKey::new, {name} against random");
        let work = |secret: &Scalar| {
            black_box(SigningKey::new(secret, Zeroizing::new([0; 32])));
        };
        assert!(t_of(&name, || secret, any, work) < SAME);
    }
}

#[test]
#[ignore = "a measure, which takes minutes and a quiet machine"]
fn the_time_to_sign_tells_nothing_of_the_key() {
    for (name, secret) in fixed() {
        let name = format!("SigningKey::sign, key {name} against random keys");
        let fixed = || SigningKey::new(&secret, Zeroizing::new([7; 32]));
        let any = || SigningKey::new(&any(), Zeroizing::new(random()));
        let work = |key: &SigningKey| {
            black_box(key.sign(b"a message of the usual kind"));
        };
        assert!(t_of(&name, fixed, any, work) < SAME);
    }
    // one key: the nonce changes with the message
    let key = SigningKey::new(&any(), Zeroizing::new(random()));
    let name = "SigningKey::sign, one message against random ones";
    let work = |msg: &[u8; 32]| {
        black_box(key.sign(msg));
    };
    assert!(t_of(name, || [7; 32], random, work) < SAME);
}

#[test]
#[ignore = "a measure, which takes minutes and a quiet machine"]
fn the_time_to_read_a_seed_tells_nothing_of_it() {
    let work = |seed: &[u8; 32]| {
        black_box(secret_of(seed));
    };
    let name = "secret_of, one seed against random";
    assert!(t_of(name, || [7; 32], random, work) < SAME);
}

#[test]
#[ignore = "a measure, which takes minutes and a quiet machine"]
fn the_time_to_multiply_a_key_tells_nothing_of_the_number() {
    let key = EdwardsPoint::mul_base(&any()).compress().0;
    for (name, by) in fixed() {
        let name = format!("times, by {name} against random");
        let work = |by: &Scalar| {
            black_box(times(&key, by));
        };
        assert!(t_of(&name, || by, any, work) < SAME);
    }
}

/// What an ID's secret number is made with, and a signature's answer:
/// 256 times each, as one is too short to time.
#[test]
#[ignore = "a measure, which takes minutes and a quiet machine"]
fn the_time_to_add_and_multiply_numbers_tells_nothing_of_them() {
    for (name, secret) in fixed() {
        let name = format!("256 of r + c*s, s {name} against random");
        let (r, c) = (any(), any());
        let work = |secret: &Scalar| {
            for _ in 0..256 {
                black_box(black_box(r) + black_box(c) * black_box(secret));
            }
        };
        assert!(t_of(&name, || secret, any, work) < SAME);
    }
}

/// The measure does see a difference where there is one: in what the
/// curve has for public numbers only.
#[test]
#[ignore = "a measure, which takes minutes and a quiet machine"]
fn the_time_of_what_is_made_for_public_numbers_does_tell() {
    let point = EdwardsPoint::mul_base(&any());
    let zero = Scalar::ZERO;
    let work = |by: &Scalar| {
        black_box(EdwardsPoint::vartime_double_scalar_mul_basepoint(
            by, &point, &zero,
        ));
    };
    let name = "vartime_double_scalar_mul_basepoint, by one against random";
    assert!(t_of(name, || Scalar::ONE, any, work) > SAME);
}
