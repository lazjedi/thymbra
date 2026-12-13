//! Splitting and preparing commands. Running them is tested in
//! `tests/shell.rs`, with a helper program that exists on every OS.

use std::path::Path;

use super::*;
use crate::procedure::{ValidationContext, parse};

fn words(run: &str) -> Vec<String> {
    split_command(run).unwrap()
}

#[test]
fn splits_like_a_posix_shell() {
    assert_eq!(words("echo hi"), ["echo", "hi"]);
    assert_eq!(
        words(r#"echo "a b" 'c d' e\ f"#),
        ["echo", "a b", "c d", "e f"]
    );
    assert_eq!(
        words(r#"say "it's" 'say "x"'"#),
        ["say", "it's", r#"say "x""#]
    );
    // No shell features: these are plain words.
    assert_eq!(
        words("ls | wc > out $HOME *.md"),
        ["ls", "|", "wc", ">", "out", "$HOME", "*.md"]
    );
    assert!(matches!(
        split_command("echo 'open"),
        Err(PrepareError::Split(_))
    ));
    assert!(matches!(split_command("   "), Err(PrepareError::Empty)));
}

#[test]
fn a_reference_is_one_word_part() {
    // From the spec: unquoted references with spaces inside.
    assert_eq!(
        words(r#"git tag -a ${{ inputs.version }} -m "Release ${{ inputs.version }}""#),
        [
            "git",
            "tag",
            "-a",
            "${{ inputs.version }}",
            "-m",
            "Release ${{ inputs.version }}"
        ]
    );
    assert_eq!(
        words("cp ${{ inputs.a }}/x.txt dest"),
        ["cp", "${{ inputs.a }}/x.txt", "dest"]
    );
    // `$${{` stays literal text and is not protected.
    assert_eq!(words("echo $${{ x }}"), ["echo", "$${{", "x", "}}"]);
}

fn step(yaml: &str) -> Step {
    let src = format!(
        "---\nthymbra: 1\nid: t\ninputs:\n  name: {{type: string}}\ncapabilities:\n  plugins: [shell]\n  secrets: [tok]\n---\n# T\n\n## S\n\n```step\n{yaml}```\n"
    );
    let parsed = parse(Path::new("t.md"), &src, &ValidationContext::default());
    let mut p = parsed
        .procedure
        .unwrap_or_else(|| panic!("{:?}", parsed.diagnostics));
    p.steps.remove(0)
}

fn values(r: &Reference) -> Option<String> {
    match r.to_string().as_str() {
        "inputs.name" => Some(r#"Laz "the" O'Brien; rm -rf /"#.into()),
        "secrets.tok" => Some("s3cr3t".into()),
        _ => None,
    }
}

#[test]
fn a_value_stays_inside_its_argument() {
    let s = step("id: s\nexecutor: plugin:shell\nrun: echo \"hello ${{ inputs.name }}\" done\n");
    let cmd = prepare(&s, &values, None, Path::new("/ws")).unwrap();
    assert_eq!(cmd.program, "echo");
    assert_eq!(cmd.args, [r#"hello Laz "the" O'Brien; rm -rf /"#, "done"]);
    assert_eq!(cmd.cwd, Path::new("/ws"));
    assert!(!cmd.raw_windows_arg);
    // The display quotes it back.
    assert_eq!(
        shlex::split(&cmd.display()).unwrap(),
        ["echo", r#"hello Laz "the" O'Brien; rm -rf /"#, "done"]
    );
}

#[test]
fn env_gets_values_and_secrets() {
    let s = step(
        "id: s\nexecutor: plugin:shell\nsecrets: [tok]\nenv:\n  TOKEN: ${{ secrets.tok }}\n  WHO: x-${{ inputs.name }}\nrun: tool\n",
    );
    let cmd = prepare(&s, &values, None, Path::new(".")).unwrap();
    assert_eq!(cmd.env[0], ("TOKEN".to_string(), "s3cr3t".to_string()));
    assert!(cmd.env[1].1.starts_with("x-Laz"));
}

#[test]
fn a_missing_value_is_reported() {
    // A secret the store does not have.
    let s = step(
        "id: s\nexecutor: plugin:shell\nsecrets: [tok]\nenv:\n  T: ${{ secrets.tok }}\nrun: tool\n",
    );
    let err = prepare(&s, &|_: &Reference| None, None, Path::new(".")).unwrap_err();
    assert_eq!(err, PrepareError::Missing(Reference::Secret("tok".into())));
}

#[test]
fn tilde_expands_to_home() {
    let s = step("id: s\nexecutor: plugin:shell\nrun: ls ~ ~/Photos a~b '~x'\n");
    let cmd = prepare(&s, &values, Some(Path::new("/home/laz")), Path::new(".")).unwrap();
    assert_eq!(cmd.args, ["/home/laz", "/home/laz/Photos", "a~b", "~x"]);
}

#[test]
fn shell_true_passes_the_text_unchanged() {
    let s = step("id: s\nexecutor: plugin:shell\nshell: true\nrun: echo a | tee \"b c\"\n");
    let cmd = prepare(&s, &values, None, Path::new(".")).unwrap();
    if cfg!(windows) {
        assert_eq!((cmd.program.as_str(), cmd.raw_windows_arg), ("cmd", true));
        assert_eq!(cmd.args, ["/C", "echo a | tee \"b c\""]);
    } else {
        assert_eq!(cmd.program, "sh");
        assert_eq!(cmd.args, ["-c", "echo a | tee \"b c\""]);
    }
}
