//! Split migration SQL outside standard strings, comments and dollar-quoted
//! bodies. Equivalent to the Python regex-based splitter, without pulling in a
//! regex dependency.

/// Split a SQL script on top-level semicolons.
pub fn split_sql_statements(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut statements = Vec::new();
    let mut start = 0;
    let mut i = 0;

    while i < len {
        match bytes[i] {
            b'\'' => {
                i += 1;
                while i < len {
                    if bytes[i] == b'\'' {
                        if i + 1 < len && bytes[i + 1] == b'\'' {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'"' => {
                i += 1;
                while i < len {
                    if bytes[i] == b'"' {
                        if i + 1 < len && bytes[i + 1] == b'"' {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'-' if i + 1 < len && bytes[i + 1] == b'-' => {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
            }
            b'$' => {
                if let Some(next) = skip_dollar_quoted(sql, i) {
                    i = next;
                } else {
                    i += 1;
                }
            }
            b';' => {
                let statement = sql[start..i].trim();
                if !statement.is_empty() {
                    statements.push(statement.to_string());
                }
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }

    let tail = sql[start..].trim();
    if !tail.is_empty() {
        statements.push(tail.to_string());
    }
    statements
}

/// If a dollar-quoted string starts at `index`, return the index just past its
/// closing delimiter. Otherwise return None.
fn skip_dollar_quoted(sql: &str, index: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut cursor = index + 1;

    if cursor < len && bytes[cursor] == b'$' {
        // $$ ... $$
        let body_start = cursor + 1;
        let close = sql[body_start..].find("$$")?;
        return Some(body_start + close + 2);
    }

    if cursor < len && (bytes[cursor].is_ascii_alphabetic() || bytes[cursor] == b'_') {
        cursor += 1;
        while cursor < len && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_') {
            cursor += 1;
        }
        if cursor < len && bytes[cursor] == b'$' {
            let tag = &sql[index..=cursor];
            let body_start = cursor + 1;
            let close = sql[body_start..].find(tag)?;
            return Some(body_start + close + tag.len());
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_bodies_strings_and_comments_are_not_split() {
        let sql = r#"-- semicolon ; in a comment
CREATE FUNCTION example() RETURNS trigger LANGUAGE plpgsql AS $body$
BEGIN
    NEW.email := 'semi;colon';
    RETURN NEW;
END;
$body$;
/* another ; */ SELECT 'it''s;a string', "semi;colon";
SELECT $$untagged;body$$;
"#;
        let statements = split_sql_statements(sql);
        assert_eq!(statements.len(), 3);
        assert!(statements[0].contains("RETURN NEW;"));
        assert!(statements[1].contains("'it''s;a string'"));
        assert_eq!(statements[2], "SELECT $$untagged;body$$");
    }

    #[test]
    fn trailing_statement_without_semicolon_is_kept() {
        assert_eq!(
            split_sql_statements("SELECT 1; SELECT 2"),
            vec!["SELECT 1".to_string(), "SELECT 2".to_string()]
        );
        assert!(split_sql_statements("   ;  ; ").is_empty());
    }

    #[test]
    fn unterminated_dollar_quote_still_splits_on_semicolons() {
        // The Python tokenizer only treats a dollar quote as opaque when it has
        // a matching close, so an unterminated body behaves like plain SQL.
        assert_eq!(
            split_sql_statements("SELECT $tag$; not closed"),
            vec!["SELECT $tag$".to_string(), "not closed".to_string()]
        );
    }
}
