use crate::{measurements::transfer_columns, stdout, OutputFormat};
use console::{is_dumb, measure_text_width, Term};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle, TermLike};
use std::{borrow::Cow, fmt, io};

#[deprecated(
    since = "2.4.0",
    note = "use speed_test_with_config with OutputFormat::StdOut for built-in terminal progress, or use indicatif directly for a custom bar"
)]
pub fn print_progress(name: &str, curr: u32, max: u32) {
    const BAR_LEN: u32 = 30;
    let progress_line = ((curr as f32 / max as f32) * BAR_LEN as f32) as u32;
    let remaining_line = BAR_LEN - progress_line;
    stdout::print(format_args!(
        "\r{:<15} [{}{}]",
        name,
        (0..progress_line).map(|_| "=").collect::<String>(),
        (0..remaining_line).map(|_| "-").collect::<String>(),
    ));
}

/// Live output for a single measurement stage, independent of result output.
pub(crate) struct Progress(Option<ProgressBar>);

impl Progress {
    pub(crate) fn allows_live_output(output_format: OutputFormat) -> bool {
        // Dependency logs can write to stderr from inside a request. Don't let a
        // redraw move the cursor while another writer can print there.
        output_format == OutputFormat::StdOut && log::max_level() == log::LevelFilter::Off
    }

    pub(crate) fn new(
        output_format: OutputFormat,
        len: u32,
        label: impl Into<Cow<'static, str>>,
        with_status: bool,
        table_label: Option<String>,
    ) -> Self {
        if !Self::allows_live_output(output_format) || len == 0 {
            return Self(None);
        }
        let terminal = Term::buffered_stderr();
        if !terminal.is_term() || is_dumb() {
            return Self(None);
        }
        let columns = usize::from(terminal.size().1);
        let target =
            ProgressDrawTarget::term_like_with_hz(Box::new(ProgressTerminal(terminal)), 20);
        let table_label = table_label.filter(|_| columns >= transfer_columns::ROW_WIDTH);
        let aligned = table_label.is_some();
        let (label, template) = if let Some(label) = table_label {
            (Cow::Owned(label), table_progress_template())
        } else {
            let label = label.into();
            let template = progress_template(&label, len, columns, with_status);
            (label, template)
        };
        let style = ProgressStyle::with_template(&template)
            .expect("valid progress template")
            .progress_chars("=-");
        let style = if aligned {
            style.with_key(
                "samples",
                |state: &ProgressState, output: &mut dyn fmt::Write| {
                    let _ = write!(
                        output,
                        "{}/{}",
                        state.pos(),
                        state.len().unwrap_or_default()
                    );
                },
            )
        } else {
            style
        };
        let bar = ProgressBar::with_draw_target(Some(u64::from(len)), target).with_style(style);
        bar.set_prefix(label);
        Self(Some(bar))
    }

    pub(crate) fn set_position(&self, completed: u32) {
        if let Some(bar) = &self.0 {
            bar.set_position(u64::from(completed));
        }
    }

    pub(crate) fn set_status(&self, message: impl FnOnce() -> String) {
        if let Some(bar) = &self.0 {
            bar.set_message(message());
        }
    }

    pub(crate) fn show_retry(&self, message: impl FnOnce() -> String) {
        if let Some(bar) = &self.0 {
            bar.set_message(message());
            // A normal draw can be throttled, and nothing updates the bar during the wait.
            bar.force_draw();
        }
    }

    pub(crate) fn clear(self) {
        if let Some(bar) = self.0 {
            bar.finish_and_clear();
        }
    }
}

#[derive(Debug)]
struct ProgressTerminal(Term);

impl TermLike for ProgressTerminal {
    fn width(&self) -> u16 {
        self.0.size().1
    }

    fn height(&self) -> u16 {
        self.0.size().0
    }

    fn move_cursor_up(&self, n: usize) -> io::Result<()> {
        self.0.move_cursor_up(n)
    }

    fn move_cursor_down(&self, n: usize) -> io::Result<()> {
        self.0.move_cursor_down(n)
    }

    fn move_cursor_right(&self, n: usize) -> io::Result<()> {
        self.0.move_cursor_right(n)
    }

    fn move_cursor_left(&self, n: usize) -> io::Result<()> {
        self.0.move_cursor_left(n)
    }

    fn write_line(&self, s: &str) -> io::Result<()> {
        self.0.write_line(s)
    }

    fn write_str(&self, s: &str) -> io::Result<()> {
        self.0.write_str(s)
    }

    fn clear_line(&self) -> io::Result<()> {
        self.0.clear_line()
    }

    fn flush(&self) -> io::Result<()> {
        // Indicatif pads to the right margin. Cancel the pending wrap on the
        // last line so an echoed ^C cannot move the cursor down before cleanup.
        self.0.write_str("\r")?;
        self.0.flush()
    }
}

fn table_progress_template() -> String {
    use transfer_columns::{BAR_OFFSET, BAR_WIDTH, SAMPLES_WIDTH};
    let row = transfer_columns::live_row(
        "{prefix}",
        &format!("{{bar:{BAR_WIDTH}}}"),
        &format!("{{samples:>{SAMPLES_WIDTH}}}"),
    );
    format!("{row}\n{:<BAR_OFFSET$}{{wide_msg}}", "")
}

fn progress_template(label: &str, len: u32, columns: usize, with_status: bool) -> String {
    const MAX_BAR_WIDTH: usize = 24;
    // Reserve enough room for both counters even once the bar reaches its target.
    let frame_width = measure_text_width(&format!("{label} {len}/{len} []"));
    let width = columns.saturating_sub(frame_width).min(MAX_BAR_WIDTH);
    let mut template = "{prefix} {pos}/{len}".to_string();
    if width > 0 {
        template.push_str(&format!(" [{{bar:{width}}}]"));
    }
    if with_status {
        template.push_str("\n{wide_msg}");
    }
    template
}

#[cfg(test)]
mod tests {
    use super::{progress_template, table_progress_template};

    #[test]
    fn status_starts_under_the_opening_bar_bracket() {
        let template = table_progress_template();
        let status = template.lines().nth(1).unwrap();
        assert_eq!(
            status.find("{wide_msg}"),
            Some(super::transfer_columns::BAR_OFFSET)
        );
    }

    #[test]
    fn bar_width_is_capped_on_wide_terminals() {
        assert_eq!(
            progress_template("Upload 10MB", 10, 200, true),
            "{prefix} {pos}/{len} [{bar:24}]\n{wide_msg}"
        );
    }

    #[test]
    fn bar_shrinks_or_disappears_when_space_is_tight() {
        assert_eq!(
            progress_template("Upload 10MB", 10, 30, true),
            "{prefix} {pos}/{len} [{bar:10}]\n{wide_msg}"
        );
        assert_eq!(
            progress_template("Latency", 25, 14, false),
            "{prefix} {pos}/{len}"
        );
    }
}
