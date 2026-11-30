//! The thin calls into the operating system that tests cannot make in a container: the credential store of the system and the browser.
//! Everything that decides what to do with them lives elsewhere and is tested; this file is left out of coverage, as `main.rs` is.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use keyring_core::CredentialStore;

/// The credential store of this platform: the Secret Service on Linux and BSD, the Keychain on macOS, the Credential Manager on
/// Windows.
///
/// # Errors
///
/// The platform has none, or it is not running, such as the Secret Service without a desktop session.
pub fn credential_store() -> keyring_core::Result<Arc<CredentialStore>> {
    #[cfg(all(unix, not(target_os = "macos")))]
    let store: Arc<CredentialStore> = zbus_secret_service_keyring_store::Store::new()?;
    #[cfg(target_os = "macos")]
    let store: Arc<CredentialStore> = apple_native_keyring_store::keychain::Store::new()?;
    #[cfg(windows)]
    let store: Arc<CredentialStore> = windows_native_keyring_store::Store::new()?;
    Ok(store)
}

/// Opens an address in the default browser and tells whether it did.
#[must_use]
pub fn open_browser(url: &str) -> bool {
    webbrowser::open(url).is_ok()
}

/// Copies text to the clipboard through the terminal with the OSC 52 sequence, which works over SSH too; terminals without it
/// ignore it.
pub fn copy_to_clipboard(text: &str) {
    use base64::Engine;
    use std::io::Write;
    let sequence = format!(
        "\x1b]52;c;{}\x07",
        base64::engine::general_purpose::STANDARD.encode(text)
    );
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(sequence.as_bytes());
    let _ = stdout.flush();
}

/// Sends a desktop notification using the terminal's OSC support.
fn notify(title: &str, body: &str) {
    use std::io::Write;

    let sequence = notification_sequence(title, body, std::env::var_os("TMUX").is_some());
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(sequence.as_bytes());
    let _ = stdout.flush();
}

/// Encodes both notification sequences and optionally wraps each for tmux passthrough.
fn notification_sequence(title: &str, body: &str, tmux: bool) -> String {
    let title: String = title
        .chars()
        .filter(|ch| !ch.is_control() && *ch != ';')
        .collect();
    let body: String = body.chars().filter(|ch| !ch.is_control()).collect();
    let osc777 = format!("\x1b]777;notify;{title};{body}\x07");
    let osc9 = format!("\x1b]9;{body}\x07");
    if tmux {
        format!(
            "\x1bPtmux;{}\x1b\\\x1bPtmux;{}\x1b\\",
            osc777.replace('\x1b', "\x1b\x1b"),
            osc9.replace('\x1b', "\x1b\x1b")
        )
    } else {
        osc777 + &osc9
    }
}

/// Runs the installer of the latest release and tells whether it succeeded.
#[must_use]
pub fn run_installer() -> bool {
    let (program, args) = crate::update::installer(cfg!(windows));
    std::process::Command::new(program)
        .args(args)
        .status()
        .is_ok_and(|status| status.success())
}

/// Runs `transferly-tui update`.
pub fn update() -> std::process::ExitCode {
    let (Ok(releases), Ok(runtime)) = (
        url::Url::parse(crate::update::RELEASES),
        tokio::runtime::Runtime::new(),
    ) else {
        return std::process::ExitCode::FAILURE;
    };
    match runtime.block_on(crate::update::command(
        &mut std::io::stdout(),
        &releases,
        &run_installer,
    )) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        _ => std::process::ExitCode::FAILURE,
    }
}

/// Applies mouse capture to the terminal.
fn mouse_capture(enabled: bool) -> std::io::Result<()> {
    use crossterm::event::{DisableMouseCapture, EnableMouseCapture};

    if enabled {
        crossterm::execute!(std::io::stdout(), EnableMouseCapture)
    } else {
        crossterm::execute!(std::io::stdout(), DisableMouseCapture)
    }
}

/// Resolves the configured editor and its arguments, then runs it with the file as a separate argument.
fn launch_editor(path: &std::path::Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::process::Command;

    let configured = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty());
    let mut command = match configured {
        Some(value) if std::path::Path::new(&value).is_file() => Command::new(value),
        Some(value) => {
            let words = shlex::split(&value.to_string_lossy())
                .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "invalid editor command"))?;
            let (program, arguments) = words
                .split_first()
                .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "empty editor command"))?;
            let mut command = Command::new(program);
            command.args(arguments);
            command
        }
        None => Command::new(if cfg!(windows) { "notepad" } else { "vi" }),
    };
    let status = command.arg(path).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::other(format!("editor exited with {status}")))
    }
}

/// Gives the editor the real terminal and restores the interface even when the command fails.
fn edit_on_terminal(path: &std::path::Path, mouse: bool) -> std::io::Result<()> {
    use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
    use crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};

    let outcome = (|| {
        mouse_capture(false)?;
        crossterm::execute!(std::io::stdout(), DisableBracketedPaste)?;
        ratatui::restore();
        launch_editor(path)
    })();
    enable_raw_mode()?;
    crossterm::execute!(
        std::io::stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste
    )?;
    mouse_capture(mouse)?;
    outcome
}

/// Reads input only while the TUI is active, with no background terminal reader during editing.
async fn next_event(
    mut interval: tokio::time::Interval,
) -> Option<(crate::ui::app::Event, tokio::time::Interval)> {
    loop {
        interval.tick().await;
        if crossterm::event::poll(std::time::Duration::ZERO).ok()?
            && let Some(event) = crate::ui::from_terminal(crossterm::event::read().ok()?)
        {
            return Some((event, interval));
        }
    }
}

/// Opens the interface on the real terminal: sets it up (raw mode, alternate screen, bracketed paste, restored on panic), runs the
/// interface over the events of the terminal and restores it.
///
/// # Errors
///
/// The terminal cannot be set up or drawn on.
pub fn interface(dir: &std::path::Path) -> std::io::Result<()> {
    use crate::config::Config;
    use crate::ui::{self, app::App, runtime};

    let config_path = dir.join(crate::config::FILE_NAME);
    let config = Config::load(&config_path).unwrap_or_default();
    let tokens: Arc<dyn crate::secrets::TokenStore> =
        Arc::from(crate::secrets::open(dir, credential_store()));
    let mut app = App::new(ui::setup(
        &config,
        tokens.as_ref(),
        |name| std::env::var(name).ok(),
        crate::login::host_name(),
    ));
    let mouse = Arc::new(AtomicBool::new(config.settings.mouse));
    let redraw = Arc::new(AtomicBool::new(false));
    let ports = runtime::Ports {
        config_path,
        ssh_home: directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_owned()),
        tokens,
        open_browser: Arc::new(open_browser),
        copy: Arc::new(copy_to_clipboard),
        notify: Arc::new(notify),
        mouse: Arc::new({
            let mouse = mouse.clone();
            move |enabled| {
                mouse.store(enabled, Ordering::Relaxed);
                let _ = mouse_capture(enabled);
            }
        }),
        edit: Arc::new({
            let redraw = redraw.clone();
            move |path| {
                let outcome = edit_on_terminal(path, mouse.load(Ordering::Relaxed));
                redraw.store(true, Ordering::Relaxed);
                outcome
            }
        }),
        releases: url::Url::parse(crate::update::RELEASES).map_err(std::io::Error::other)?,
        listen_on: crate::login::LOOPBACK.to_owned(),
        wait: crate::commands::BROWSER_WAIT,
        tick: std::time::Duration::from_millis(120),
        retry: std::time::Duration::from_secs(2),
    };
    let runtime = tokio::runtime::Runtime::new()?;
    let mut terminal = ratatui::try_init()?;
    let restore = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = mouse_capture(false);
        let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableBracketedPaste);
        restore(info);
    }));
    let result = (|| {
        crossterm::execute!(std::io::stdout(), crossterm::event::EnableBracketedPaste)?;
        mouse_capture(config.settings.mouse)?;
        runtime.block_on(async {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(16));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let events = futures::stream::unfold(interval, next_event);
            let mut draw = |app: &App| {
                if redraw.swap(false, Ordering::Relaxed) {
                    terminal.clear()?;
                }
                terminal.draw(|frame| app.render(frame)).map(|_| ())
            };
            runtime::run(&mut app, &ports, Box::pin(events), &mut draw).await
        })
    })();
    let _ = mouse_capture(false);
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    if result.is_ok() && app.update_requested() && !run_installer() {
        eprintln!(
            "transferly-tui: the installer failed; run `transferly-tui update` to try again."
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::notification_sequence;

    /// Both OSC formats remove control characters and use independent tmux passthrough frames.
    #[test]
    fn encodes_terminal_notifications() {
        let title = "T\x1bransferly";
        let body = "not\x07es.zip\n descargado\u{009c}";
        assert_eq!(
            notification_sequence(title, body, false),
            "\x1b]777;notify;Transferly;notes.zip descargado\x07\x1b]9;notes.zip descargado\x07"
        );
        assert_eq!(
            notification_sequence(title, body, true),
            concat!(
                "\x1bPtmux;\x1b\x1b]777;notify;Transferly;notes.zip descargado\x07\x1b\\",
                "\x1bPtmux;\x1b\x1b]9;notes.zip descargado\x07\x1b\\"
            )
        );
    }
}
