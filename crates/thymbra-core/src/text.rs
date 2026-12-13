//! Small text helpers shared by the procedure and run log parsers.

/// Removes a UTF-8 byte order mark, which some Windows editors write.
pub(crate) fn strip_bom(src: &str) -> &str {
    src.strip_prefix('\u{feff}').unwrap_or(src)
}

/// Maps byte offsets to 1-based line numbers.
#[derive(Debug)]
pub(crate) struct LineIndex {
    /// Byte offset where each line starts; `starts[0] == 0`.
    starts: Vec<usize>,
}

impl LineIndex {
    pub(crate) fn new(src: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        LineIndex { starts }
    }

    /// 1-based line containing byte `offset`.
    pub(crate) fn line_of(&self, offset: usize) -> u64 {
        // partition_point gives the number of line starts <= offset.
        self.starts.partition_point(|&s| s <= offset) as u64
    }
}

/// A file split into its YAML frontmatter and the Markdown body after it.
#[derive(Debug)]
pub(crate) struct Split<'a> {
    /// The YAML between the two `---` lines.
    pub yaml: &'a str,
    /// Everything after the closing `---` line.
    pub body: &'a str,
    /// 1-based line of `body`'s first line in the whole file.
    pub body_first_line: u64,
}

/// What is wrong with a file's frontmatter delimiters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrontmatterError {
    /// The first line is not `---`.
    Missing,
    /// No closing `---` line.
    Unclosed,
}

/// The YAML in frontmatter starts on line 2 (line 1 is `---`).
pub(crate) const FRONTMATTER_FIRST_LINE: u64 = 2;

/// Splits `---\n<yaml>\n---\n<body>`. Accepts LF and CRLF line endings.
pub(crate) fn split_frontmatter(src: &str) -> Result<Split<'_>, FrontmatterError> {
    let mut lines = line_spans(src);
    match lines.next() {
        Some((_, "---")) => {}
        _ => return Err(FrontmatterError::Missing),
    }
    let yaml_start = src.find('\n').map_or(src.len(), |i| i + 1);
    for (number, (start, line)) in lines.enumerate() {
        if line == "---" {
            let after = src[start..].find('\n').map_or(src.len(), |i| start + i + 1);
            return Ok(Split {
                yaml: &src[yaml_start..start],
                body: &src[after..],
                // `number` counts from line 2; the body starts after this line.
                body_first_line: number as u64 + 3,
            });
        }
    }
    Err(FrontmatterError::Unclosed)
}

/// Yields `(byte offset, line without "\n" or "\r\n")` for each line.
pub(crate) fn line_spans(src: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    src.split_inclusive('\n').map(move |raw| {
        let start = offset;
        offset += raw.len();
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        (start, line.strip_suffix('\r').unwrap_or(line))
    })
}

/// A serde-saphyr error as one line, without the position and source snippet
/// it adds: our messages carry the file line themselves.
/// Rust-specific wording in the parser's messages is replaced with plain words.
pub(crate) fn yaml_message(e: &serde_saphyr::Error) -> String {
    let full = e.without_snippet().to_string();
    let mut msg = full.lines().next().unwrap_or("").trim();
    for cut in [" at line ", "; use Option<", ", set DuplicateKeyPolicy"] {
        if let Some(i) = msg.rfind(cut) {
            msg = &msg[..i];
        }
    }
    if let Some(key) = msg.strip_prefix("duplicate mapping key: ") {
        return format!("duplicate key `{key}`");
    }
    let mut msg = msg.to_string();
    for (from, to) in [
        ("a nonzero u32", "a whole number of at least 1"),
        ("invalid u32", "expected a whole number"),
        ("invalid u64", "expected a whole number"),
        ("into string", "into text"),
    ] {
        msg = msg.replace(from, to);
    }
    msg
}

/// Finds the 1-based line of a top-level `key:` in a YAML mapping, for fields
/// whose value type carries no position (bools, durations).
pub(crate) fn key_line(yaml: &str, key: &str) -> Option<u64> {
    line_spans(yaml).enumerate().find_map(|(i, (_, line))| {
        let rest = line.strip_prefix(key)?;
        rest.trim_start().starts_with(':').then_some(i as u64 + 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_index_maps_offsets() {
        let idx = LineIndex::new("ab\ncd\n\nef");
        assert_eq!(idx.line_of(0), 1);
        assert_eq!(idx.line_of(2), 1); // the '\n' itself
        assert_eq!(idx.line_of(3), 2);
        assert_eq!(idx.line_of(6), 3);
        assert_eq!(idx.line_of(7), 4);
    }

    #[test]
    fn splits_frontmatter_lf_and_crlf() {
        for src in [
            "---\na: 1\n---\n# T\nbody\n",
            "---\r\na: 1\r\n---\r\n# T\r\nbody\r\n",
        ] {
            let s = split_frontmatter(src).unwrap();
            assert_eq!(s.yaml.trim_end(), "a: 1");
            assert!(s.body.starts_with("# T"));
            assert_eq!(s.body_first_line, 4);
        }
    }

    #[test]
    fn empty_frontmatter_and_empty_body() {
        let s = split_frontmatter("---\n---").unwrap();
        assert_eq!(s.yaml, "");
        assert_eq!(s.body, "");
        assert_eq!(s.body_first_line, 3);
    }

    #[test]
    fn frontmatter_errors() {
        assert_eq!(
            split_frontmatter("# no fm\n").unwrap_err(),
            FrontmatterError::Missing
        );
        assert_eq!(
            split_frontmatter(" ---\n").unwrap_err(),
            FrontmatterError::Missing
        );
        assert_eq!(
            split_frontmatter("---\na: 1\n").unwrap_err(),
            FrontmatterError::Unclosed
        );
    }

    #[test]
    fn bom_is_stripped() {
        assert_eq!(strip_bom("\u{feff}---"), "---");
        assert_eq!(strip_bom("---"), "---");
    }

    #[test]
    fn key_line_finds_top_level_keys_only() {
        let yaml = "id: a\nshell: true\nenv:\n  shell: x\ntimeout : 2h\n";
        assert_eq!(key_line(yaml, "shell"), Some(2));
        assert_eq!(key_line(yaml, "timeout"), Some(5));
        assert_eq!(key_line(yaml, "sh"), None);
        assert_eq!(key_line(yaml, "missing"), None);
    }
}
