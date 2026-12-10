//! Reading typed values (ADR-0049): what someone types into a parameter field or while a modal
//! tool runs, such as `0.25`, `5cm`, `1m 20cm`, `2*0.1` or `(1+1)/8 in`.
//!
//! Lengths come out in metres (glTF's unit): `mm`, `cm`, `m`, `km`, `in` (or `"`) and `ft` (or
//! `'`) convert, a bare number is metres, and quantities written one after another add up, as in
//! Blender. Factors come out from 0 to 1: a bare number is a percentage, as fields show them, and
//! `%` may follow it. Counts round to the nearest whole number. `+ - * /` and brackets work
//! everywhere; a comma is read as a decimal point. Angles are degrees: `°` or `deg` may follow,
//! and `rad` converts radians. Scale factors are plain numbers.

use crate::command::ParamKind;

/// The value of `text` for a parameter of `kind`, or `None` if it doesn't read as one.
pub fn parse(text: &str, kind: ParamKind) -> Option<f64> {
    let mut parser = Parser {
        chars: text.trim().replace(',', ".").chars().collect(),
        at: 0,
        kind,
    };
    let value = parser.expression()?;
    parser.skip_space();
    if parser.at != parser.chars.len() || !value.is_finite() {
        return None;
    }
    Some(match kind {
        ParamKind::Factor => value / 100.0,
        ParamKind::Count | ParamKind::Toggle => value.round(),
        ParamKind::Length | ParamKind::Vector | ParamKind::Angle | ParamKind::Scale => value,
    })
}

/// How a value of `kind` reads in a field: lengths in metres with up to five decimals, factors as
/// a percentage, counts whole.
pub fn format(value: f64, kind: ParamKind) -> String {
    let trimmed = |text: String| {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    };
    match kind {
        ParamKind::Length | ParamKind::Vector => format!("{} m", trimmed(format!("{value:.5}"))),
        ParamKind::Factor => format!("{}%", trimmed(format!("{:.2}", value * 100.0))),
        ParamKind::Count | ParamKind::Toggle => format!("{}", value.round()),
        ParamKind::Angle => format!("{}°", trimmed(format!("{value:.3}"))),
        ParamKind::Scale => trimmed(format!("{value:.4}")),
    }
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    kind: ParamKind,
}

impl Parser {
    fn skip_space(&mut self) {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_space();
        self.chars.get(self.at).copied()
    }

    fn expression(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        loop {
            match self.peek() {
                Some(op @ ('+' | '-')) => {
                    self.at += 1;
                    let right = self.term()?;
                    value = if op == '+' {
                        value + right
                    } else {
                        value - right
                    };
                }
                // `1m 20cm`: a quantity with a unit, then another, add up.
                Some(c) if (c.is_ascii_digit() || c == '.') && self.after_unit() => {
                    value += self.term()?;
                }
                _ => return Some(value),
            }
        }
    }

    /// A product; a unit multiplies what comes before it, as Blender reads `(1+1)/8 in`.
    fn term(&mut self) -> Option<f64> {
        let mut value = self.factor()?;
        loop {
            if let Some(scale) = self.unit() {
                value *= scale;
                continue;
            }
            match self.peek() {
                Some(op @ ('*' | '/')) => {
                    self.at += 1;
                    let right = self.factor()?;
                    value = if op == '*' {
                        value * right
                    } else {
                        value / right
                    };
                }
                _ => return Some(value),
            }
        }
    }

    fn factor(&mut self) -> Option<f64> {
        match self.peek()? {
            '-' => {
                self.at += 1;
                Some(-self.factor()?)
            }
            '+' => {
                self.at += 1;
                self.factor()
            }
            '(' => {
                self.at += 1;
                let value = self.expression()?;
                (self.peek()? == ')').then_some(())?;
                self.at += 1;
                Some(value)
            }
            _ => self.number(),
        }
    }

    /// Whether the text read so far ends in a unit.
    fn after_unit(&self) -> bool {
        self.chars[..self.at]
            .iter()
            .rev()
            .find(|c| !c.is_whitespace())
            .is_some_and(|c| c.is_alphabetic() || matches!(c, '"' | '\'' | '%' | '°'))
    }

    fn number(&mut self) -> Option<f64> {
        self.skip_space();
        let start = self.at;
        while self
            .chars
            .get(self.at)
            .is_some_and(|c| c.is_ascii_digit() || *c == '.')
        {
            self.at += 1;
        }
        // An exponent, as in 1e-3.
        if self.at > start
            && matches!(self.chars.get(self.at), Some('e' | 'E'))
            && self.chars.get(self.at + 1).is_some_and(|c| {
                c.is_ascii_digit()
                    || (matches!(c, '-' | '+')
                        && self
                            .chars
                            .get(self.at + 2)
                            .is_some_and(char::is_ascii_digit))
            })
        {
            self.at += 2;
            while self.chars.get(self.at).is_some_and(char::is_ascii_digit) {
                self.at += 1;
            }
        }
        let text: String = self.chars[start..self.at].iter().collect();
        text.parse().ok()
    }

    /// The unit at the cursor, as a multiplier, consuming it; `None` if there's none.
    fn unit(&mut self) -> Option<f64> {
        self.skip_space();
        let start = self.at;
        if let Some(&c @ ('"' | '\'' | '%' | '°')) = self.chars.get(self.at) {
            let scale = match (c, self.kind) {
                ('°', ParamKind::Angle) => 1.0,
                ('%', ParamKind::Factor) => 1.0,
                ('"', ParamKind::Length | ParamKind::Vector) => 0.0254,
                ('\'', ParamKind::Length | ParamKind::Vector) => 0.3048,
                _ => return None,
            };
            self.at += 1;
            return Some(scale);
        }
        while self.chars.get(self.at).is_some_and(|c| c.is_alphabetic()) {
            self.at += 1;
        }
        let word: String = self.chars[start..self.at]
            .iter()
            .collect::<String>()
            .to_lowercase();
        if word.is_empty() {
            return None;
        }
        let scale = match (self.kind, word.as_str()) {
            (ParamKind::Length | ParamKind::Vector, "mm") => 0.001,
            (ParamKind::Length | ParamKind::Vector, "cm") => 0.01,
            (ParamKind::Length | ParamKind::Vector, "m") => 1.0,
            (ParamKind::Length | ParamKind::Vector, "km") => 1000.0,
            (ParamKind::Length | ParamKind::Vector, "in") => 0.0254,
            (ParamKind::Length | ParamKind::Vector, "ft") => 0.3048,
            (ParamKind::Angle, "deg") => 1.0,
            (ParamKind::Angle, "rad") => 180.0 / std::f64::consts::PI,
            _ => {
                // Not a unit: leave it for the caller to reject.
                self.at = start;
                return None;
            }
        };
        Some(scale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length(text: &str) -> Option<f64> {
        parse(text, ParamKind::Length)
    }

    #[test]
    fn lengths_read_units_and_arithmetic() {
        assert_eq!(length("0.25"), Some(0.25));
        assert_eq!(length(" .5 "), Some(0.5));
        assert_eq!(length("0,5"), Some(0.5));
        assert!((length("5cm").unwrap() - 0.05).abs() < 1e-12);
        assert!((length("5 cm").unwrap() - 0.05).abs() < 1e-12);
        assert!((length("1m 20cm").unwrap() - 1.2).abs() < 1e-12);
        assert!((length("2*0.1").unwrap() - 0.2).abs() < 1e-12);
        assert!((length("(1+1)/8 in").unwrap() - 0.25 * 0.0254).abs() < 1e-12);
        assert!((length("3'").unwrap() - 3.0 * 0.3048).abs() < 1e-12);
        assert!((length("2\"").unwrap() - 2.0 * 0.0254).abs() < 1e-12);
        assert_eq!(length("-1"), Some(-1.0));
        assert_eq!(length("1e-3"), Some(0.001));
        assert_eq!(length("1-2"), Some(-1.0));
    }

    #[test]
    fn nonsense_is_rejected() {
        for text in ["", "abc", "1 +", "(1", "1)", "5 kg", "1/0", "5%", "."] {
            assert_eq!(length(text), None, "{text}");
        }
        assert_eq!(parse("2m", ParamKind::Count), None);
    }

    #[test]
    fn factors_are_percentages_and_counts_whole() {
        assert_eq!(parse("50", ParamKind::Factor), Some(0.5));
        assert_eq!(parse("25%", ParamKind::Factor), Some(0.25));
        assert_eq!(parse("2.6", ParamKind::Count), Some(3.0));
        assert_eq!(parse("3*2", ParamKind::Count), Some(6.0));
    }

    #[test]
    fn angles_and_scales_read_too() {
        assert_eq!(parse("90", ParamKind::Angle), Some(90.0));
        assert_eq!(parse("45°", ParamKind::Angle), Some(45.0));
        assert_eq!(parse("90 deg", ParamKind::Angle), Some(90.0));
        assert!((parse("3.14159265rad", ParamKind::Angle).unwrap() - 180.0).abs() < 1e-5);
        assert_eq!(parse("-1.5", ParamKind::Scale), Some(-1.5));
        assert_eq!(parse("2cm", ParamKind::Scale), None);
        assert_eq!(format(90.0, ParamKind::Angle), "90°");
        assert_eq!(format(1.25, ParamKind::Scale), "1.25");
    }

    #[test]
    fn values_format_for_fields() {
        assert_eq!(format(0.1, ParamKind::Length), "0.1 m");
        assert_eq!(format(2.0, ParamKind::Length), "2 m");
        assert_eq!(format(0.125, ParamKind::Factor), "12.5%");
        assert_eq!(format(3.0, ParamKind::Count), "3");
    }
}
