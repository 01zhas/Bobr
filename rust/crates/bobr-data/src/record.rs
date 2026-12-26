//! The text PostgreSQL writes for a value of a composite type.

/// The fields of `(a,"b c",)`; a field which is NULL is empty and unquoted. `None` for a text
/// of another shape.
pub fn fields(text: &str) -> Option<Vec<Option<String>>> {
    let inner = text.strip_prefix('(')?.strip_suffix(')')?;
    let mut fields = Vec::new();
    let mut field = String::new();
    let (mut quoted, mut any) = (false, false);
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => field.push(chars.next()?),
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => {
                quoted = !quoted;
                any = true;
            }
            ',' if !quoted => {
                fields.push((any || !field.is_empty()).then(|| std::mem::take(&mut field)));
                any = false;
            }
            _ => field.push(c),
        }
    }
    if quoted {
        return None;
    }
    fields.push((any || !field.is_empty()).then_some(field));
    Some(fields)
}

#[cfg(test)]
mod tests {
    use super::fields;

    #[test]
    fn reads_what_record_out_writes() {
        let text = |s: &str| Some(s.to_string());
        assert_eq!(
            fields(r#"(1,"a ""b"", c\\d",,"")"#),
            Some(vec![text("1"), text(r#"a "b", c\d"#), None, text("")])
        );
        assert_eq!(
            fields(r#"(7,"(x,""y z"")")"#),
            Some(vec![text("7"), text(r#"(x,"y z")"#)])
        );
        assert_eq!(fields("()"), Some(vec![None]));
        assert_eq!(fields("1,2"), None);
        assert_eq!(fields(r#"("a)"#), None);
    }
}
