use crate::{stdout, OutputFormat};
use console::{measure_text_width, Term};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use std::borrow::Cow;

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
    pub(crate) fn new(
        output_format: OutputFormat,
        len: u32,
        label: impl Into<Cow<'static, str>>,
        with_status: bool,
    ) -> Self {
        if output_format != OutputFormat::StdOut || len == 0 {
            return Self(None);
        }
        let target = ProgressDrawTarget::stderr();
        if target.is_hidden() {
            return Self(None);
        }
        let label = label.into();
        let (_, columns) = Term::stderr().size();
        let template = progress_template(&label, len, usize::from(columns), with_status);
        let bar = ProgressBar::with_draw_target(Some(u64::from(len)), target).with_style(
            ProgressStyle::with_template(&template)
                .expect("valid progress template")
                .progress_chars("=-"),
        );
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

    pub(crate) fn suspend(&self, f: impl FnOnce()) {
        match &self.0 {
            Some(bar) => bar.suspend(f),
            None => f(),
        }
    }

    pub(crate) fn clear(self) {
        if let Some(bar) = self.0 {
            bar.finish_and_clear();
        }
    }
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
    use super::progress_template;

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
