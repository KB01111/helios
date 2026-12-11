//! Quick Access's calculator: `12*7`, `=2^10`, `sqrt(2)`, `(1+2)/3`. The same grammar as the hub's palette
//! (`Helios.Library/CommandPalette.cs`): + - * / % ^ (right associative), unary signs, parentheses, `pi`, `e`, and
//! sqrt abs round floor ceil sin cos tan ln log. Pure and tested.

/// Whether a query reads as arithmetic (and not as a name with a digit in it).
pub fn looks_like_math(query: &str) -> bool {
    // Surrounding spaces do not matter: ` =pi` asks the same as `=pi`.
    let query = query.trim();
    // A leading `=` asks for a result outright: `=2` and `=pi` count, though bare `pi` or `e` stay name searches.
    if let Some(text) = query.strip_prefix('=') {
        return text.len() <= 200 && !text.trim().is_empty();
    }
    let text = query;
    text.len() <= 200
        && text.chars().any(|c| c.is_ascii_digit())
        && (text.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '%' | '^' | '(' | '×' | '÷'))
            || text.to_ascii_lowercase().contains("sqrt"))
}

/// The value of an expression, or `None` when it is not one (or is not finite).
pub fn evaluate(query: &str) -> Option<f64> {
    let query = query.trim();
    let text = query.strip_prefix('=').unwrap_or(query);
    let mut parser = Parser { text: text.chars().collect(), position: 0, depth: 0 };
    let value = parser.expression()?;
    parser.skip_space();
    (parser.at_end() && value.is_finite()).then_some(value)
}

/// The result as the palette shows it: up to ten decimals, scientific for very large or very small numbers.
pub fn format(value: f64) -> String {
    let magnitude = value.abs();
    if magnitude >= 1e15 || (magnitude < 1e-6 && magnitude > 0.) {
        let text = format!("{value:.9e}");
        // 1.500000000e3 → 1.5e3
        let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        return format!("{mantissa}E{exponent}");
    }
    let rounded = (value * 1e10).round() / 1e10;
    let text = format!("{rounded:.10}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

struct Parser {
    text: Vec<char>,
    position: usize,
    depth: u32,
}

impl Parser {
    fn at_end(&self) -> bool {
        self.position >= self.text.len()
    }

    fn peek(&self) -> Option<char> {
        self.text.get(self.position).copied()
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.position += 1;
        }
    }

    fn take(&mut self, c: char) -> bool {
        self.skip_space();
        if self.peek() == Some(c) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn expression(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let mut value = self.term()?;
        loop {
            if self.take('+') {
                value += self.term()?;
            } else if self.take('-') {
                value -= self.term()?;
            } else {
                break;
            }
        }
        self.depth -= 1;
        Some(value)
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        loop {
            if self.take('*') || self.take('×') {
                value *= self.power()?;
            } else if self.take('/') || self.take('÷') {
                let divisor = self.power()?;
                if divisor == 0. {
                    return None;
                }
                value /= divisor;
            } else if self.take('%') {
                value %= self.power()?;
            } else {
                break;
            }
        }
        Some(value)
    }

    fn power(&mut self) -> Option<f64> {
        let value = self.unary()?;
        // Right associative: 2^3^2 = 2^9.
        if self.take('^') { Some(value.powf(self.power()?)) } else { Some(value) }
    }

    fn unary(&mut self) -> Option<f64> {
        if self.take('-') {
            return Some(-self.unary()?);
        }
        if self.take('+') {
            return self.unary();
        }
        self.primary()
    }

    fn primary(&mut self) -> Option<f64> {
        self.skip_space();
        if self.take('(') {
            let value = self.expression()?;
            return self.take(')').then_some(value);
        }
        let start = self.position;
        if self.peek().is_some_and(char::is_alphabetic) {
            while self.peek().is_some_and(char::is_alphabetic) {
                self.position += 1;
            }
            let name: String = self.text[start..self.position].iter().collect::<String>().to_lowercase();
            match name.as_str() {
                "pi" => return Some(std::f64::consts::PI),
                "e" => return Some(std::f64::consts::E),
                _ => {}
            }
            if !self.take('(') {
                return None;
            }
            let argument = self.expression()?;
            if !self.take(')') {
                return None;
            }
            return match name.as_str() {
                "sqrt" if argument >= 0. => Some(argument.sqrt()),
                "abs" => Some(argument.abs()),
                // Away from zero at .5, as .NET's default banker's rounding is not what a person expects here.
                "round" => Some(argument.round()),
                "floor" => Some(argument.floor()),
                "ceil" => Some(argument.ceil()),
                "sin" => Some(argument.sin()),
                "cos" => Some(argument.cos()),
                "tan" => Some(argument.tan()),
                "ln" if argument > 0. => Some(argument.ln()),
                "log" if argument > 0. => Some(argument.log10()),
                _ => None,
            };
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.' || c == '_') {
            self.position += 1;
        }
        let number: String = self.text[start..self.position].iter().filter(|c| **c != '_').collect();
        number.parse::<f64>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(text: &str) -> Option<String> {
        evaluate(text).map(format)
    }

    #[test]
    fn surrounding_spaces_do_not_hide_a_calculation() {
        assert!(looks_like_math(" =pi"));
        assert!(looks_like_math("  12*7 "));
        assert_eq!(calc(" =2^10 ").as_deref(), Some("1024"));
    }

    #[test]
    fn arithmetic_follows_precedence() {
        assert_eq!(calc("1+2*3").as_deref(), Some("7"));
        assert_eq!(calc("(1+2)*3").as_deref(), Some("9"));
        assert_eq!(calc("2^3^2").as_deref(), Some("512"), "right associative");
        assert_eq!(calc("-2^2").as_deref(), Some("4"), "a sign binds tighter, as in the hub");
        assert_eq!(calc("10 % 4").as_deref(), Some("2"));
        assert_eq!(calc("=7×6").as_deref(), Some("42"));
        assert_eq!(calc("1_000 / 8").as_deref(), Some("125"));
    }

    #[test]
    fn functions_and_constants() {
        assert_eq!(calc("sqrt(16)").as_deref(), Some("4"));
        assert_eq!(calc("round(2.5)").as_deref(), Some("3"));
        assert_eq!(calc("log(1000)").as_deref(), Some("3"));
        assert_eq!(calc("2*pi").as_deref(), Some("6.2831853072"));
        assert_eq!(calc("1/3").as_deref(), Some("0.3333333333"));
    }

    #[test]
    fn nonsense_is_not_a_result() {
        assert_eq!(evaluate("1/0"), None);
        assert_eq!(evaluate("sqrt(-1)"), None);
        assert_eq!(evaluate("(1+2"), None);
        assert_eq!(evaluate("foo(2)"), None);
        assert_eq!(evaluate("2 +"), None);
        assert_eq!(evaluate(&"(".repeat(100)), None, "too deep");
    }

    #[test]
    fn large_and_small_numbers_read_scientific() {
        assert_eq!(calc("10^20").as_deref(), Some("1E20"));
        assert_eq!(calc("1/10^9").as_deref(), Some("1E-9"));
    }

    #[test]
    fn only_arithmetic_looks_like_math() {
        assert!(looks_like_math("12*7"));
        assert!(looks_like_math("sqrt(2)"));
        assert!(looks_like_math("=1-1"));
        assert!(looks_like_math("=2") && looks_like_math("=pi") && looks_like_math("= e"));
        assert!(!looks_like_math("pi") && !looks_like_math("e") && !looks_like_math("=") && !looks_like_math("= "));
        assert!(!looks_like_math("Windows 11"));
        assert!(!looks_like_math("photoshop"));
        assert!(!looks_like_math("+-"));
    }
}
