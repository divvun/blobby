//! What the subcommands that move files say while they work: a line per file, a progress bar
//! when standard error is a terminal, and a closing summary.

use std::{
    fmt::Display,
    io::{self, Write},
    sync::Arc,
    time::Duration,
};

use blobby_azure::Progress;
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

const BAR_TEMPLATE: &str =
    "{spinner} {msg} [{bar:30}] {bytes}/{total_bytes} {binary_bytes_per_sec}, {eta} left";

// [spec:blobby:req:cli.progress+2]
fn styled_bar() -> ProgressBar {
    let style = ProgressStyle::with_template(BAR_TEMPLATE)
        .expect("a valid template")
        .progress_chars("=> ");
    ProgressBar::new(0).with_style(style)
}

pub struct Report<W> {
    lines: W,
    quiet: bool,
    bar: Option<ProgressBar>,
    shown_from_start: Option<ProgressDrawTarget>,
    files: usize,
    finished: usize,
}

impl<W: Write> Report<W> {
    /// Lines on `lines`, and no progress bar.
    pub fn new(lines: W, quiet: bool) -> Self {
        Self {
            lines,
            quiet,
            bar: None,
            shown_from_start: None,
            files: 0,
            finished: 0,
        }
    }

    /// Adds a progress bar on standard error, when it is a terminal that can draw one, as `TERM`
    /// says, and the report is not quiet.
    // [spec:blobby:req:cli.progress+2]
    pub fn with_terminal_bar(self) -> Self {
        if ProgressDrawTarget::stderr().is_hidden() {
            return self;
        }
        let bar = styled_bar();
        bar.set_draw_target(ProgressDrawTarget::hidden());
        let mut report = self.with_bar(bar);
        report.shown_from_start = Some(ProgressDrawTarget::stderr());
        report
    }

    /// Draws `bar`, unless the report is quiet.
    // [spec:blobby:req:cli.progress+2]
    pub fn with_bar(mut self, bar: ProgressBar) -> Self {
        if !self.quiet {
            self.bar = Some(bar);
        }
        self
    }

    // [spec:blobby:req:cli.progress+2]
    /// Sets the totals, and only then shows a terminal's bar, so it never shows a total of nothing.
    // [spec:blobby:req:cli.progress+2]
    pub fn start(&mut self, files: usize, bytes: u64) {
        self.files = files;
        self.count();
        if let Some(bar) = &self.bar {
            bar.set_length(bytes);
            if let Some(target) = self.shown_from_start.take() {
                bar.set_draw_target(target);
            }
            bar.enable_steady_tick(Duration::from_millis(100));
        }
    }

    /// The hook that moves the bar as bytes move, when there is a bar.
    // [spec:blobby:req:cli.progress+2]
    pub fn progress(&self) -> Option<Progress> {
        self.bar.clone().map(|bar| {
            let progress: Progress = Arc::new(move |bytes| bar.inc(bytes));
            progress
        })
    }

    fn count(&self) {
        if let Some(bar) = &self.bar {
            bar.set_message(format!("{}/{} files", self.finished, self.files));
        }
    }

    // [spec:blobby:req:cli.progress+2]
    fn write(&mut self, line: impl Display) -> io::Result<()> {
        let lines = &mut self.lines;
        match &self.bar {
            Some(bar) => bar.suspend(|| writeln!(lines, "{line}")),
            None => writeln!(lines, "{line}"),
        }
    }

    /// A line that only says how things are going.
    // [spec:blobby:req:cli.quiet]
    pub fn note(&mut self, line: impl Display) -> io::Result<()> {
        if self.quiet { Ok(()) } else { self.write(line) }
    }

    /// A file moved; the progress hook has already counted its bytes.
    // [spec:blobby:req:cli.quiet]
    pub fn moved(&mut self, line: impl Display) -> io::Result<()> {
        self.finished += 1;
        self.count();
        self.note(line)
    }

    /// A file that needed no moving: its `bytes` count as done.
    // [spec:blobby:req:cli.quiet]
    pub fn skipped(&mut self, line: impl Display, bytes: u64) -> io::Result<()> {
        if let Some(bar) = &self.bar {
            bar.inc(bytes);
        }
        self.moved(line)
    }

    /// A file that could not be moved, said however quiet the report is.
    pub fn failed(&mut self, line: impl Display) -> io::Result<()> {
        self.finished += 1;
        self.count();
        self.write(line)
    }

    pub fn warn(&mut self, line: impl Display) -> io::Result<()> {
        self.write(line)
    }

    /// Removes the bar, then gives the summary unless the report is quiet.
    // [spec:blobby:req:cli.progress+2]
    // [spec:blobby:req:cli.quiet]
    pub fn finish(&mut self, summary: impl Display) -> io::Result<()> {
        if let Some(bar) = self.bar.take() {
            bar.finish_and_clear();
        }
        self.note(summary)
    }

    pub fn into_lines(mut self) -> W
    where
        W: Default,
    {
        std::mem::take(&mut self.lines)
    }
}

/// A transfer that stops early, on an error, takes its bar with it.
// [spec:blobby:req:cli.progress+2]
impl<W> Drop for Report<W> {
    fn drop(&mut self) {
        if let Some(bar) = self.bar.take() {
            bar.finish_and_clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(quiet: bool) -> String {
        let mut report = Report::new(Vec::new(), quiet);
        report.start(3, 30);
        report.note("Skipped .DS_Store").unwrap();
        report.moved("Uploaded a.wav").unwrap();
        report
            .skipped("Skipped b.wav, already uploaded", 10)
            .unwrap();
        report.warn("Warning: c.wav has no hash").unwrap();
        report.failed("Could not upload d.wav").unwrap();
        report
            .finish("1 uploaded, 1 already there, 1 failed")
            .unwrap();
        String::from_utf8(report.into_lines()).unwrap()
    }

    // [spec:blobby:req:cli.quiet/test]
    #[test]
    fn quiet_reports_keep_only_warnings_and_failures() {
        assert_eq!(
            said(false),
            "Skipped .DS_Store\nUploaded a.wav\nSkipped b.wav, already uploaded\n\
             Warning: c.wav has no hash\nCould not upload d.wav\n\
             1 uploaded, 1 already there, 1 failed\n"
        );
        assert_eq!(
            said(true),
            "Warning: c.wav has no hash\nCould not upload d.wav\n"
        );
    }

    // [spec:blobby:req:cli.progress+2/test]
    #[test]
    fn bars_appear_only_on_terminals_and_not_quietly() {
        let quiet = Report::new(Vec::new(), true).with_bar(ProgressBar::hidden());
        assert!(quiet.bar.is_none() && quiet.progress().is_none());
        let plain = Report::new(Vec::new(), false);
        assert!(plain.progress().is_none());
        let on_terminal = Report::new(Vec::new(), false).with_terminal_bar();
        assert_eq!(
            on_terminal.bar.is_some(),
            !ProgressDrawTarget::stderr().is_hidden()
        );
    }

    // [spec:blobby:req:cli.progress+2/test]
    #[test]
    fn bars_count_bytes_and_files() {
        let bar = styled_bar();
        bar.set_draw_target(indicatif::ProgressDrawTarget::hidden());
        let mut report = Report::new(Vec::new(), false).with_bar(bar);
        report.start(2, 30);
        let progress = report.progress().unwrap();
        progress(12);
        report.moved("Downloaded a.wav").unwrap();
        report.skipped("Skipped b.wav", 18).unwrap();
        let bar = report.bar.clone().unwrap();
        assert_eq!((bar.position(), bar.length()), (30, Some(30)));
        assert_eq!(bar.message(), "2/2 files");
        report.finish("done").unwrap();
        assert!(report.bar.is_none());
        assert!(
            String::from_utf8(report.into_lines())
                .unwrap()
                .ends_with("done\n")
        );
    }
}
