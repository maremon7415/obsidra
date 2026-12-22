//! Lays out JSON for reading. Works on the text itself, so numbers, the order of keys and odd spellings stay as they were.

/// Two spaces, or whatever `indent` is, for each level. The error says where the mistake is.
pub fn format(text: &str, indent: &str) -> Result<String, String> {
    // This also bounds how deep it goes.
    serde_json::from_str::<serde::de::IgnoredAny>(text).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(text.len() * 5 / 4);
    let mut depth = 0;
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        (0..depth).for_each(|_| out.push_str(indent));
    };
    let mut rest = text.char_indices().peekable();
    while let Some((at, c)) = rest.next() {
        match c {
            '"' => {
                let mut end = at + 1;
                while let Some((i, c)) = rest.next() {
                    end = i + 1;
                    match c {
                        '\\' => _ = rest.next(),
                        '"' => break,
                        _ => {}
                    }
                }
                out.push_str(&text[at..end]);
            }
            '{' | '[' => {
                out.push(c);
                while rest.next_if(|(_, c)| c.is_ascii_whitespace()).is_some() {}
                if let Some((_, close)) = rest.next_if(|(_, c)| matches!(c, '}' | ']')) {
                    out.push(close);
                } else {
                    depth += 1;
                    line(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth -= 1;
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            c => out.push(c),
        }
    }
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::format;

    #[test]
    fn only_the_space_changes() {
        let odd = "{\"b\":1.0,\"a\" : [1,2 , {} ,[ ]],\n\"é\\\"{,\":12345678901234567890123,\"x\":{\"y\":null}}";
        let made = format(odd, "  ").unwrap();
        assert_eq!(made, "{\n  \"b\": 1.0,\n  \"a\": [\n    1,\n    2,\n    {},\n    []\n  ],\n  \"é\\\"{,\": 12345678901234567890123,\n  \"x\": {\n    \"y\": null\n  }\n}\n");
        assert_eq!(format(&made, "  ").unwrap(), made);
        assert_eq!(format(" 5 ", "  ").unwrap(), "5\n");
        assert!(format("{\"a\":}", "  ").unwrap_err().contains("line 1"));
        assert!(format(&"[".repeat(100_000), "  ").is_err());
    }
}
