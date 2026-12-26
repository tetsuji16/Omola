//! Exact arithmetic for finite binary64 values measured in least-subnormal units.
//! Shared by parameter sweep and cancellation-sensitive trajectory interpolation.
use num_bigint::{BigInt, BigUint, Sign};

/// Represent a finite binary64 exactly as a signed integer in units of
/// 2^-1074 (the least positive subnormal). Exponent shifts are <=2045.
pub(crate) fn binary64_units(value: f64) -> BigInt {
    debug_assert!(value.is_finite());
    let bits = value.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as usize;
    let fraction = bits & ((1u64 << 52) - 1);
    let (significand, shift) = if exponent == 0 {
        (fraction, 0)
    } else {
        ((1u64 << 52) | fraction, exponent - 1)
    };
    let sign = if value.is_sign_negative() {
        Sign::Minus
    } else {
        Sign::Plus
    };
    BigInt::from_biguint(sign, BigUint::from(significand) << shift)
}

/// Round an exact rational number of least-subnormal units to binary64,
/// nearest with ties to even. The caller provides a positive divisor and a
/// finite convex interpolation result. All arithmetic before packing is exact.
pub(crate) fn round_binary64_units(numerator: &BigInt, divisor: &BigUint) -> f64 {
    let negative = numerator.sign() == Sign::Minus;
    let magnitude = numerator.magnitude();
    let integer_units = magnitude / divisor;
    let mut shift = integer_units.bits().saturating_sub(53) as usize;
    let quantum = divisor << shift;
    let digits = (magnitude / &quantum).to_u64_digits();
    debug_assert!(digits.len() <= 1);
    let mut significand = digits.first().copied().unwrap_or(0);
    let doubled_remainder = (magnitude % &quantum) << 1usize;
    if doubled_remainder > quantum || (doubled_remainder == quantum && significand & 1 != 0) {
        significand += 1;
    }
    if significand == 1u64 << 53 {
        significand >>= 1;
        shift += 1;
    }
    let bits = if significand < 1u64 << 52 {
        debug_assert_eq!(shift, 0);
        significand
    } else {
        // Convex interpolation of finite endpoints cannot round above MAX.
        debug_assert!(shift < 2046);
        (((shift + 1) as u64) << 52) | (significand - (1u64 << 52))
    };
    f64::from_bits(bits | if negative { 1u64 << 63 } else { 0 })
}
