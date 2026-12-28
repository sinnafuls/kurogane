//! Laravel's validation rules as ours.

use serde_json::Value;

use crate::Rules;

const MAX_RULES_CHARS: usize = 4096;
const MAX_OPTIONS: usize = 256;
/// Characters in a text whose rules give no maximum.
const DEFAULT_MAX: usize = 4096;
/// Bounds of a number whose rules give none: what a browser holds exactly.
const UNBOUNDED: i64 = (1 << 53) - 1;

pub(super) struct Converted {
    pub rules: Rules,
    pub optional: bool,
    /// What is not checked here.
    pub problems: Vec<String>,
}

#[derive(Default)]
struct Read {
    required: bool,
    integer: bool,
    numeric: bool,
    boolean: bool,
    accepted: bool,
    low: Vec<String>,
    high: Vec<String>,
    above: Vec<String>,
    below: Vec<String>,
    options: Option<Vec<String>>,
    digits: Option<(u32, u32)>,
    /// The first one is the pattern; the rule it came from is kept to report the others.
    patterns: Vec<(String, String)>,
}

pub(super) fn convert(written: Option<&Value>, default: &str) -> Converted {
    let mut problems = Vec::new();
    let list = match written {
        Some(Value::String(text)) if text.len() <= MAX_RULES_CHARS => split(text),
        Some(Value::Array(list))
            if list
                .iter()
                .filter_map(Value::as_str)
                .map(str::len)
                .sum::<usize>()
                <= MAX_RULES_CHARS
                && list.len() <= MAX_OPTIONS =>
        {
            list.iter()
                .filter_map(|rule| {
                    if rule.as_str().is_none() {
                        problems.push(format!(
                            "a rule that is not text, {}",
                            super::text::line(&rule.to_string(), 100)
                        ));
                    }
                    rule.as_str().map(str::to_owned)
                })
                .collect()
        }
        None | Some(Value::Null) => Vec::new(),
        Some(_) => {
            problems.push("the rules, which cannot be read".into());
            Vec::new()
        }
    };
    let mut read = Read::default();
    for rule in &list {
        if !read.take(rule.trim()) {
            problems.push(super::text::line(rule, 100));
        }
    }
    let rules = read.build(default, &mut problems);
    Converted {
        rules,
        optional: !read.required && !read.accepted,
        problems,
    }
}

/// Splits at `|`, but not inside a regular expression.
fn split(text: &str) -> Vec<String> {
    let mut pieces = text.split('|');
    let mut rules = Vec::new();
    while let Some(piece) = pieces.next() {
        let mut rule = piece.to_owned();
        if let Some(start) = ["regex:", "not_regex:"]
            .iter()
            .find_map(|name| rule.starts_with(name).then_some(name.len()))
        {
            while delimited(&rule[start..]).is_none() {
                let Some(next) = pieces.next() else { break };
                rule.push('|');
                rule.push_str(next);
            }
        }
        if !rule.is_empty() {
            rules.push(rule);
        }
    }
    rules
}

/// The pattern and flags of a PHP regular expression, if it is a whole one.
fn delimited(text: &str) -> Option<(&str, &str)> {
    let open = text.chars().next()?;
    if open.is_alphanumeric() || open.is_whitespace() || open == '\\' {
        return None;
    }
    let close = match open {
        '(' => ')',
        '{' => '}',
        '[' => ']',
        '<' => '>',
        other => other,
    };
    let rest = &text[open.len_utf8()..];
    let end = rest.rfind(close)?;
    let (body, flags) = (&rest[..end], &rest[end + close.len_utf8()..]);
    let escaped = body.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1;
    let balanced = open == close || body.matches(open).count() == body.matches(close).count();
    (!escaped && balanced && flags.chars().all(|c| c.is_ascii_alphabetic()))
        .then_some((body, flags))
}

/// The same expression for Rust's `regex`, if it can be one.
fn translate(text: &str) -> Option<String> {
    let (body, flags) = delimited(text)?;
    // With `u` the classes are Unicode in both engines.
    let mut pattern = if flags.contains('u') {
        body.to_owned()
    } else {
        ascii_classes(body)
    };
    let mut inline = String::new();
    for flag in flags.chars() {
        match flag {
            'i' | 'm' | 's' | 'x' => inline.push(flag),
            'A' => pattern = format!("^(?:{pattern})"),
            'u' | 'D' | 'S' | 'U' => {}
            _ => return None,
        }
    }
    if !inline.is_empty() {
        pattern = format!("(?{inline}){pattern}");
    }
    crate::regex(&pattern).ok().map(|_| pattern)
}

/// Without `u`, PCRE's `\d`, `\w`, `\s` and `\b` are ASCII, where Rust's are Unicode. Writes them
/// out, as classes that also work inside a class.
fn ascii_classes(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    // How many `[` are open, for `[[:alpha:]]`.
    let mut class = 0_u32;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let Some(next) = chars.next() else {
                    out.push(c);
                    break;
                };
                match next {
                    'd' => out.push_str("[0-9]"),
                    'D' => out.push_str("[^0-9]"),
                    'w' => out.push_str("[0-9A-Za-z_]"),
                    'W' => out.push_str("[^0-9A-Za-z_]"),
                    // Written as escapes, because the `x` flag skips spaces.
                    's' => out.push_str(r"[\t-\r\x20]"),
                    'S' => out.push_str(r"[^\t-\r\x20]"),
                    // In a class it is a backspace, which is left to fail.
                    'b' | 'B' if class == 0 => {
                        out.push_str("(?-u:\\");
                        out.push(next);
                        out.push(')');
                    }
                    _ => {
                        out.push(c);
                        out.push(next);
                    }
                }
            }
            '[' => {
                class += 1;
                out.push(c);
                // A `]` here is a character of the class.
                if class == 1 {
                    out.extend(chars.next_if_eq(&'^'));
                    out.extend(chars.next_if_eq(&']'));
                }
            }
            ']' => {
                class = class.saturating_sub(1);
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn list_of(text: &str) -> Vec<String> {
    text.split(',')
        .map(|item| {
            item.strip_prefix('"')
                .and_then(|item| item.strip_suffix('"'))
                .unwrap_or(item)
                .to_owned()
        })
        .collect()
}

fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

fn whole(text: &str, round: fn(f64) -> f64) -> Option<i64> {
    let text = text.trim();
    // A cast from a float stays within the type's bounds.
    text.parse()
        .ok()
        .or_else(|| number(text).map(|n| round(n) as i64))
}

fn length(text: &str) -> Option<usize> {
    whole(text, f64::trunc).and_then(|n| usize::try_from(n).ok())
}

impl Read {
    /// Whether the rule was understood.
    fn take(&mut self, rule: &str) -> bool {
        let (name, argument) = rule.split_once(':').unwrap_or((rule, ""));
        let numbers = |wanted: usize| {
            let list = list_of(argument);
            (list.len() == wanted && list.iter().all(|n| number(n).is_some())).then_some(list)
        };
        match name {
            "" | "nullable" | "string" | "present" | "sometimes" | "bail" => {}
            "required" => self.required = true,
            "integer" | "int" => self.integer = true,
            "numeric" => self.numeric = true,
            "boolean" | "bool" => self.boolean = true,
            "accepted" => self.accepted = true,
            "min" | "max" | "size" | "gt" | "gte" | "lt" | "lte" => {
                let Some(mut list) = numbers(1) else {
                    return false;
                };
                let value = list.remove(0);
                match name {
                    "min" | "gte" => self.low.push(value),
                    "max" | "lte" => self.high.push(value),
                    "gt" => self.above.push(value),
                    "lt" => self.below.push(value),
                    _ => {
                        self.low.push(value.clone());
                        self.high.push(value);
                    }
                }
            }
            "between" => {
                let Some(mut list) = numbers(2) else {
                    return false;
                };
                self.high.extend(list.pop());
                self.low.extend(list.pop());
            }
            "digits" | "digits_between" => {
                let Some(list) = numbers(if name == "digits" { 1 } else { 2 }) else {
                    return false;
                };
                let count = |text: &String| text.parse::<u32>().ok();
                match (list.first().and_then(count), list.last().and_then(count)) {
                    (Some(low), Some(high)) if low <= high && self.digits.is_none() => {
                        self.digits = Some((low, high));
                    }
                    _ => return false,
                }
            }
            // A second list would replace the first.
            "in" if self.options.is_some() => return false,
            "in" => {
                let mut options = Vec::new();
                for option in list_of(argument) {
                    if !options.contains(&option) && options.len() < MAX_OPTIONS {
                        options.push(option);
                    }
                }
                self.options = Some(options);
            }
            "regex" => match translate(argument) {
                Some(pattern) => self.patterns.insert(0, (pattern, rule.to_owned())),
                None => return false,
            },
            "alpha" | "alpha_num" | "alpha_dash" | "url" | "starts_with" | "ends_with" => {
                let any = || {
                    list_of(argument)
                        .iter()
                        .map(|text| regex::escape(text))
                        .collect::<Vec<_>>()
                        .join("|")
                };
                let pattern = match name {
                    "alpha" => r"^[\pL\pM]*$".to_owned(),
                    "alpha_num" => r"^[\pL\pM\pN]*$".to_owned(),
                    "alpha_dash" => r"^[\pL\pM\pN_-]*$".to_owned(),
                    "url" => r"^[a-zA-Z][a-zA-Z0-9+.-]*://\S+$".to_owned(),
                    "starts_with" => format!("^(?:{})", any()),
                    _ => format!("(?:{})$", any()),
                };
                if crate::regex(&pattern).is_err() {
                    return false;
                }
                self.patterns.push((pattern, rule.to_owned()));
            }
            _ => return false,
        }
        true
    }

    fn build(&self, default: &str, problems: &mut Vec<String>) -> Rules {
        let truth = |text: &str| matches!(text, "0" | "1" | "true" | "false");
        let options = self.options.as_deref();
        if self.accepted || (self.boolean && options.is_none_or(|o| o.iter().all(|o| truth(o)))) {
            let must_be_true = self.accepted
                || options.is_some_and(|o| matches!(o, [only] if only == "1" || only == "true"));
            let digits = !matches!(default, "true" | "false");
            let [no, yes] = if digits {
                ["0", "1"]
            } else {
                ["false", "true"]
            };
            let values = if must_be_true {
                vec![yes.to_owned()]
            } else {
                vec![no.to_owned(), yes.to_owned()]
            };
            self.check_values(&values, problems);
            return Rules::Boolean {
                must_be_true,
                digits,
            };
        }
        if let Some(options) = options
            && !options.is_empty()
        {
            self.check_values(options, problems);
            if self.boolean {
                problems.push("boolean".into());
            }
            return Rules::Choice {
                options: options.to_vec(),
            };
        }
        if self.integer || self.numeric {
            // A number has bounds and no pattern.
            for (_, rule) in &self.patterns {
                problems.push(super::text::line(rule, 100));
            }
            return if self.integer || self.digits.is_some() {
                self.integer_rules(problems)
            } else {
                self.number_rules(problems)
            };
        }
        self.text_rules(default, problems)
    }

    /// For a variable that can only hold `values`: names the rules that one of them breaks.
    fn check_values(&self, values: &[String], problems: &mut Vec<String>) {
        let all = |holds: &dyn Fn(&str) -> bool| values.iter().all(|value| holds(value));
        for (pattern, rule) in &self.patterns {
            if !crate::regex(pattern).is_ok_and(|regex| all(&|value| regex.is_match(value))) {
                problems.push(super::text::line(rule, 100));
            }
        }
        if let Some(options) = &self.options
            && !all(&|value| options.iter().any(|option| option == value))
        {
            problems.push(super::text::line(&format!("in:{}", options.join(",")), 100));
        }
        if self.integer && !all(&|value| value.parse::<i64>().is_ok()) {
            problems.push("integer".into());
        }
        if self.numeric && !all(&|value| number(value).is_some()) {
            problems.push("numeric".into());
        }
        // Laravel compares the value of a number, and the length of anything else.
        let size = |value: &str| {
            if self.integer || self.numeric {
                number(value)
            } else {
                Some(value.chars().count() as f64)
            }
        };
        type Holds = fn(f64, f64) -> bool;
        let bounds: [(&str, &[String], Holds); 4] = [
            ("min", &self.low, |size, bound| size >= bound),
            ("max", &self.high, |size, bound| size <= bound),
            ("gt", &self.above, |size, bound| size > bound),
            ("lt", &self.below, |size, bound| size < bound),
        ];
        for (name, written, holds) in bounds {
            for text in written {
                let bound = number(text);
                if !all(&|value| size(value).zip(bound).is_some_and(|(s, b)| holds(s, b))) {
                    problems.push(format!("{name}:{}", super::text::line(text, 40)));
                }
            }
        }
        if let Some((low, high)) = self.digits
            && !all(&|value| {
                value.bytes().all(|b| b.is_ascii_digit())
                    && (low as usize..=high as usize).contains(&value.len())
            })
        {
            problems.push("that the value is made of so many digits".into());
        }
    }

    fn integer_rules(&self, problems: &mut Vec<String>) -> Rules {
        let digits = self.digits.map(|(low, high)| {
            let ten = |power: u32| 10_i64.saturating_pow(power);
            (
                if low > 1 { ten(low - 1) } else { 0 },
                ten(high).saturating_sub(1),
            )
        });
        let min = (self.low.iter().filter_map(|n| whole(n, f64::ceil)))
            .chain(
                self.above
                    .iter()
                    .filter_map(|n| Some(whole(n, f64::floor)?.saturating_add(1))),
            )
            .chain(digits.map(|d| d.0))
            .max()
            .unwrap_or(-UNBOUNDED);
        let max = (self.high.iter().filter_map(|n| whole(n, f64::floor)))
            .chain(
                self.below
                    .iter()
                    .filter_map(|n| Some(whole(n, f64::ceil)?.saturating_sub(1))),
            )
            .chain(digits.map(|d| d.1))
            .min()
            .unwrap_or(UNBOUNDED);
        if min > max {
            problems.push(format!("the bounds {min} to {max}, which leave no value"));
            return Rules::Integer {
                min: -UNBOUNDED,
                max: UNBOUNDED,
            };
        }
        Rules::Integer { min, max }
    }

    fn number_rules(&self, problems: &mut Vec<String>) -> Rules {
        if !self.above.is_empty() || !self.below.is_empty() {
            problems.push("that the value is strictly above or below its bound".into());
        }
        let unbounded = UNBOUNDED as f64;
        let min = (self.low.iter().chain(&self.above))
            .filter_map(|n| number(n))
            .reduce(f64::max)
            .unwrap_or(-unbounded);
        let max = (self.high.iter().chain(&self.below))
            .filter_map(|n| number(n))
            .reduce(f64::min)
            .unwrap_or(unbounded);
        if min > max {
            problems.push(format!("the bounds {min} to {max}, which leave no value"));
            return Rules::Number {
                min: -unbounded,
                max: unbounded,
            };
        }
        Rules::Number { min, max }
    }

    fn text_rules(&self, default: &str, problems: &mut Vec<String>) -> Rules {
        let mut patterns = self.patterns.iter();
        let first = patterns.next();
        if first.is_some_and(|(_, rule)| rule == "url") {
            problems.push("all of url: only a scheme, :// and no spaces are asked for".into());
        }
        let mut pattern = first.map(|(pattern, _)| pattern.clone());
        for (name, written) in [("gt", &self.above), ("lt", &self.below)] {
            for bound in written {
                problems.push(format!("{name}:{}", super::text::line(bound, 40)));
            }
        }
        for (_, rule) in patterns {
            problems.push(format!(
                "{}, because a variable has one pattern",
                super::text::line(rule, 100)
            ));
        }
        let mut min = self.low.iter().filter_map(|n| length(n)).max().unwrap_or(0);
        let mut max = self.high.iter().filter_map(|n| length(n)).min();
        if let Some((low, high)) = self.digits {
            min = min.max(low as usize);
            max = Some(max.map_or(high as usize, |max| max.min(high as usize)));
            if pattern.is_none() {
                pattern = Some("^[0-9]*$".into());
            } else {
                problems.push("that the value is made of digits".into());
            }
        }
        if self.required {
            min = min.max(1);
        }
        let max = max.unwrap_or_else(|| DEFAULT_MAX.max(default.chars().count()));
        if min > max {
            problems.push(format!(
                "at least {min} characters, which is above the maximum"
            ));
            min = 0;
        }
        Rules::String { min, max, pattern }
    }
}
