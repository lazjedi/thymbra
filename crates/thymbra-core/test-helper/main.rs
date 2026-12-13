//! A small program for the `plugin:shell` tests (`tests/shell.rs`). It
//! behaves the same on every OS, unlike `echo` or `sleep`, which Windows does
//! not have as programs.
//!
//!   args A B …     prints each argument as `[A]`
//!   env NAME       prints the variable's value, or `<unset>`
//!   cwd            prints the current folder
//!   exit N         prints `bye` to stderr, exits with code N
//!   sleep MS       sleeps, then prints `woke`
//!   lines N        prints `line 1` … `line N`
//!   bytes N        prints one line of N `x`
//!   bad-utf8       prints a line that is not valid UTF-8
//!   ticker FILE    appends a line to FILE every 50 ms, forever
//!   tree FILE      starts `ticker FILE` as a child and waits for it

use std::io::Write;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let num = |i: usize| arg(i).parse::<u64>().unwrap_or(0);
    let mut out = std::io::stdout().lock();
    match arg(0).as_str() {
        "args" => {
            for a in &args[1..] {
                writeln!(out, "[{a}]").unwrap();
            }
        }
        "env" => {
            let v = std::env::var(arg(1)).unwrap_or_else(|_| "<unset>".into());
            writeln!(out, "{v}").unwrap();
        }
        "cwd" => writeln!(out, "{}", std::env::current_dir().unwrap().display()).unwrap(),
        "exit" => {
            eprintln!("bye");
            std::process::exit(num(1) as i32);
        }
        "sleep" => {
            std::thread::sleep(Duration::from_millis(num(1)));
            writeln!(out, "woke").unwrap();
        }
        "lines" => {
            for i in 1..=num(1) {
                writeln!(out, "line {i}").unwrap();
            }
        }
        "bytes" => writeln!(out, "{}", "x".repeat(num(1) as usize)).unwrap(),
        "bad-utf8" => out.write_all(b"ok \xff\xfe end\n").unwrap(),
        "ticker" => loop {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(arg(1))
                .unwrap();
            f.write_all(b"t\n").unwrap();
            drop(f);
            std::thread::sleep(Duration::from_millis(50));
        },
        "tree" => {
            let exe = std::env::current_exe().unwrap();
            let mut child = std::process::Command::new(exe)
                .arg("ticker")
                .arg(arg(1))
                .spawn()
                .unwrap();
            writeln!(out, "started").unwrap();
            out.flush().unwrap();
            // The ticker never ends, so this waits until the tree is killed.
            let _ = child.wait();
        }
        other => {
            eprintln!("unknown command {other:?}");
            std::process::exit(2);
        }
    }
}
