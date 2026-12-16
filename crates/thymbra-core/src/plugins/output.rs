//! A plugin step's output: its file in the run's sidecar folder
//! (`<step>.<attempt>.log`, `docs/spec/run-log.md`) and, line by line, the
//! live view (ADR-010).
//!
//! The plugins write masked text only, so the file and the live view both
//! show secrets as `***` (ADR-008). The live view gets each line once its
//! line break is written; the file gets every byte at once.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use tokio::fs::File;
use tokio::io::AsyncWrite;

/// The longest line the live view gets, in bytes. A longer one is cut and
/// ends with `…`; the file always has the whole line.
pub const LIVE_LINE_LIMIT: usize = 4096;

/// Hears each line written to an output file, without its line break.
pub type LiveLines = Arc<dyn Fn(String) + Send + Sync>;

/// Where a plugin step writes its output.
#[derive(Clone)]
pub struct Output {
    path: PathBuf,
    live: Option<LiveLines>,
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Output")
            .field("path", &self.path)
            .field("live", &self.live.is_some())
            .finish()
    }
}

impl Output {
    /// Only the file.
    pub fn file(path: impl Into<PathBuf>) -> Output {
        Output {
            path: path.into(),
            live: None,
        }
    }

    /// The file, and each line to `live` as well.
    pub fn live(path: impl Into<PathBuf>, live: LiveLines) -> Output {
        Output {
            path: path.into(),
            live: Some(live),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file's name, for `output_file` in the run log.
    pub fn file_name(&self) -> Option<String> {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }

    /// Creates the file, or empties it if it is there.
    pub async fn create(&self) -> io::Result<OutputFile> {
        Ok(OutputFile {
            file: File::create(&self.path).await?,
            live: self.live.clone(),
            partial: Vec::new(),
            cut: false,
        })
    }
}

/// An open output file. Everything written goes to the file; each complete
/// line also goes to the live view. A last line without a line break goes
/// there when the file is dropped.
pub struct OutputFile {
    file: File,
    live: Option<LiveLines>,
    /// The start of a line whose line break has not been written yet.
    partial: Vec<u8>,
    /// The current line was longer than [`LIVE_LINE_LIMIT`] and was sent
    /// cut: the rest of it, up to its line break, is not sent.
    cut: bool,
}

impl std::fmt::Debug for OutputFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputFile")
            .field("live", &self.live.is_some())
            .finish_non_exhaustive()
    }
}

impl OutputFile {
    /// Splits what was written into lines for the live view.
    fn feed(&mut self, mut bytes: &[u8]) {
        let Some(live) = self.live.clone() else {
            return;
        };
        while let Some(i) = bytes.iter().position(|&b| b == b'\n') {
            if !self.cut {
                self.partial.extend_from_slice(&bytes[..i]);
                live(live_line(&self.partial));
            }
            self.partial.clear();
            self.cut = false;
            bytes = &bytes[i + 1..];
        }
        if self.cut {
            return;
        }
        self.partial.extend_from_slice(bytes);
        if self.partial.len() > LIVE_LINE_LIMIT {
            live(live_line(&self.partial));
            self.partial.clear();
            self.cut = true;
        }
    }
}

impl Drop for OutputFile {
    fn drop(&mut self) {
        if let Some(live) = &self.live
            && !self.cut
            && !self.partial.is_empty()
        {
            live(live_line(&self.partial));
        }
    }
}

/// One line for the live view: text (bytes that are not UTF-8 become `�`),
/// without a `\r` at its end, at most [`LIVE_LINE_LIMIT`] bytes plus `…`.
fn live_line(bytes: &[u8]) -> String {
    let mut line = String::from_utf8_lossy(bytes).into_owned();
    if line.ends_with('\r') {
        line.pop();
    }
    if line.len() > LIVE_LINE_LIMIT {
        let mut end = LIVE_LINE_LIMIT;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
        line.push('…');
    }
    line
}

impl AsyncWrite for OutputFile {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let n = ready!(Pin::new(&mut this.file).poll_write(cx, buf))?;
        this.feed(&buf[..n]);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().file).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().file).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::io::AsyncWriteExt;

    use super::*;

    /// An output whose live lines are collected.
    fn collected(path: PathBuf) -> (Output, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        let live: LiveLines = Arc::new(move |l| seen.lock().unwrap().push(l));
        (Output::live(path, live), lines)
    }

    #[tokio::test]
    async fn the_file_gets_everything_the_live_view_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("step.1.log");
        let (output, lines) = collected(path.clone());
        let mut file = output.create().await.unwrap();
        file.write_all(b"one\r\ntw").await.unwrap();
        assert_eq!(*lines.lock().unwrap(), ["one"]);
        file.write_all(b"o\n\nthree").await.unwrap();
        file.flush().await.unwrap();
        assert_eq!(*lines.lock().unwrap(), ["one", "two", ""]);
        // The last line, without its line break, when the file is closed.
        drop(file);
        assert_eq!(*lines.lock().unwrap(), ["one", "two", "", "three"]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "one\r\ntwo\n\nthree");
        assert_eq!(output.file_name().as_deref(), Some("step.1.log"));
    }

    #[tokio::test]
    async fn long_lines_are_cut_for_the_live_view_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("step.1.log");
        let (output, lines) = collected(path.clone());
        let mut file = output.create().await.unwrap();
        // Longer than the limit, in two writes, then a short line.
        let long = "é".repeat(LIVE_LINE_LIMIT);
        let (a, b) = long.as_bytes().split_at(LIVE_LINE_LIMIT + 1);
        file.write_all(a).await.unwrap();
        file.write_all(b).await.unwrap();
        file.write_all(b"\nshort\n").await.unwrap();
        file.flush().await.unwrap();
        drop(file);
        let lines = lines.lock().unwrap();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with('…'));
        assert!(lines[0].len() <= LIVE_LINE_LIMIT + '…'.len_utf8());
        assert!(lines[0].trim_end_matches('…').chars().all(|c| c == 'é'));
        assert_eq!(lines[1], "short");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, format!("{long}\nshort\n"));
    }

    #[tokio::test]
    async fn without_a_live_view_only_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("step.1.log");
        let mut file = Output::file(&path).create().await.unwrap();
        file.write_all(b"a\nb").await.unwrap();
        file.flush().await.unwrap();
        drop(file);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\nb");
    }
}
