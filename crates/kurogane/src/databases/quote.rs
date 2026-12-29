//! The only place that puts names and values into a statement: `CREATE USER`, `GRANT` and
//! `DROP` take no bound parameters. A session sets its own `sql_mode` before it sends any of
//! these, so backslashes always escape and backticks always quote names.

/// A string literal.
pub fn string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for c in value.chars() {
        match c {
            '\'' => quoted.push_str("''"),
            '\\' => quoted.push_str("\\\\"),
            '\0' => quoted.push_str("\\0"),
            c => quoted.push(c),
        }
    }
    quoted.push('\'');
    quoted
}

/// The name of a database.
pub fn name(value: &str) -> String {
    format!("`{}`", value.replace('`', "``"))
}

/// The name of a database as `GRANT` takes it, where `_` and `%` stand for any character unless
/// they are escaped. A host with `partial_revokes` on reads them as they are, and the escapes
/// too, so there are none for it.
pub fn granted(database: &str, partial_revokes: bool) -> String {
    if partial_revokes {
        return name(database);
    }
    let mut escaped = String::with_capacity(database.len() + 4);
    for c in database.chars() {
        if matches!(c, '\\' | '_' | '%') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    name(&escaped)
}

/// A user and where it connects from.
pub fn account(user: &str, from: &str) -> String {
    format!("{}@{}", string(user), string(from))
}

#[cfg(test)]
mod tests {
    use super::{account, granted, name, string};

    #[test]
    fn nothing_ends_a_string_or_a_name_early() {
        assert_eq!(string("plain"), "'plain'");
        assert_eq!(string("it's"), "'it''s'");
        assert_eq!(string("a\\"), "'a\\\\'");
        assert_eq!(string("\\'; DROP"), "'\\\\''; DROP'");
        assert_eq!(string("a\0b"), "'a\\0b'");
        assert_eq!(string("\"`"), "'\"`'");
        assert_eq!(name("a`b"), "`a``b`");
        assert_eq!(name("a'\"b"), "`a'\"b`");
        assert_eq!(account("u'x", "10.0.0.%"), "'u''x'@'10.0.0.%'");
    }

    #[test]
    fn a_grant_names_one_database_only() {
        assert_eq!(granted("s1_a_b", false), "`s1\\_a\\_b`");
        assert_eq!(granted("a%`\\", false), "`a\\%``\\\\`");
        assert_eq!(granted("s1_a", true), "`s1_a`");
    }
}
