//! Finds the procedure's structure in the Markdown body: the `#` title, and
//! each `##` heading with its fenced ```` ```step ```` block (ADR-013).
//!
//! A CommonMark parser (pulldown-cmark) is used instead of matching lines, so
//! that `##` or ```` ``` ```` inside another code block, indented code and
//! similar cases are read the way editors render them.
//!
//! A step section runs from its `##` heading to the next heading of level 1
//! or 2. `###` and deeper headings stay inside the section.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::text::LineIndex;

/// The body's structure. Lines are in the whole file.
#[derive(Debug, Default)]
pub(crate) struct Structure {
    /// Text of the first `#` heading.
    pub title: Option<String>,
    /// `##` sections that contain at least one `step` block.
    pub steps: Vec<StepSection>,
    pub problems: Vec<Problem>,
}

#[derive(Debug)]
pub(crate) struct StepSection {
    pub heading: String,
    pub heading_line: u64,
    pub block: StepBlock,
    /// Markdown between the heading and the block, and after the block.
    pub description: String,
}

#[derive(Debug)]
pub(crate) struct StepBlock {
    pub yaml: String,
    /// Line of the opening fence; the YAML starts on the next line.
    pub fence_line: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    /// A `step` block before the first `##` heading, or after a `#` heading
    /// without a `##` in between.
    BlockWithoutHeading { line: u64 },
    /// A second (third, …) `step` block under one heading.
    ExtraBlock { line: u64, heading_line: u64 },
    /// A `step` block whose closing fence is missing.
    Unclosed { line: u64 },
    /// A fenced block tagged like `Step` or `steps`: probably meant as a step.
    LookalikeTag { line: u64, tag: String },
}

/// A section being collected.
struct Open {
    heading: String,
    heading_line: u64,
    /// Byte range of the heading itself.
    heading_range: Range<usize>,
    /// First `step` block: its YAML, fence line and byte range.
    block: Option<(String, u64, Range<usize>)>,
}

/// Reads `body`, whose first line is line `first_line` of the file.
pub(crate) fn read(body: &str, first_line: u64) -> Structure {
    let index = LineIndex::new(body);
    let line = |offset: usize| index.line_of(offset) + first_line - 1;

    let mut out = Structure::default();
    let mut open: Option<Open> = None;
    // Text of the heading being read: (level, text, range).
    let mut heading: Option<(HeadingLevel, String, Range<usize>)> = None;
    // Text of the step block being read: (text, range).
    let mut code: Option<(String, Range<usize>)> = None;

    for (event, range) in Parser::new_ext(body, Options::empty()).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                if level <= HeadingLevel::H2 {
                    close(&mut out, open.take(), body, range.start);
                }
                heading = Some((level, String::new(), range));
            }
            Event::End(TagEnd::Heading(_)) => {
                let Some((level, text, range)) = heading.take() else {
                    continue;
                };
                let text = text.trim().to_string();
                match level {
                    HeadingLevel::H1 if out.title.is_none() => out.title = Some(text),
                    HeadingLevel::H2 => {
                        open = Some(Open {
                            heading: text,
                            heading_line: line(range.start),
                            heading_range: range,
                            block: None,
                        })
                    }
                    _ => {}
                }
            }
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, text, _)) = &mut heading {
                    text.push_str(&t);
                } else if let Some((text, _)) = &mut code {
                    text.push_str(&t);
                }
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let tag = info.split_whitespace().next().unwrap_or("");
                if tag == "step" {
                    code = Some((String::new(), range));
                } else if tag.eq_ignore_ascii_case("step") || tag.eq_ignore_ascii_case("steps") {
                    out.problems.push(Problem::LookalikeTag {
                        line: line(range.start),
                        tag: tag.to_string(),
                    });
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                let Some((yaml, range)) = code.take() else {
                    continue;
                };
                let fence_line = line(range.start);
                if !is_closed(&body[range.clone()]) {
                    out.problems.push(Problem::Unclosed { line: fence_line });
                    continue;
                }
                match &mut open {
                    None => out
                        .problems
                        .push(Problem::BlockWithoutHeading { line: fence_line }),
                    Some(section) if section.block.is_some() => {
                        out.problems.push(Problem::ExtraBlock {
                            line: fence_line,
                            heading_line: section.heading_line,
                        })
                    }
                    Some(section) => section.block = Some((yaml, fence_line, range)),
                }
            }
            _ => {}
        }
    }
    close(&mut out, open, body, body.len());
    out
}

/// Ends a section at byte `end`. Sections without a step block are free
/// Markdown and are dropped.
fn close(out: &mut Structure, open: Option<Open>, body: &str, end: usize) {
    let Some(Open {
        heading,
        heading_line,
        heading_range,
        block: Some((yaml, fence_line, block)),
    }) = open
    else {
        return;
    };
    let before = body[heading_range.end..block.start].trim();
    let after = body[block.end..end].trim();
    let description = match (before.is_empty(), after.is_empty()) {
        (false, false) => format!("{before}\n\n{after}"),
        _ => format!("{before}{after}"),
    };
    out.steps.push(StepSection {
        heading,
        heading_line,
        block: StepBlock { yaml, fence_line },
        description,
    });
}

/// Does the fenced block's source end with a closing fence? CommonMark lets
/// an unclosed fence run to the end of the document; for a step that is a
/// mistake, not a step whose YAML is the rest of the file.
fn is_closed(source: &str) -> bool {
    let lines: Vec<&str> = source.lines().map(strip_container).collect();
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
        return false;
    };
    if lines.len() < 2 {
        return false;
    }
    let fence_char = first.chars().next().unwrap_or('`');
    let fence_len = first.chars().take_while(|&c| c == fence_char).count();
    let last = last.trim_end();
    last.len() >= fence_len && last.chars().all(|c| c == fence_char)
}

/// Strips indentation and blockquote markers in front of a fence.
fn strip_container(line: &str) -> &str {
    line.trim_start_matches([' ', '\t', '>'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_steps_and_descriptions() {
        let body = "\
# Weekly backup

Intro text.

## Check disk

Look first.

```step
id: disk
executor: plugin:shell
```

Notes after.

### Sub heading stays in the section

## Free section without a block

Just text.

## Approve

```step
id: approve
```
";
        let s = read(body, 5);
        assert_eq!(s.title.as_deref(), Some("Weekly backup"));
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        assert_eq!(s.steps.len(), 2);

        let disk = &s.steps[0];
        assert_eq!(disk.heading, "Check disk");
        assert_eq!(disk.heading_line, 9);
        assert_eq!(disk.block.fence_line, 13);
        assert_eq!(disk.block.yaml, "id: disk\nexecutor: plugin:shell\n");
        assert_eq!(
            disk.description,
            "Look first.\n\nNotes after.\n\n### Sub heading stays in the section"
        );

        let approve = &s.steps[1];
        assert_eq!(approve.heading, "Approve");
        assert_eq!(approve.description, "");
    }

    #[test]
    fn headings_and_fences_inside_other_code_are_ignored() {
        let body = "\
## Real

````markdown
## Not a heading

```step
id: fake
```
````

```step
id: real
```
";
        let s = read(body, 1);
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        assert_eq!(s.steps.len(), 1);
        assert_eq!(s.steps[0].block.yaml, "id: real\n");
    }

    #[test]
    fn block_without_heading() {
        let s = read("Intro\n\n```step\nid: a\n```\n", 1);
        assert_eq!(s.problems, [Problem::BlockWithoutHeading { line: 3 }]);
        // A `#` heading closes the `##` section before it.
        let s = read(
            "## A\n\n```step\nid: a\n```\n\n# Part two\n\n```step\nid: b\n```\n",
            1,
        );
        assert_eq!(s.steps.len(), 1);
        assert_eq!(s.problems, [Problem::BlockWithoutHeading { line: 9 }]);
    }

    #[test]
    fn two_blocks_under_one_heading() {
        let s = read("## A\n\n```step\nid: a\n```\n\n```step\nid: b\n```\n", 1);
        assert_eq!(s.steps.len(), 1);
        assert_eq!(
            s.problems,
            [Problem::ExtraBlock {
                line: 7,
                heading_line: 1
            }]
        );
    }

    #[test]
    fn unclosed_block() {
        let s = read("## A\n\n```step\nid: a\n", 1);
        assert!(s.steps.is_empty());
        assert_eq!(s.problems, [Problem::Unclosed { line: 3 }]);
    }

    #[test]
    fn lookalike_tags() {
        let s = read(
            "## A\n\n```Step\nid: a\n```\n\n## B\n\n```steps\nid: b\n```\n",
            1,
        );
        assert!(s.steps.is_empty());
        assert_eq!(
            s.problems,
            [
                Problem::LookalikeTag {
                    line: 3,
                    tag: "Step".into()
                },
                Problem::LookalikeTag {
                    line: 9,
                    tag: "steps".into()
                },
            ]
        );
    }

    #[test]
    fn crlf_and_tilde_fences() {
        let s = read("## A\r\n\r\n~~~step\r\nid: a\r\n~~~\r\n", 1);
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        assert_eq!(s.steps[0].block.fence_line, 3);
        assert_eq!(s.steps[0].block.yaml.trim_end(), "id: a");
    }

    #[test]
    fn heading_with_inline_code() {
        let s = read("## Run `restic`\n\n```step\nid: a\n```\n", 1);
        assert_eq!(s.steps[0].heading, "Run restic");
    }
}
