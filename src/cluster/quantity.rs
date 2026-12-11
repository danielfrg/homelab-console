//! Kubernetes quantities such as `250m`, `16Gi` or `156340231n`, read the way the API machinery
//! reads them: an exact value, rounded up to the unit asked for.

/// The quantity in thousandths, and in whole units; both rounded away from zero. Nothing for
/// text that is not a quantity.
pub fn parse(text: &str) -> Option<(i64, i64)> {
    let (negative, unsigned) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let digits_end = unsigned
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .unwrap_or(unsigned.len());
    let (number, suffix) = unsigned.split_at(digits_end);
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if (whole.is_empty() && fraction.is_empty()) || fraction.contains('.') {
        return None;
    }

    // The value is `mantissa * 10^exponent * 2^binary`.
    let mut exponent = -i32::try_from(fraction.len()).ok()?;
    let mut binary = 0;
    match suffix {
        "" => {}
        "n" => exponent -= 9,
        "u" => exponent -= 6,
        "m" => exponent -= 3,
        "k" => exponent += 3,
        "M" => exponent += 6,
        "G" => exponent += 9,
        "T" => exponent += 12,
        "P" => exponent += 15,
        "E" => exponent += 18,
        "Ki" => binary = 10,
        "Mi" => binary = 20,
        "Gi" => binary = 30,
        "Ti" => binary = 40,
        "Pi" => binary = 50,
        "Ei" => binary = 60,
        _ => {
            let power = suffix.strip_prefix(['e', 'E'])?;
            let unsigned_power = power.strip_prefix(['+', '-']).unwrap_or(power);
            if unsigned_power.is_empty() || !unsigned_power.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            exponent = exponent.checked_add(power.parse().ok()?)?;
        }
    }
    let mantissa: u128 = format!("{whole}{fraction}").parse().ok()?;
    let mantissa = mantissa.checked_shl(binary)?;

    let scaled = |scale: i32| -> Option<i64> {
        let exponent = exponent + scale;
        let magnitude = if exponent >= 0 {
            mantissa.checked_mul(10u128.checked_pow(exponent.unsigned_abs())?)?
        } else {
            match 10u128.checked_pow(exponent.unsigned_abs()) {
                Some(divisor) => mantissa.div_ceil(divisor),
                // Smaller than anything that can be told apart from zero, but not zero.
                None => u128::from(mantissa > 0),
            }
        };
        let magnitude = i64::try_from(magnitude).unwrap_or(i64::MAX);

        Some(if negative { -magnitude } else { magnitude })
    };

    Some((scaled(3)?, scaled(0)?))
}
