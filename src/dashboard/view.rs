use super::state::{Dashboard, Series, Stage, View};
use cfspeedtest::{
    run::{RunStatus, StopReason},
    speedtest::TestType,
};
use ratatui::{
    layout::{Constraint, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    symbols::Marker,
    text::{Line, Span},
    widgets::{Axis, Block, Chart, Dataset, GraphType, Padding, Paragraph, Wrap},
    Frame,
};
use std::{net::IpAddr, time::Instant};

const BG: Color = Color::Rgb(16, 18, 24);
const PANEL: Color = Color::Rgb(24, 27, 36);
const BORDER: Color = Color::Rgb(63, 71, 90);
const DIM: Color = Color::Rgb(151, 161, 181);
const TEXT: Color = Color::Rgb(236, 240, 249);
const DOWN: Color = Color::Rgb(255, 167, 81);
const UP: Color = Color::Rgb(195, 167, 255);
const RTT: Color = Color::Rgb(122, 199, 255);
const GOOD: Color = Color::Rgb(104, 224, 172);
const WARN: Color = Color::Rgb(255, 206, 114);

fn bold(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

fn panel(title: impl Into<Line<'static>>) -> Block<'static> {
    Block::bordered()
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::new().fg(BORDER))
        .style(Style::new().bg(PANEL).fg(TEXT))
        .padding(Padding::horizontal(1))
        .title(title)
}

fn title(label: &str, color: Color) -> Line<'static> {
    Line::styled(format!(" {label} "), bold(color))
}

pub(super) fn render(frame: &mut Frame, app: &Dashboard) {
    frame.render_widget(
        Block::new().style(Style::new().bg(BG).fg(TEXT)),
        frame.area(),
    );
    let area = frame.area().inner(Margin {
        horizontal: 1,
        vertical: 0,
    });
    if area.width < 48 || area.height < 18 {
        render_compact(frame, area, app);
        return;
    }

    let [header, body, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(area);
    render_header(frame, header, app);
    match app.view {
        View::Overview => render_overview(frame, body, app),
        View::Samples => render_samples(frame, body, app),
        View::Events => render_events(frame, body, app),
    }
    let controls = if app.outcome.is_some() {
        "Tab Views  ↑↓ Scroll  R Rerun  Q Quit"
    } else {
        "Tab Views  ↑↓ Scroll  Q Stop"
    };
    frame.render_widget(Line::styled(controls, Style::new().fg(DIM)), footer);
}

fn render_header(frame: &mut Frame, area: Rect, app: &Dashboard) {
    let tabs = View::ALL.into_iter().flat_map(|view| {
        let style = if app.view == view {
            bold(BG).bg(RTT)
        } else {
            Style::new().fg(DIM)
        };
        [
            Span::raw(" "),
            Span::styled(format!(" {} ", view.label()), style),
        ]
    });
    let (status, color) = status(app);
    let header = Line::from(vec![
        Span::styled("◈  SPEED TEST", bold(TEXT)),
        Span::styled("  /  ", Style::new().fg(BORDER)),
        Span::styled(status, bold(color)),
    ]);
    frame.render_widget(Paragraph::new(vec![header, Line::from_iter(tabs)]), area);
}

fn status(app: &Dashboard) -> (&'static str, Color) {
    match app.outcome.as_ref().map(|o| (o.status, o.stop)) {
        Some((_, Some(StopReason::Cancelled))) => ("CANCELLED", WARN),
        Some((RunStatus::Complete, _)) => ("COMPLETE", GOOD),
        Some((RunStatus::Partial, _)) => ("PARTIAL", WARN),
        Some((RunStatus::Failed, _)) => ("FAILED", WARN),
        None if app.stopping => ("STOPPING", WARN),
        None => ("LIVE", GOOD),
    }
}

fn render_overview(frame: &mut Frame, area: Rect, app: &Dashboard) {
    let wide = area.width >= 98;
    let hero_height = if area.height >= 26 {
        15
    } else if area.height >= 21 {
        12
    } else {
        8
    };
    let [hero, progress, info, measurements] = Layout::vertical([
        Constraint::Length(hero_height),
        Constraint::Length(3),
        Constraint::Length(if wide { 0 } else { 1 }),
        Constraint::Fill(1),
    ])
    .areas(area);
    let [down, up, side] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Fill(1),
        Constraint::Length(if wide { 29 } else { 0 }),
    ])
    .spacing(1)
    .areas(hero);
    render_chart(
        frame,
        down,
        TestType::Download,
        &app.download,
        app.batches
            .iter()
            .any(|b| b.direction == TestType::Download),
    );
    render_chart(
        frame,
        up,
        TestType::Upload,
        &app.upload,
        app.batches.iter().any(|b| b.direction == TestType::Upload),
    );
    if wide {
        render_connection(frame, side, app);
    } else {
        let (edge, _) = connection(app);
        let baseline = format!(
            "RTT {} ms  ·  Jitter {} ms  ·  {edge}",
            metric(app.latency.mean()),
            metric(app.latency.jitter())
        );
        frame.render_widget(Line::styled(baseline, Style::new().fg(DIM)), info);
    }
    render_timeline(frame, progress, app);
    let [download, upload, latency] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Fill(1),
        Constraint::Length(if wide { 29 } else { 0 }),
    ])
    .spacing(1)
    .areas(measurements);
    render_groups(frame, download, TestType::Download, app);
    render_groups(frame, upload, TestType::Upload, app);
    if wide {
        let block = panel(title("Latency samples", RTT));
        let inner = block.inner(latency);
        frame.render_widget(block, latency);
        let count = format!(
            "Unloaded  {}/{}",
            app.latency.values.len(),
            app.latency_target
        );
        let mut rows = vec![Line::styled(count, bold(TEXT))];
        rows.extend(distribution(
            &app.latency,
            app.latency.max(),
            inner.width,
            RTT,
            true,
        ));
        rows.push(Line::styled(
            format!("0 – {} ms", metric(app.latency.max())),
            Style::new().fg(DIM),
        ));
        if inner.height >= 7 {
            rows.push(Line::raw(""));
            rows.push(Line::styled(
                "Loaded latency and packet",
                Style::new().fg(DIM),
            ));
            rows.push(Line::styled("loss are not measured.", Style::new().fg(DIM)));
        }
        frame.render_widget(Paragraph::new(rows), inner);
    }
}

fn direction_name(direction: TestType) -> &'static str {
    match direction {
        TestType::Download => "Download",
        TestType::Upload => "Upload",
    }
}

fn direction_color(direction: TestType) -> Color {
    match direction {
        TestType::Download => DOWN,
        TestType::Upload => UP,
    }
}

fn render_chart(
    frame: &mut Frame,
    area: Rect,
    direction: TestType,
    series: &Series,
    enabled: bool,
) {
    let color = direction_color(direction);
    let arrow = if direction == TestType::Download {
        "↓"
    } else {
        "↑"
    };
    let block = panel(title(
        &format!("{arrow} {}", direction_name(direction)),
        color,
    ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let p90 = series.p90();
    let label = metric(p90);
    let large =
        p90.is_some() && inner.height >= 10 && label.len() * 4 + 5 <= usize::from(inner.width);
    let [headline, plot, note] = Layout::vertical([
        Constraint::Length(if large { 3 } else { 1 }),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    if large {
        frame.render_widget(Paragraph::new(big_number(&label, color)), headline);
    } else {
        frame.render_widget(
            Line::from(vec![Span::styled(label, bold(color)), Span::raw(" Mbps")]),
            headline,
        );
    }
    frame.render_widget(
        Line::styled(
            format!("p90  ·  {} samples", series.values.len()),
            Style::new().fg(DIM),
        ),
        note,
    );
    let Some(max) = series.max() else {
        let hint = if enabled {
            "Waiting for samples"
        } else {
            "Direction disabled"
        };
        let [_, msg, _] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(plot);
        frame.render_widget(Line::styled(hint, Style::new().fg(DIM)).centered(), msg);
        return;
    };
    let ceiling = (max * 1.12).max(1.0);
    let x_max = series.values.len().saturating_sub(1).max(1) as f64;
    let samples: Vec<_> = series
        .values
        .iter()
        .enumerate()
        .map(|(index, &v)| (index as f64, v))
        .collect();
    let reference = [
        (0.0, p90.unwrap_or_default()),
        (x_max, p90.unwrap_or_default()),
    ];
    let fill = match direction {
        TestType::Download => Color::Rgb(100, 63, 34),
        TestType::Upload => Color::Rgb(70, 54, 109),
    };
    let datasets = vec![
        Dataset::default()
            .graph_type(GraphType::Area)
            .marker(Marker::HalfBlock)
            .style(Style::new().fg(fill))
            .data(&samples),
        Dataset::default()
            .graph_type(GraphType::Line)
            .marker(Marker::HalfBlock)
            .style(Style::new().fg(BORDER))
            .data(&reference),
        Dataset::default()
            .graph_type(GraphType::Line)
            .marker(Marker::HalfBlock)
            .style(Style::new().fg(color))
            .data(&samples),
    ];
    let labels = if plot.height >= 7 {
        vec![
            "0".into(),
            metric(Some(ceiling / 2.0)),
            metric(Some(ceiling)),
        ]
    } else {
        vec!["0".into(), metric(Some(ceiling))]
    };
    let chart = Chart::new(datasets)
        .style(Style::new().bg(PANEL))
        .x_axis(Axis::default().bounds([0.0, x_max]))
        .y_axis(
            Axis::default()
                .style(Style::new().fg(BORDER))
                .bounds([0.0, ceiling])
                .labels(labels),
        );
    frame.render_widget(chart, plot);
}

fn big_number(value: &str, color: Color) -> Vec<Line<'static>> {
    const DIGITS: [[&str; 3]; 10] = [
        ["┏━┓", "┃ ┃", "┗━┛"],
        [" ╻ ", " ┃ ", " ╹ "],
        ["╺━┓", "┏━┛", "┗━╸"],
        ["╺━┓", "╺━┫", "╺━┛"],
        ["╻ ╻", "┗━┫", "  ╹"],
        ["┏━╸", "┗━┓", "╺━┛"],
        ["┏━╸", "┣━┓", "┗━┛"],
        ["╺━┓", "  ┃", "  ╹"],
        ["┏━┓", "┣━┫", "┗━┛"],
        ["┏━┓", "┗━┫", "╺━┛"],
    ];
    (0..3)
        .map(|row| {
            let mut line = String::new();
            for c in value.chars() {
                if let Some(digit) = c.to_digit(10) {
                    line.push_str(DIGITS[digit as usize][row]);
                } else {
                    line.push_str(match (c, row) {
                        ('.', 2) => "▪",
                        ('k', 0) => "╻ ╱",
                        ('k', 1) => "┣╸ ",
                        ('k', 2) => "╹ ╲",
                        _ => " ",
                    });
                }
                line.push(' ');
            }
            let mut spans = vec![Span::styled(line, bold(color))];
            if row == 2 {
                spans.push(Span::styled("Mbps", Style::new().fg(DIM)));
            }
            Line::from(spans)
        })
        .collect()
}

fn connection(app: &Dashboard) -> (String, &'static str) {
    let Some(metadata) = &app.metadata else {
        return ("Edge unavailable".into(), "");
    };
    let family = match metadata.ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => "IPv4",
        Ok(IpAddr::V6(_)) => "IPv6",
        Err(_) => "",
    };
    (
        format!("{}  ·  {}", metadata.colo, metadata.country),
        family,
    )
}

fn render_connection(frame: &mut Frame, area: Rect, app: &Dashboard) {
    let block = panel(title("Connection", RTT));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (edge, family) = connection(app);
    let tail = if family.is_empty() {
        edge
    } else {
        format!("{edge}  ·  {family}")
    };
    let attempts = format!(
        "{}/{} valid probes",
        app.latency.values.len(),
        app.latency_target
    );
    let metrics = vec![
        Line::from(vec![
            Span::styled("Latency  ", Style::new().fg(DIM)),
            Span::styled(format!("{} ms", metric(app.latency.mean())), bold(RTT)),
        ]),
        Line::from(vec![
            Span::styled("Jitter   ", Style::new().fg(DIM)),
            Span::styled(format!("{} ms", metric(app.latency.jitter())), bold(RTT)),
        ]),
    ];
    let mut rows = vec![
        Line::styled(app.host.clone(), bold(TEXT)),
        Line::styled(tail, Style::new().fg(DIM)),
    ];
    if inner.height >= 7 {
        rows.push(Line::raw(""));
    }
    rows.extend(metrics);
    rows.push(Line::styled(attempts, Style::new().fg(DIM)));
    if inner.height >= 7 {
        let plot = sparkline(&app.latency, inner.width);
        rows.push(Line::styled(plot, Style::new().fg(RTT)));
    }
    if inner.height >= 10 {
        rows.push(Line::raw(""));
        rows.push(Line::styled(
            format!("Elapsed  {:.1}s", app.elapsed().as_secs_f64()),
            Style::new().fg(DIM),
        ));
        rows.push(Line::styled(
            format!("Events   {}", error_count(app.errors.len())),
            Style::new().fg(DIM),
        ));
    }
    frame.render_widget(Paragraph::new(rows), inner);
}

fn sparkline(series: &Series, width: u16) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let width = usize::from(width);
    let max = series.max().unwrap_or_default().max(1.0);
    series
        .values
        .iter()
        .skip(series.values.len().saturating_sub(width))
        .map(|v| LEVELS[(7.0 * *v / max).round() as usize])
        .collect()
}

fn error_count(count: usize) -> String {
    let noun = if count == 1 { "error" } else { "errors" };
    format!("{count} {noun}")
}

fn stage_line(app: &Dashboard) -> String {
    if app.stopping && app.outcome.is_none() {
        return "Stopping after the current request…".into();
    }
    let text = match app.stage {
        Stage::Connecting => "Connecting to the test server…".into(),
        Stage::Latency => format!(
            "Measuring unloaded latency  ·  {}/{} probes",
            app.latency_attempts, app.latency_target
        ),
        Stage::Transfer(i) => {
            let batch = &app.batches[i];
            format!(
                "{}  ·  {}  ·  {}/{} samples",
                direction_name(batch.direction),
                payload(batch.bytes),
                batch.samples.values.len(),
                batch.target
            )
        }
        Stage::Done => {
            let reason = match app.outcome.as_ref().and_then(|o| o.stop) {
                Some(StopReason::Deadline) => "Deadline reached",
                Some(StopReason::RetryBudget) => "Retry budget exhausted",
                Some(StopReason::Cancelled) => "Run cancelled",
                None => "Run finished",
            };
            return format!(
                "{reason}  ·  {:.1}s  ·  {}",
                app.elapsed().as_secs_f64(),
                error_count(app.errors.len())
            );
        }
    };
    if let Some(remaining) = app
        .retry_until
        .and_then(|until| until.checked_duration_since(Instant::now()))
    {
        let cause = match app.errors.last().and_then(|e| e.error.status_code) {
            Some(code) if !(200..300).contains(&code) => format!("HTTP {code} · "),
            _ => String::new(),
        };
        let seconds = (remaining.as_secs_f64() * 10.0).ceil() / 10.0;
        return format!("{cause}Retrying in {seconds:.1}s  ·  {text}");
    }
    text
}

const OMITTED_MARK: &str = "·";

fn timeline_bar(app: &Dashboard, width: usize) -> Line<'static> {
    struct Segment {
        target: usize,
        complete: usize,
        color: Color,
        omitted: bool,
    }

    let latency = Segment {
        target: app.latency_target as usize,
        complete: app.latency_attempts as usize,
        color: RTT,
        omitted: false,
    };
    let plan: Vec<_> = std::iter::once(latency)
        .chain(
            app.batches
                .iter()
                .enumerate()
                .map(|(index, batch)| Segment {
                    target: batch.target as usize,
                    complete: batch.samples.values.len(),
                    color: direction_color(batch.direction),
                    omitted: omitted(app, index),
                }),
        )
        .collect();
    let total: usize = plan.iter().map(|segment| segment.target).sum();
    Line::from_iter((0..width).map(|cell| {
        let mut index = cell * total / width;
        for segment in &plan {
            if index < segment.target {
                return if segment.omitted {
                    Span::styled(OMITTED_MARK, Style::new().fg(DIM))
                } else if index < segment.complete {
                    Span::styled("›", bold(segment.color))
                } else {
                    Span::styled("›", Style::new().fg(BORDER))
                };
            }
            index -= segment.target;
        }
        Span::raw(" ")
    }))
}

fn omitted_legend(app: &Dashboard) -> Option<Line<'static>> {
    let count = (0..app.batches.len()).filter(|&i| omitted(app, i)).count();
    if count == 0 {
        return None;
    }
    let noun = if count == 1 { "batch" } else { "batches" };
    let label = if app
        .outcome
        .as_ref()
        .is_some_and(|outcome| outcome.stop.is_some())
    {
        "not run"
    } else {
        "skipped"
    };
    Some(Line::styled(
        format!("{OMITTED_MARK}  {count} payload {noun} {label}"),
        Style::new().fg(DIM),
    ))
}

fn render_timeline(frame: &mut Frame, area: Rect, app: &Dashboard) {
    let color = if app.retry_until.is_some_and(|until| until > Instant::now()) {
        WARN
    } else {
        status(app).1
    };
    let mut rows = vec![
        Line::styled(stage_line(app), bold(color)),
        timeline_bar(app, usize::from(area.width)),
    ];
    rows.extend(omitted_legend(app));
    frame.render_widget(Paragraph::new(rows), area);
}

fn payload(bytes: usize) -> String {
    if bytes >= 1_000_000 {
        format!("{} MB", bytes / 1_000_000)
    } else {
        format!("{} KB", bytes / 1_000)
    }
}

fn metric(value: Option<f64>) -> String {
    match value {
        None => "—".into(),
        Some(value) if value >= 10_000.0 => format!("{:.1}k", value / 1000.0),
        Some(value) => format!("{value:.1}"),
    }
}

fn render_groups(frame: &mut Frame, area: Rect, direction: TestType, app: &Dashboard) {
    let (color, series) = match direction {
        TestType::Download => (DOWN, &app.download),
        TestType::Upload => (UP, &app.upload),
    };
    let block = panel(title(
        &format!("{} samples", direction_name(direction)),
        color,
    ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut rows = Vec::new();
    for (index, batch) in app
        .batches
        .iter()
        .enumerate()
        .filter(|(_, b)| b.direction == direction)
    {
        let active = app.stage == Stage::Transfer(index) && !batch.finished;
        let skipped = omitted(app, index);
        let count = format!("{}/{}", batch.samples.values.len(), batch.target);
        let (mark, accent) = if active {
            ("●", color)
        } else if skipped {
            ("–", DIM)
        } else {
            ("·", DIM)
        };
        rows.push(Line::from(vec![
            Span::styled(format!("{mark} {:<7}", payload(batch.bytes)), bold(accent)),
            Span::styled(
                if skipped { "not run".into() } else { count },
                Style::new().fg(DIM),
            ),
        ]));
        rows.extend(distribution(
            &batch.samples,
            series.max(),
            inner.width,
            color,
            false,
        ));
    }
    if rows.is_empty() {
        rows.push(Line::styled("Direction disabled", Style::new().fg(DIM)));
    }
    frame.render_widget(Paragraph::new(rows), inner);
}

fn omitted(app: &Dashboard, index: usize) -> bool {
    !app.batches[index].finished
        && match app.stage {
            Stage::Transfer(active) => index < active,
            Stage::Done => true,
            _ => false,
        }
}

fn distribution(
    series: &Series,
    ceiling: Option<f64>,
    width: u16,
    color: Color,
    dots: bool,
) -> Vec<Line<'static>> {
    let Some(stats) = series.distribution() else {
        return vec![Line::styled("  · · ·", Style::new().fg(BORDER))];
    };
    let width = usize::from(width).min(100);
    let ceiling = ceiling.unwrap_or(stats[4]).max(f64::EPSILON);
    let position =
        |v: f64| ((v / ceiling).clamp(0.0, 1.0) * width.saturating_sub(1) as f64).round() as usize;
    let [min, q1, median, q3, max] = stats.map(position);
    let graph = (0..width)
        .map(|cell| match cell {
            i if i == median => '╋',
            i if i == min || i == max => '┼',
            i if (q1..=q3).contains(&i) => '━',
            i if (min..=max).contains(&i) => '─',
            _ => '·',
        })
        .collect::<String>();
    let mut result = vec![Line::styled(graph, Style::new().fg(color))];
    if dots {
        let mut points = vec![' '; width];
        for value in &series.values {
            if let Some(point) = points.get_mut(position(*value)) {
                *point = if *point == ' ' { '·' } else { '●' };
            }
        }
        result.push(Line::styled(
            points.into_iter().collect::<String>(),
            Style::new().fg(color),
        ));
    }
    result
}

fn render_samples(frame: &mut Frame, area: Rect, app: &Dashboard) {
    let block = panel(title("Sample distributions", TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let latency = format!(
        "Unloaded latency  ·  {}/{} valid  ·  avg {} ms",
        app.latency.values.len(),
        app.latency_target,
        metric(app.latency.mean())
    );
    let mut rows = Vec::new();
    if app.offset == 0 {
        rows.push(Line::styled(latency, bold(RTT)));
        rows.extend(distribution(
            &app.latency,
            app.latency.max(),
            inner.width,
            RTT,
            true,
        ));
        rows.push(Line::raw(""));
    }
    for (index, batch) in app
        .batches
        .iter()
        .enumerate()
        .skip(app.offset.saturating_sub(1))
    {
        let color = direction_color(batch.direction);
        let name = direction_name(batch.direction);
        let payload = payload(batch.bytes);
        let status = if omitted(app, index) {
            "not run".into()
        } else if batch.samples.values.is_empty()
            && !batch.finished
            && app.stage != Stage::Transfer(index)
        {
            "pending".into()
        } else {
            format!(
                "{}/{} samples  ·  {} failed attempts",
                batch.samples.values.len(),
                batch.target,
                batch.failures
            )
        };
        let axis = match batch.direction {
            TestType::Download => app.download.max(),
            TestType::Upload => app.upload.max(),
        };
        rows.push(Line::styled(
            format!("{name} {payload}  ·  {status}"),
            bold(color),
        ));
        rows.extend(distribution(&batch.samples, axis, inner.width, color, true));
        if let Some([min, _, median, _, max]) = batch.samples.distribution() {
            rows.push(Line::styled(
                format!(
                    "min {}  ·  median {}  ·  max {} Mbps",
                    metric(Some(min)),
                    metric(Some(median)),
                    metric(Some(max))
                ),
                Style::new().fg(DIM),
            ));
        }
        rows.push(Line::raw(""));
    }
    frame.render_widget(Paragraph::new(rows), inner);
}

fn render_events(frame: &mut Frame, area: Rect, app: &Dashboard) {
    let block = panel(title("Run events", WARN));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut rows = vec![
        Line::styled(stage_line(app), bold(status(app).1)),
        Line::raw(""),
    ];
    if app.errors.is_empty() {
        rows.push(Line::styled("No measurement errors.", Style::new().fg(DIM)));
    }
    for error in app
        .errors
        .iter()
        .skip(app.offset)
        .take(usize::from(inner.height))
    {
        let context = error
            .payload_size
            .map(|size| format!("{} {}", error.stage, payload(size)))
            .unwrap_or_else(|| error.stage.clone());
        let reason: String = error
            .error
            .reason
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let status = error
            .error
            .status_code
            .map(|code| format!("HTTP {code} · "))
            .unwrap_or_default();
        rows.push(Line::from(vec![
            Span::styled(format!("{context}  ·  "), bold(WARN)),
            Span::raw(format!("{status}{reason}")),
        ]));
    }
    frame.render_widget(Paragraph::new(rows).wrap(Wrap { trim: true }), inner);
}

fn render_compact(frame: &mut Frame, area: Rect, app: &Dashboard) {
    let (label, color) = status(app);
    let down = metric(app.download.p90());
    let up = metric(app.upload.p90());
    let latency = metric(app.latency.mean());
    let mut lines = vec![
        Line::styled(format!("SPEED TEST / {label}"), bold(color)),
        Line::styled(format!("↓ {down} Mbps  ↑ {up} Mbps"), bold(TEXT)),
        Line::styled(format!("Latency {latency} ms"), bold(RTT)),
        Line::raw(stage_line(app)),
    ];
    lines.extend(omitted_legend(app));
    lines.push(Line::styled(
        "Resize for charts  ·  Q Quit",
        Style::new().fg(DIM),
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::state::{Outcome, Update};
    use cfspeedtest::{measurements::PayloadAttemptStats, run::RunEvent, SpeedTestCLIOptions};
    use clap::Parser;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn renders_all_views_for_wide_narrow_and_tiny_terminals() {
        let options = SpeedTestCLIOptions::parse_from(["cfspeedtest", "-m", "100m"]);
        let mut app = Dashboard::new(&options, "localhost");
        app.apply(Update::Run(RunEvent::LatencyAttempt { ms: Some(0.0) }));
        app.apply(Update::Run(RunEvent::PayloadStarted {
            direction: TestType::Download,
            bytes: 100_000,
            target: 10,
        }));
        app.apply(Update::Run(RunEvent::ThroughputSample { mbps: 17.0 }));
        for (width, height) in [(1, 1), (42, 14), (50, 18), (80, 24), (124, 34)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            for view in View::ALL {
                app.view = view;
                terminal.draw(|frame| render(frame, &app)).unwrap();
            }
        }
    }

    #[test]
    fn timeline_marks_adaptive_skips_without_marking_pending_batches() {
        let mut app = sample_timeline();
        assert_eq!(timeline_bar(&app, 6).to_string(), "››››››");
        assert!(omitted_legend(&app).is_none());

        start_batch(&mut app, TestType::Download);
        finish_batch(&mut app, TestType::Download);
        start_batch(&mut app, TestType::Upload);
        let bar = timeline_bar(&app, 6);
        assert_eq!(bar.to_string(), "›··›››");
        assert_eq!(bar.spans[0].style.fg, Some(DOWN));
        assert_eq!(bar.spans[3].style.fg, Some(BORDER));
        assert_eq!(
            omitted_legend(&app).unwrap().to_string(),
            "·  2 payload batches skipped"
        );

        finish_batch(&mut app, TestType::Upload);
        app.apply(Update::Finished(Outcome {
            status: RunStatus::Complete,
            stop: None,
            exit: 0,
        }));
        let bar = timeline_bar(&app, 6);
        assert_eq!(bar.to_string(), "›··›··");
        assert_eq!(bar.spans[3].style.fg, Some(UP));
        assert_eq!(
            omitted_legend(&app).unwrap().to_string(),
            "·  4 payload batches skipped"
        );
    }

    #[test]
    fn timeline_does_not_describe_batches_left_after_a_deadline_as_adaptive_skips() {
        let mut app = sample_timeline();
        start_batch(&mut app, TestType::Download);
        finish_batch(&mut app, TestType::Download);
        app.apply(Update::Finished(Outcome {
            status: RunStatus::Partial,
            stop: Some(StopReason::Deadline),
            exit: 3,
        }));
        assert_eq!(timeline_bar(&app, 6).to_string(), "›·····");
        assert_eq!(
            omitted_legend(&app).unwrap().to_string(),
            "·  5 payload batches not run"
        );
    }

    fn sample_timeline() -> Dashboard {
        let options = SpeedTestCLIOptions::parse_from([
            "cfspeedtest",
            "-m",
            "10m",
            "-n",
            "1",
            "--nr-latency-tests",
            "0",
        ]);
        Dashboard::new(&options, "localhost")
    }

    fn start_batch(app: &mut Dashboard, direction: TestType) {
        app.apply(Update::Run(RunEvent::PayloadStarted {
            direction,
            bytes: 100_000,
            target: 1,
        }));
    }

    fn finish_batch(app: &mut Dashboard, direction: TestType) {
        app.apply(Update::Run(RunEvent::ThroughputSample { mbps: 10.0 }));
        app.apply(Update::Run(RunEvent::PayloadFinished(
            PayloadAttemptStats {
                test_type: direction,
                payload_size: 100_000,
                attempts: 1,
                successes: 1,
                skipped: 0,
                target_successes: 1,
            },
        )));
    }
}
