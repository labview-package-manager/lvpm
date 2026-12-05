//! Turning core's events into the CLI's terminal output.
//!
//! The renderer is stateful: it knows when a line has been begun and not yet
//! ended (`  checking feed ... `), so that the end of that line lands on it and
//! any other output starts on a line of its own. One file per core module holds
//! the wording of that module's events; this file routes events to them and
//! owns the two streams. `query` words what a query returns instead, and the
//! `check`, `community`, `init`, `launch`, `venv` and `viserver` files also
//! word what their commands return.

pub mod build;
pub mod check;
pub mod community;
pub mod edit;
mod env;
mod headless;
mod hooks;
mod index;
pub mod init;
mod install;
pub mod json;
pub mod launch;
mod linkfix;
pub mod lock;
pub mod publish;
pub mod query;
mod refresh;
mod relink;
pub mod sync;
mod uninstall;
pub mod venv;
pub mod viserver;

use lvpm_core::events::{Event, EventSink, Level};
use lvpm_core::ops::env::shell_word;
use std::io::Write;
use std::sync::{Mutex, PoisonError};

/// The stream an event is written to. Each event goes to exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    Out,
    Err,
}

pub struct Renderer {
    out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
    /// The stream a begun line is waiting to be ended on.
    open: Option<Stream>,
    /// The begun line of the package being installed, written again in full
    /// when a resave's lines came between it and its end.
    package_line: String,
    /// The sync was declined: nothing was installed, so no time is reported.
    declined: bool,
    /// The command the user typed with `--yes` added, for the `next:` hint of a
    /// sync they declined; see [`rerun_command`].
    rerun: String,
    /// `-v`: events of level `Debug` are shown too.
    verbose: bool,
    /// Warnings and errors are written in colour. The stream drops the codes
    /// when it is not a terminal.
    color: bool,
    /// The level of the event being rendered, which picks the colour.
    level: Level,
}

impl Renderer {
    pub fn new(out: Box<dyn Write + Send>, err: Box<dyn Write + Send>) -> Renderer {
        Renderer {
            out,
            err,
            open: None,
            package_line: String::new(),
            declined: false,
            rerun: String::new(),
            verbose: false,
            color: false,
            level: Level::Info,
        }
    }

    /// Say `command` where a hint tells the user to run the command again with
    /// `--yes`.
    pub fn rerun_with(mut self, command: String) -> Renderer {
        self.rerun = command;
        self
    }

    /// Show the events of level `Debug` as well.
    pub fn verbose(mut self, verbose: bool) -> Renderer {
        self.verbose = verbose;
        self
    }

    /// Write warnings and errors in colour.
    pub fn color(mut self, color: bool) -> Renderer {
        self.color = color;
        self
    }

    pub fn render(&mut self, event: &Event) {
        self.level = event.level();
        if self.level == Level::Debug && !self.verbose {
            return;
        }
        match event {
            // Progress for a front end that draws it; the CLI's own lines
            // come from the events that carry what happened.
            Event::PhaseStarted { .. } => {}
            Event::FeedCheckStart { .. }
            | Event::FeedChecked { .. }
            | Event::LocalPackageIgnored { .. }
            | Event::OciSourceUnpinned { .. } => index::render(self, event),
            Event::LinkfixStarted { .. }
            | Event::LinkfixPreparing
            | Event::LinkfixPlanned { .. }
            | Event::LinkfixFailed { .. }
            | Event::LinkfixReportWritten { .. }
            | Event::LinkfixFileChanged { .. }
            | Event::LinkfixFileSkipped { .. }
            | Event::LinkfixDone { .. }
            | Event::LoadCheckStarting { .. }
            | Event::LoadCheckBroken { .. }
            | Event::LoadCheckDone { .. }
            | Event::LoadCheckIncomplete { .. } => linkfix::render(self, event),
            Event::RelinkDoneNotClearable { .. }
            | Event::RelinkProgress { .. }
            | Event::RelinkProgressUnreadable { .. }
            | Event::RelinkStarted { .. }
            | Event::RelinkFolderStarted { .. }
            | Event::RelinkFolderDone { .. }
            | Event::RelinkFolderFailed { .. }
            | Event::RelinkPlanned { .. }
            | Event::VenvLabviewLeftOpen { .. }
            | Event::NothingToRelink { .. } => relink::render(self, event),
            Event::ManifestInUse { .. }
            | Event::LabviewBareYear { .. }
            | Event::OldFormGroup { .. }
            | Event::PalettesMerged { .. }
            | Event::VipmManifestConverted { .. }
            | Event::InstallTarget { .. }
            | Event::IndexesLoading
            | Event::IndexesLoaded { .. }
            | Event::DependencySatisfied { .. }
            | Event::DependencyUnresolved { .. }
            | Event::Resolved { .. }
            | Event::NipmNotInstalled { .. }
            | Event::GroupsNotSelected { .. }
            | Event::PackageAlreadyInstalled { .. }
            | Event::PackageNotDowngraded { .. }
            | Event::PackageReplacing { .. }
            | Event::PackageStart { .. }
            | Event::PackageDone { .. }
            | Event::PlannedWrites { .. }
            | Event::FilesKept { .. }
            | Event::GroupSkipped { .. }
            | Event::MissingFromArchive { .. }
            | Event::HooksNotRun { .. }
            | Event::HooksSkipped { .. }
            | Event::InstallDone { .. }
            | Event::InstallTook { .. }
            | Event::VenvHooksNotRun { .. }
            | Event::DownloadRetrying { .. }
            | Event::InstallRecordIgnored { .. }
            | Event::PhaseSkipped { .. }
            | Event::LaunchHint
            | Event::StagingLeftoverRemoved { .. }
            | Event::UnrecordedFolderReplaced { .. }
            | Event::ResaveStarting
            | Event::ResaveStarted { .. }
            | Event::ResaveDone { .. }
            | Event::ResaveFailed { .. }
            | Event::ResaveStartFailed { .. }
            | Event::ResaveRecap { .. }
            | Event::ResavePlanned { .. }
            | Event::ResaveSkipped { .. } => install::render(self, event),
            Event::HookStarting { .. }
            | Event::HookRan { .. }
            | Event::HookFailed { .. }
            | Event::HookRecordNotUpdated { .. }
            | Event::PostInstallHooksStarted { .. }
            | Event::RerunHooksNothingToDo
            | Event::RerunHookViGone { .. }
            | Event::RerunHookStarting { .. }
            | Event::RerunHookRan { .. }
            | Event::RerunHookFailed { .. } => hooks::render(self, event),
            Event::RefreshStarted
            | Event::RefreshStepDone { .. }
            | Event::RefreshStepFailed { .. }
            | Event::RefreshUnavailable { .. } => refresh::render(self, event),
            Event::PackageRemoved { .. }
            | Event::UninstallFailed { .. }
            | Event::UninstallDeclaredInProject { .. }
            | Event::UninstallRequiredBy { .. }
            | Event::DependencyKept { .. }
            | Event::PostUninstallNotStaged { .. }
            | Event::UninstallHooksNotRun { .. } => uninstall::render(self, event),
            Event::VenvManifestWritten { .. }
            | Event::VenvRemoved { .. }
            | Event::VenvPortMoved { .. }
            | Event::VenvShadowed { .. }
            | Event::VenvWindowsWarning { .. } => venv::render(self, event),
            Event::LockHashing { .. }
            | Event::GitHubListed { .. }
            | Event::RequirementUnresolved { .. }
            | Event::ImportLocked { .. }
            | Event::HeldBack { .. }
            | Event::LockChanged { .. }
            | Event::LockWritten { .. }
            | Event::AttestationChecking { .. }
            | Event::AttestationsNotChecked { .. }
            | Event::LockUpToDate { .. }
            | Event::ManifestUpdated { .. }
            | Event::LockNothingNewer { .. }
            | Event::LockWouldChange { .. } => lock::render(self, event),
            Event::ManifestEdited { .. }
            | Event::InstallAddsToProject { .. }
            | Event::UninstallRemovesFromProject { .. }
            | Event::UninstalledStillListed { .. } => edit::render(self, event),
            Event::SyncLockMissing { .. }
            | Event::SyncUnresolved { .. }
            | Event::SyncMigration { .. }
            | Event::SyncPlanned { .. }
            | Event::SyncDeclined { .. }
            | Event::SyncNothingToDo => sync::render(self, event),
            Event::VenvLabviewStarting { .. }
            | Event::VenvLabviewStillStarting { .. }
            | Event::PortInTimeWait { .. } => launch::render(self, event),
            Event::LabviewStarting { .. } => viserver::render(self, event),
            Event::VenvSelected { .. }
            | Event::VenvCreated { .. }
            | Event::VenvWouldBeCreated { .. } => env::render(self, event),
            Event::HeadlessInstallationChosen { .. } | Event::HeadlessImpliesLocked => {
                headless::render(self, event)
            }
            Event::InitManifestWritten { .. }
            | Event::InitNoLabview
            | Event::InitDependenciesAdded { .. }
            | Event::InitArchivesExtracted { .. }
            | Event::InitPackageNotEmbedded { .. }
            | Event::InitGitignore { .. }
            | Event::InitGit { .. } => init::render(self, event),
            Event::AppBuildStarting { .. } => build::render(self, event),
            Event::ArchiveFetching { .. } => query::render(self, event),
            Event::OciUploading { .. } => publish::render(self, event),
            Event::IndexEntryAdded { .. }
            | Event::IndexVersionAccepted { .. }
            | Event::IndexRefused { .. }
            | Event::IndexNeedsReview { .. }
            | Event::IndexNothingToCheck => community::render(self, event),
        }
    }

    /// A whole line. A line left open is ended first.
    fn line(&mut self, stream: Stream, text: &str) {
        self.end_open_line();
        self.write(stream, &format!("{text}\n"));
    }

    /// The first part of a line, flushed so it shows before the wait it
    /// announces.
    fn begin(&mut self, stream: Stream, text: &str) {
        self.end_open_line();
        self.write(stream, text);
        self.flush(stream);
        self.open = Some(stream);
    }

    /// More of the line begun on `stream`, which stays open for its end. Starts
    /// a line when none is open there.
    fn append(&mut self, stream: Stream, text: &str) {
        if self.open.is_some_and(|open| open != stream) {
            self.end_open_line();
        }
        self.write(stream, text);
        self.flush(stream);
        self.open = Some(stream);
    }

    /// The rest of the line begun on `stream`; a line of its own when none is
    /// open there.
    fn end(&mut self, stream: Stream, text: &str) {
        if self.open != Some(stream) {
            return self.line(stream, text);
        }
        self.open = None;
        self.write(stream, &format!("{text}\n"));
    }

    fn end_open_line(&mut self) {
        if let Some(stream) = self.open.take() {
            self.write(stream, "\n");
        }
    }

    /// A terminal that stopped listening is not worth failing the command for.
    fn write(&mut self, stream: Stream, text: &str) {
        let (on, off) = match (self.color, self.level) {
            (true, Level::Error) => ("\x1b[31m", "\x1b[0m"),
            (true, Level::Warning) => ("\x1b[33m", "\x1b[0m"),
            _ => ("", ""),
        };
        let text = format!("{on}{text}{off}");
        let _ = match stream {
            Stream::Out => self.out.write_all(text.as_bytes()),
            Stream::Err => self.err.write_all(text.as_bytes()),
        };
    }

    fn flush(&mut self, stream: Stream) {
        let _ = match stream {
            Stream::Out => self.out.flush(),
            Stream::Err => self.err.flush(),
        };
    }
}

/// A duration for the user: `48.2s`, or `3m 12s` past a minute.
pub fn took(d: std::time::Duration) -> String {
    // Round to tenths first, so 59.96 s reads `1m 00s`, not `60.0s`.
    let tenths = (d.as_secs_f64() * 10.0).round() as u64;
    match tenths < 600 {
        true => format!("{}.{}s", tenths / 10, tenths % 10),
        false => format!("{}m {:02}s", tenths / 600, tenths / 10 % 60),
    }
}

/// `text` with every control character but the line end shown as `?`, so
/// text from a feed, a spec or an error cannot send escape sequences to the
/// terminal.
pub fn printable(text: String) -> String {
    let shown = |c: char| if c.is_control() && c != '\n' { '?' } else { c };
    text.chars().map(shown).collect()
}

/// The command line as typed, with `--yes` added, as the hint of a command that
/// asked and was told no: `lvpm sync --prefix dest --group docs --yes`. `args`
/// are the process's, program name first; core cannot see them.
pub fn rerun_command(args: impl IntoIterator<Item = String>) -> String {
    let word = |arg: String| {
        // `shell_word` quotes a word that leads with `-`, and a flag needs none.
        let bare = arg.trim_start_matches('-');
        if bare.len() < arg.len() && shell_word(bare) == bare {
            arg
        } else {
            shell_word(&arg)
        }
    };
    let typed = args.into_iter().skip(1).map(word);
    std::iter::once("lvpm".to_string())
        .chain(typed)
        .chain(["--yes".to_string()])
        .collect::<Vec<_>>()
        .join(" ")
}

/// The sink the CLI hands to core: a renderer on the process's own streams.
pub struct CliSink(Mutex<Renderer>);

impl CliSink {
    /// The CLI has one terminal, so it makes one sink and hands it to
    /// everything, through the `OpEnv`.
    pub fn stdio(rerun: String, verbose: bool) -> CliSink {
        // anstream drops the colour codes for a pipe or `NO_COLOR`, and turns
        // them into console calls where the terminal cannot read them.
        CliSink(Mutex::new(
            Renderer::new(Box::new(anstream::stdout()), Box::new(anstream::stderr()))
                .rerun_with(rerun)
                .verbose(verbose)
                .color(true),
        ))
    }
}

impl EventSink for CliSink {
    fn emit(&self, event: Event) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .render(&event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A stream that keeps what was written to it.
    #[derive(Clone, Default)]
    pub(super) struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Capture {
        pub(super) fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    pub(super) fn renderer() -> (Renderer, Capture, Capture) {
        let (out, err) = (Capture::default(), Capture::default());
        let renderer = Renderer::new(Box::new(out.clone()), Box::new(err.clone()));
        (renderer, out, err)
    }

    #[test]
    fn the_rerun_command_is_what_was_typed_with_yes_added() {
        let rerun = |typed: &[&str]| rerun_command(typed.iter().map(|word| word.to_string()));
        assert_eq!(
            rerun(&[r"C:\bin\lvpm.exe", "install", "--prefix", "dest"]),
            "lvpm install --prefix dest --yes"
        );
        // What narrows the sync survives, so the rerun removes no more than the sync would have.
        assert_eq!(
            rerun(&["lvpm", "sync", "--prefix", "dest", "--group", "docs"]),
            "lvpm sync --prefix dest --group docs --yes"
        );
        assert_eq!(
            rerun(&["lvpm", "sync", "--frozen", "--no-dev", "-p", "my dest"]),
            "lvpm sync --frozen --no-dev -p 'my dest' --yes"
        );
        assert_eq!(
            rerun(&["lvpm", "sync", "--prefix=my dest", "-x'y"]),
            "lvpm sync '--prefix=my dest' '-x''y' --yes"
        );
    }

    #[test]
    fn took_rounds_to_tenths_before_it_picks_the_unit() {
        use std::time::Duration;
        let ms = Duration::from_millis;
        assert_eq!(took(ms(0)), "0.0s");
        assert_eq!(took(ms(1_250)), "1.3s");
        assert_eq!(took(ms(59_940)), "59.9s");
        assert_eq!(took(ms(59_960)), "1m 00s");
        assert_eq!(took(ms(192_000)), "3m 12s");
    }

    #[test]
    fn debug_events_show_only_with_verbose() {
        let event = Event::LinkfixFileSkipped {
            path: "a.vi".into(),
            error: "bad".into(),
        };
        let (mut quiet, out, _) = renderer();
        quiet.render(&event);
        assert_eq!(out.text(), "");
        let (loud, out, _) = renderer();
        loud.verbose(true).render(&event);
        assert_eq!(out.text(), "  SKIPPED a.vi: bad\n");
    }

    #[test]
    fn an_error_is_red_when_colour_is_asked() {
        let failed = Event::HookFailed {
            package: "p".into(),
            hook: lvpm_core::events::HookKind::PostInstall,
            error: "x".into(),
        };
        let (coloured, out, err) = renderer();
        coloured.color(true).render(&failed);
        let text = format!("{}{}", out.text(), err.text());
        assert!(
            text.starts_with("[31m") && text.trim_end().ends_with("[0m"),
            "{text:?}"
        );
    }

    #[test]
    fn warnings_and_errors_are_coloured_only_when_asked() {
        let warning = Event::DependencyUnresolved { name: "x".into() };
        let (mut plain, _, err) = renderer();
        plain.render(&warning);
        assert!(!err.text().contains('\x1b'), "{}", err.text());
        let (coloured, _, err) = renderer();
        coloured.color(true).render(&warning);
        let text = err.text();
        assert!(
            text.starts_with("\x1b[33m") && text.ends_with("\x1b[0m"),
            "{text:?}"
        );
        let info = Event::LaunchHint;
        let (coloured, out, err) = renderer();
        coloured.color(true).render(&info);
        assert!(!format!("{}{}", out.text(), err.text()).contains('\x1b'));
    }

    #[test]
    fn printable_shows_control_characters_but_the_line_end_as_a_question_mark() {
        assert_eq!(
            printable("a\u{1b}[31mb\tc\r\nd\u{7}".to_string()),
            "a?[31mb?c?\nd?"
        );
    }

    #[test]
    fn a_phase_starting_draws_nothing_in_the_cli() {
        let (mut renderer, out, err) = renderer();
        renderer.begin(Stream::Out, "+ alpha 2.0 ... ");
        renderer.render(&Event::PhaseStarted {
            phase: lvpm_core::events::Phase::Unpack,
        });
        assert_eq!(out.text(), "+ alpha 2.0 ... ");
        assert_eq!(err.text(), "");
    }

    #[test]
    fn more_of_a_line_extends_the_open_one_and_ends_one_on_another_stream() {
        let (mut renderer, out, err) = renderer();
        renderer.begin(Stream::Out, "+ alpha 2.0 ... ");
        renderer.append(Stream::Out, "[hook ok] ");
        renderer.end(Stream::Out, "1 files");
        assert_eq!(
            out.text(),
            "+ alpha 2.0 ... [hook ok] 1 files
"
        );
        renderer.begin(Stream::Out, "waiting ... ");
        renderer.append(Stream::Err, "note");
        assert_eq!(
            out.text(),
            "+ alpha 2.0 ... [hook ok] 1 files
waiting ... 
"
        );
        assert_eq!(err.text(), "note");
    }

    #[test]
    fn a_begun_line_is_ended_on_its_own_stream() {
        let (mut renderer, out, err) = renderer();
        renderer.begin(Stream::Err, "waiting ... ");
        assert_eq!(err.text(), "waiting ... ");
        renderer.end(Stream::Err, "done");
        assert_eq!(err.text(), "waiting ... done\n");
        assert_eq!(out.text(), "");
    }

    #[test]
    fn other_output_starts_on_a_line_of_its_own() {
        let (mut renderer, _, err) = renderer();
        renderer.begin(Stream::Err, "waiting ... ");
        renderer.line(Stream::Err, "something else");
        assert_eq!(err.text(), "waiting ... \nsomething else\n");
        // The first line is closed: the next begin does not add a second break.
        renderer.line(Stream::Err, "again");
        assert_eq!(err.text(), "waiting ... \nsomething else\nagain\n");
    }

    #[test]
    fn an_end_with_no_line_open_is_a_line_of_its_own() {
        let (mut renderer, _, err) = renderer();
        renderer.end(Stream::Err, "done");
        assert_eq!(err.text(), "done\n");
    }

    #[test]
    fn a_line_open_on_one_stream_is_ended_before_the_other_is_written() {
        let (mut renderer, out, err) = renderer();
        renderer.begin(Stream::Err, "waiting ... ");
        renderer.line(Stream::Out, "result");
        assert_eq!(err.text(), "waiting ... \n");
        assert_eq!(out.text(), "result\n");
    }
}
