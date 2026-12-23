//! The numbers a saved setting may be written as: whole numbers in decimal
//! or with C's 0x, 0b and 0 prefixes, and decimals with or without a
//! trailing f.

#[derive(Clone, Copy)]
enum Number {
    Whole { negative: bool, value: u64 },
    Decimal(f64),
}

fn read(text: &str) -> Option<Number> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix(['-', '+']) {
        Some(rest) => (text.starts_with('-'), rest.trim_start()),
        None => (false, text),
    };
    if let Some(value) = whole(digits) {
        return Some(Number::Whole { negative, value });
    }
    // Rust also reads "inf" and "nan", and a second sign.
    if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let value: f64 = digits.strip_suffix(['f', 'F']).unwrap_or(digits).parse().ok()?;
    value.is_finite().then_some(Number::Decimal(if negative { -value } else { value }))
}

fn whole(digits: &str) -> Option<u64> {
    let lower = digits.get(..2).map(|prefix| prefix.as_bytes()[1].to_ascii_lowercase());
    let (radix, digits) = match (digits.as_bytes().first()?, lower) {
        (b'0', Some(b'x')) => (16, &digits[2..]),
        (b'0', Some(b'b')) => (2, &digits[2..]),
        (b'0', Some(_)) => (8, &digits[1..]),
        _ => (10, digits),
    };
    if digits.starts_with('+') {
        return None;
    }
    u64::from_str_radix(digits, radix).ok()
}

/// `true` or `false`, or a number: on unless it is zero.
pub fn read_switch(text: &str) -> Option<bool> {
    match text.trim() {
        "true" => Some(true),
        "false" => Some(false),
        text => read(text).map(|number| match number {
            Number::Whole { value, .. } => value != 0,
            Number::Decimal(value) => value != 0.0,
        }),
    }
}

/// A whole number, dropping any fraction. A negative one isn't a count.
pub fn read_count(text: &str) -> Option<u64> {
    match read(text)? {
        Number::Whole { negative, value } => (!negative || value == 0).then_some(value),
        Number::Decimal(value) => (0.0..u64::MAX as f64).contains(&value).then_some(value as u64),
    }
}

pub fn read_amount(text: &str) -> Option<f32> {
    let value = match read(text)? {
        Number::Whole { negative, value } => {
            let value = value as f64;
            if negative {
                -value
            } else {
                value
            }
        }
        Number::Decimal(value) => value,
    };
    Some(value as f32).filter(|value| value.is_finite())
}
