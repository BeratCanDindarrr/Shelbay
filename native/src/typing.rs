use std::ops::Range;

// shortcut: lexical context for pairing only. Use syntax spans for interpolated holes
// and variable-length raw string delimiters if those need smart edits too.
pub(crate) fn context(prefix: &str) -> u8 {
    let mut state = 0;
    let mut bytes = prefix.bytes().peekable();
    while let Some(b) = bytes.next() {
        match (state, b) {
            (0, b'/') if bytes.next_if_eq(&b'/').is_some() => state = b'/',
            (0, b'/') if bytes.next_if_eq(&b'*').is_some() => state = b'*',
            (b'*', b'*') if bytes.next_if_eq(&b'/').is_some() => state = 0,
            (0, b'@') if bytes.next_if_eq(&b'"').is_some() => state = b'@',
            (b'@', b'"') if bytes.next_if_eq(&b'"').is_some() => {}
            (b'@', b'"') => state = 0,
            (0, b'"' | b'\'') => state = b,
            (b'"' | b'\'', b'\\') => {
                bytes.next();
            }
            (b'"' | b'\'', _) if state == b => state = 0,
            (b'/' | b'"' | b'\'', b'\n') => state = 0,
            _ => {}
        }
    }
    state
}

fn pair(key: u8) -> Option<u8> {
    Some(match key {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        b'"' | b'\'' => key,
        _ => return None,
    })
}

// Range, replacement, anchor and caret are UTF-8 byte offsets. A cursor move
// alone uses an empty edit so the caller can leave undo history untouched.
pub fn edit(
    code: &str,
    selection: Range<usize>,
    key: &str,
    shift: bool,
) -> Option<(Range<usize>, String, usize, usize)> {
    let selected = code.get(selection.clone())?;
    let at = selection.start;
    let before = &code[..at];
    let after = &code[selection.end..];
    let line = || before.rsplit('\n').next().unwrap_or_default();
    let unit = || {
        if line().starts_with('\t')
            || (!line().starts_with(' ') && (code.starts_with('\t') || code.contains("\n\t")))
        {
            "\t"
        } else {
            "    "
        }
    };
    match key {
        "enter" => {
            let row = line();
            let indent = &row[..row.len() - row.trim_start_matches([' ', '\t']).len()];
            let newline = if code.contains("\r\n") { "\r\n" } else { "\n" };
            let mut text = format!("{newline}{indent}");
            let block = row.trim_end().ends_with('{') && context(before) == 0;
            if block {
                text.push_str(unit());
            }
            let caret = at + text.len();
            let mut range = selection;
            let right = after.trim_start_matches([' ', '\t']);
            if block && right.starts_with('}') {
                range.end += after.len() - right.len();
                text.push_str(newline);
                text.push_str(indent);
            }
            Some((range, text, caret, caret))
        }
        "tab" if selected.is_empty() && !shift => {
            let text = unit();
            let caret = at + text.len();
            Some((selection, text.into(), caret, caret))
        }
        "tab" => {
            let start = at - line().len();
            let end = if selected.ends_with('\n') {
                selection.end
            } else {
                selection.end + after.find('\n').unwrap_or(after.len())
            };
            let mut text = String::new();
            let mut caret = at;
            let step = unit();
            for row in code[start..end].split_inclusive('\n') {
                if shift {
                    let n = if row.starts_with('\t') {
                        1
                    } else {
                        row.bytes().take(4).take_while(|&c| c == b' ').count()
                    };
                    if selected.is_empty() {
                        caret -= n.min(at - start);
                    }
                    text.push_str(&row[n..]);
                } else {
                    text.push_str(step);
                    text.push_str(row);
                }
            }
            if text == code[start..end] {
                return Some((at..at, String::new(), at, selection.end));
            }
            let (anchor, caret) = if selected.is_empty() {
                (caret, caret)
            } else {
                (start, start + text.len())
            };
            Some((start..end, text, anchor, caret))
        }
        "backspace" if selected.is_empty() => {
            let open = *before.as_bytes().last()?;
            if pair(open)? != *after.as_bytes().first()? || context(&before[..at - 1]) != 0 {
                return None;
            }
            Some((at - 1..at + 1, String::new(), at - 1, at - 1))
        }
        "(" | "[" | "{" | ")" | "]" | "}" | "\"" | "'" => {
            let b = key.as_bytes()[0];
            let state = context(before);
            if selected.is_empty()
                && after.starts_with(key)
                && match b {
                    b')' | b']' | b'}' => state == 0,
                    b'"' | b'\'' => {
                        (state == b || (state == b'@' && b == b'"'))
                            && before.bytes().rev().take_while(|&c| c == b'\\').count() % 2 == 0
                    }
                    _ => false,
                }
            {
                return Some((at..at, String::new(), at + 1, at + 1));
            }
            let close = pair(b)? as char;
            if state != 0
                || (selected.is_empty()
                    && after.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
            {
                return None;
            }
            let text = format!("{key}{selected}{close}");
            let caret = selection.end + 1;
            Some((selection, text, at + 1, caret))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn apply(
        code: &str,
        selection: Range<usize>,
        key: &str,
        shift: bool,
    ) -> (String, Range<usize>) {
        let (range, patch, anchor, caret) = edit(code, selection, key, shift).unwrap();
        let mut out = code.to_string();
        out.replace_range(range, &patch);
        assert!(out.get(anchor..caret).is_some());
        (out, anchor..caret)
    }

    #[test]
    fn enter_preserves_indent_and_line_endings() {
        let code = "\tif (ş) {  }\r\n";
        let at = code.find('{').unwrap() + 1;
        assert_eq!(
            apply(code, at..at, "enter", false),
            ("\tif (ş) {\r\n\t\t\r\n\t}\r\n".into(), at + 4..at + 4)
        );
        assert_eq!(
            apply("  a;", 4..4, "enter", false),
            ("  a;\n  ".into(), 7..7)
        );
        assert_eq!(apply("  // {", 6..6, "enter", false).0, "  // {\n  ");
    }

    #[test]
    fn tabs_do_not_indent_next_unselected_line() {
        let text = "ğ\r\nx\r\nz";
        let (out, sel) = apply(text, 0..7, "tab", false);
        assert_eq!(out, "    ğ\r\n    x\r\nz");
        assert_eq!(apply(&out, sel, "tab", true), (text.into(), 0..7));
        assert_eq!(apply("    t", 2..2, "tab", true), ("t".into(), 0..0));
    }

    #[test]
    fn pair_wrap_skip_and_delete() {
        assert_eq!(apply("ğ", 0..2, "[", false), ("[ğ]".into(), 1..3));
        assert_eq!(apply("ğ", 2..2, "(", true), ("ğ()".into(), 3..3));
        assert_eq!(apply("ğ()", 3..3, ")", true), ("ğ()".into(), 4..4));
        assert_eq!(apply("ğ()", 3..3, "backspace", false), ("ğ".into(), 2..2));
        assert_eq!(apply("\"\"", 1..1, "\"", false), ("\"\"".into(), 2..2));
        assert!(edit("ğ", 1..1, "(", false).is_none());
        for prefix in ["// ", "/*\n ", "\"hi ", "@\"a\n ", "\"a\\\" "] {
            assert!(edit(prefix, prefix.len()..prefix.len(), "{", false).is_none());
        }
    }
}
