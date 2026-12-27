// SPDX-License-Identifier: MPL-2.0
use super::{Answer, Num};

pub(super) fn calculate(name: &str, x: f64, n: i32) -> Answer<f64> {
    let value = match name {
        "BESSELJ" => libm::jn(n, x),
        "BESSELI" => modified_first(x, n),
        _ if x <= 0. => return Err(Num),
        "BESSELY" => libm::yn(n, x),
        _ => modified_second(x, n),
    };
    if value.is_finite() {
        Ok(value)
    } else {
        Err(Num)
    }
}

// Sum the positive power series for I_n around its largest term. Starting
// there avoids losing the entire series when its first term underflows.
fn modified_first(x: f64, n: i32) -> f64 {
    if x == 0. {
        return if n == 0 { 1. } else { 0. };
    }
    if x.abs() > 1e6 {
        return f64::INFINITY;
    }
    let order = f64::from(n);
    let half = x.abs() / 2.;
    let peak = ((x.hypot(order) - order) / 2.).floor();
    let log_term =
        |k: f64| (2. * k + order) * half.ln() - libm::lgamma(k + 1.) - libm::lgamma(k + order + 1.);
    let largest = log_term(peak).exp();
    if largest == 0. || !largest.is_finite() {
        return largest;
    }
    let mut sum = largest;
    for direction in [-1., 1.] {
        let mut term = largest;
        let mut k = peak;
        loop {
            if direction < 0. {
                if k == 0. {
                    break;
                }
                term *= k * (k + order) / (half * half);
            } else {
                term *= half * half / ((k + 1.) * (k + order + 1.))
            }
            if term <= sum * f64::EPSILON || !term.is_finite() {
                break;
            }
            sum += term;
            k += direction;
        }
    }
    if x < 0. && n % 2 == 1 {
        -sum
    } else {
        sum
    }
}

// K_n(x) = integral of exp(-x cosh(t)) cosh(nt) on [0, infinity).
// The even integrand decays double exponentially. Integrate the first two
// orders and use forward recurrence, keeping the exponential scale separate.
fn modified_second(x: f64, n: i32) -> f64 {
    if x > 1e6 {
        return 0.;
    }
    let step = 0.125 / x.max(1.).sqrt();
    let (mut a, mut b) = (0.5, 0.5);
    for i in 1..=6000 {
        let t = f64::from(i) * step;
        let c = t.cosh();
        let decay = x * (c - 1.);
        if decay > 48. || !c.is_finite() {
            break;
        }
        let term = (-decay).exp();
        a += term;
        b += term * c;
    }
    let mut scale = step.ln() - x;
    for k in 1..n {
        (a, b) = (b, a + 2. * f64::from(k) / x * b);
        if b > 1e150 {
            a *= 1e-150;
            b *= 1e-150;
            scale += 150. * std::f64::consts::LN_10;
        }
    }
    ((if n == 0 { a } else { b }).ln() + scale).exp()
}
