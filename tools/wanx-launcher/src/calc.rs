//! 快速启动器内置算式求值：支持四则运算、括号、乘方、取余与常用函数。
//!
//! 仅用于输入框即时计算，纯数字解析，不执行任何脚本或命令。

const MAX_LEN: usize = 256;
const MAX_DEPTH: usize = 32;

/// 尝试把输入解析为算式并求值；不像算式或求值失败时返回 `None`。
pub fn eval(expr: &str) -> Option<f64> {
    let s = normalize(expr);
    if s.is_empty() || s.len() > MAX_LEN {
        return None;
    }
    // 至少包含一个数字，且包含运算符或函数调用/括号，避免把普通单词当作算式。
    if !s.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let looks_like_expr = s
        .bytes()
        .any(|b| matches!(b, b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'('))
        || s.bytes().any(|b| b.is_ascii_alphabetic());
    if !looks_like_expr {
        return None;
    }
    let mut p = Parser {
        chars: s.chars().collect(),
        pos: 0,
        depth: 0,
    };
    let v = p.parse_expr()?;
    p.skip_ws();
    if p.pos != p.chars.len() || !v.is_finite() {
        return None;
    }
    Some(v)
}

fn normalize(input: &str) -> String {
    input
        .trim()
        .replace('×', "*")
        .replace('÷', "/")
        .replace('（', "(")
        .replace('）', ")")
        .replace('＋', "+")
        .replace('－', "-")
        .replace('−', "-")
        .replace('，', " ")
}

/// 结果格式化：整数直接显示，小数保留最多 10 位并去除尾随 0。
pub fn format_result(v: f64) -> String {
    if !v.is_finite() {
        return "∞".into();
    }
    let rounded = (v * 1e10).round() / 1e10;
    if rounded == 0.0 {
        return "0".into();
    }
    let abs = rounded.abs();
    if abs >= 1e15 || abs < 1e-9 {
        return format!("{rounded:e}");
    }
    if (rounded - rounded.round()).abs() < 1e-9 {
        return format!("{:.0}", rounded.round());
    }
    let mut s = format!("{rounded:.10}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_expr(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let mut lhs = self.parse_term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    lhs += self.parse_term()?;
                }
                Some('-') => {
                    self.pos += 1;
                    lhs -= self.parse_term()?;
                }
                _ => break,
            }
        }
        self.depth -= 1;
        Some(lhs)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_unary()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    lhs *= self.parse_unary()?;
                }
                Some('/') => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs /= rhs;
                }
                Some('%') => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs %= rhs;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek()? {
            '+' => {
                self.pos += 1;
                self.parse_unary()
            }
            '-' => {
                self.pos += 1;
                Some(-self.parse_unary()?)
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_primary()?;
        if self.eat('^') {
            let exp = self.parse_unary()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        let c = self.peek()?;
        if c == '(' {
            self.pos += 1;
            let v = self.parse_expr()?;
            if !self.eat(')') {
                return None;
            }
            return Some(v);
        }
        if c.is_ascii_alphabetic() {
            let start = self.pos;
            while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_alphabetic() {
                self.pos += 1;
            }
            let name: String = self.chars[start..self.pos]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase();
            if name == "pi" {
                return Some(std::f64::consts::PI);
            }
            if name == "e" {
                return Some(std::f64::consts::E);
            }
            if !self.eat('(') {
                return None;
            }
            let arg = self.parse_expr()?;
            if !self.eat(')') {
                return None;
            }
            return match name.as_str() {
                "sqrt" => Some(arg.sqrt()),
                "abs" => Some(arg.abs()),
                "sin" => Some(arg.to_radians().sin()),
                "cos" => Some(arg.to_radians().cos()),
                "tan" => Some(arg.to_radians().tan()),
                "ln" => Some(arg.ln()),
                "log" => Some(arg.log10()),
                _ => None,
            };
        }
        // 数字（允许 1.5 / .5 / 1_000）
        let start = self.pos;
        let mut seen_digit = false;
        let mut seen_dot = false;
        while self.pos < self.chars.len() {
            let ch = self.chars[self.pos];
            if ch.is_ascii_digit() {
                seen_digit = true;
                self.pos += 1;
            } else if ch == '.' && !seen_dot {
                seen_dot = true;
                self.pos += 1;
            } else if ch == '_' && seen_digit {
                self.pos += 1;
            } else {
                break;
            }
        }
        if !seen_digit {
            return None;
        }
        let text: String = self.chars[start..self.pos]
            .iter()
            .filter(|c| **c != '_')
            .collect();
        text.parse::<f64>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_basic_expressions() {
        assert_eq!(eval("1+2*3"), Some(7.0));
        assert_eq!(eval("(1+2)*3"), Some(9.0));
        assert_eq!(eval("2^10"), Some(1024.0));
        assert_eq!(eval("-3 + 5 / 2"), Some(-0.5));
        assert_eq!(eval("10 % 3"), Some(1.0));
        assert_eq!(eval("2 × 3 ÷ 4"), Some(1.5));
        assert_eq!(eval("sqrt(16) + 1"), Some(5.0));
    }

    #[test]
    fn rejects_non_expressions() {
        assert_eq!(eval("abc"), None);
        assert_eq!(eval("1/0"), None);
        assert_eq!(eval("1+"), None);
        assert_eq!(eval("chrome"), None);
        assert_eq!(eval("1 2"), None);
    }

    #[test]
    fn formats_results_cleanly() {
        assert_eq!(format_result(7.0), "7");
        assert_eq!(format_result(1.5), "1.5");
        assert_eq!(format_result(0.1 + 0.2), "0.3");
        assert_eq!(format_result(1.0 / 3.0), "0.3333333333");
    }
}
