use crate::{stdout, OutputFormat};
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
        // Let the bar and the potentially long retry message each fit the terminal width.
        let template = if with_status {
            "{prefix} {pos}/{len} [{wide_bar}]\n{wide_msg}"
        } else {
            "{prefix} {pos}/{len} [{wide_bar}]"
        };
        let bar = ProgressBar::with_draw_target(Some(u64::from(len)), target).with_style(
            ProgressStyle::with_template(template)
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
