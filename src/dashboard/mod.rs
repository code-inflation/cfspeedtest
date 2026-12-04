mod state;
mod view;

use cfspeedtest::{run::RunConfig, speedtest::observe_speed_test, SpeedTestCLIOptions};
use crossterm::{
    cursor::Show,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use reqwest::blocking::Client;
use state::{Dashboard, Outcome, Update};
use std::{
    io,
    sync::{atomic::Ordering, mpsc},
    thread,
    time::Duration,
};

struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let screen = Self;
        execute!(io::stdout(), EnterAlternateScreen)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
    }
}

fn start_run(
    client: Client,
    options: SpeedTestCLIOptions,
    config: RunConfig,
) -> io::Result<mpsc::Receiver<Update>> {
    let (send, receive) = mpsc::channel();
    thread::Builder::new()
        .name("speedtest".into())
        .spawn(move || {
            let report = observe_speed_test(client, options, config, |event| {
                let _ = send.send(Update::Run(event));
            });
            let _ = send.send(Update::Finished(Outcome {
                status: report.status,
                stop: report.stop_reason,
                exit: report.exit_code(),
            }));
        })?;
    Ok(receive)
}

pub(super) fn run(
    client: Client,
    options: SpeedTestCLIOptions,
    config: RunConfig,
    host: &str,
) -> io::Result<u8> {
    let _screen = Screen::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let result = run_loop(&mut terminal, client, options, &config, host);
    if result.is_err() {
        config.cancelled.store(true, Ordering::SeqCst);
    }
    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    client: Client,
    options: SpeedTestCLIOptions,
    config: &RunConfig,
    host: &str,
) -> io::Result<u8> {
    let mut app = Dashboard::new(&options, host);
    let mut receive = start_run(client.clone(), options.clone(), config.clone())?;
    loop {
        loop {
            match receive.try_recv() {
                Ok(update) => app.apply(update),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) if app.outcome.is_some() => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(io::Error::other(
                        "measurement worker ended without a report",
                    ));
                }
            }
        }
        app.stopping = config.cancelled.load(Ordering::SeqCst);
        if let Some(outcome) = &app.outcome {
            if app.stopping {
                return Ok(outcome.exit);
            }
        }
        terminal.draw(|frame| view::render(frame, &app))?;
        if !event::poll(Duration::from_millis(80))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if let Some(outcome) = &app.outcome {
                    return Ok(outcome.exit);
                }
                config.cancelled.store(true, Ordering::SeqCst);
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if app.outcome.is_some() {
                    return Ok(130);
                }
                config.cancelled.store(true, Ordering::SeqCst);
            }
            KeyCode::Tab | KeyCode::Right => app.switch_view(1),
            KeyCode::BackTab | KeyCode::Left => app.switch_view(-1),
            KeyCode::Down | KeyCode::Char('j') => app.scroll(1),
            KeyCode::Up | KeyCode::Char('k') => app.scroll(-1),
            KeyCode::PageDown => app.scroll(8),
            KeyCode::PageUp => app.scroll(-8),
            KeyCode::Char('r') if app.outcome.is_some() => {
                app = Dashboard::new(&options, host);
                receive = start_run(client.clone(), options.clone(), config.clone())?;
            }
            _ => {}
        }
    }
}
