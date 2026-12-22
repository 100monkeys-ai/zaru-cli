// Copyright 2026 100monkeys AI, Inc.
// SPDX-License-Identifier: Apache-2.0

use crate::cli::invocation::{Overrides, Request};
use crate::cli::namespace::Namespace;
use crate::compose::tests::futures_lite_block_on;
use crate::failure::Exit;
use crate::session::Record;
use crate::terminal::driver::{
    Guard, Pane as TurnPane, PaneConfirm, PaneSink, Surface, Turnable, question_for_the_shell,
    request_for, run,
};
use crate::terminal::fixtures::{Counting, Held, Recording, Restores, press, typed};
use crate::terminal::open::{Opening, opening_for};
use crate::terminal::source::{Source, Taken};
use crate::terminal::trie::{LOOKING, NOTHING_CACHED, NotesTrie, UNREACHABLE};
use crate::terminal::vocabulary::{Transcript as Pane, Vocabulary};
use crate::tools::port::Question;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use zaru_notes::trie::{CachedEntry, EntryKind as CachedKind};
use zaru_tui::shell::port::{CommandVocabulary, Register, TranscriptSource};
use zaru_tui::shell::{COMPOSER_ROWS, Key, Palette, Shell, Status, Struck};

/// A session with no [ADR-0015] D3 command anywhere, which is what every check
/// in this file that predates them is about — and the accepting sibling for
/// the ones that do not.
///
/// [ADR-0015]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0015-commands-and-extensibility
fn no_commands() -> crate::terminal::driver::Extensions<'static> {
    // A leaked `Admissions` so the borrow outlives the call: a check's own
    // staging is the one place in this workspace where that is cheaper than
    // threading a lifetime through every call site, and the value is a path
    // and nothing else.
    let admissions: &'static crate::commands::Admissions = Box::leak(Box::new(
        crate::commands::Admissions::at("/nonexistent/admissions.jsonl"),
    ));
    crate::terminal::driver::Extensions::none(admissions)
}

const VERSION: &str = "0.0.0";

/// The workspace the checks below attach their sessions to.
const WORKSPACE: &str = "zaru";

/// What the checks below have their shell say to a task, standing in for the
/// refusal `terminal::open` resolves once when it opens a real session.
const CANNOT: &str = "this check's shell resolved no provider";

/// One cached entity in [`WORKSPACE`].
fn entry(path: &str, title: &str, kind: CachedKind) -> CachedEntry {
    CachedEntry::new(WORKSPACE, path, title, kind)
}

/// Type `text` and send nothing, so the line stays in the composer.
///
/// [`typed`] appends `Enter`, which submits the line and replaces the composer
/// — so it can say nothing about what the strip showed while the user typed.
fn keys(text: &str) -> Vec<zaru_tui::shell::Input> {
    text.chars().map(|ch| press(Key::Char(ch))).collect()
}

/// The strip's rows out of a painted frame: what is below the input row.
///
/// The shell paints a status line, then the pane, then a fixed composer area at
/// the foot — so the input is the first of the last `COMPOSER_ROWS` rows and
/// the strip is everything after it. Read out of the buffer and trimmed, with
/// blank rows dropped, so what comes back is the lines a person can read.
fn strip_rows(frame: &[String]) -> Vec<String> {
    let input_row = frame.len() - usize::from(COMPOSER_ROWS);
    frame[input_row + 1..]
        .iter()
        .map(|row| row.trim_end().to_owned())
        .filter(|row| !row.is_empty())
        .collect()
}
const REPORT_AT: &str = "https://github.com/100monkeys-ai/zaru-cli";

fn shell() -> Shell {
    Shell::open(Status::new("bare", "01JQZX8N3K4M5P6R7S8T9V0W1X"))
}

fn pump(keys: Vec<zaru_tui::shell::Input>) -> (Shell, Recording, Exit) {
    pump_over(keys, &NotesTrie::nothing_cached(WORKSPACE))
}

/// The same pump over a script that may contain a paste.
fn pump_staged(struck: Vec<zaru_tui::shell::Struck>) -> (Shell, Recording, Exit) {
    pump_staged_over(struck, &NotesTrie::nothing_cached(WORKSPACE))
}

/// The same pump over a fast tier a check chose.
fn pump_over(keys: Vec<zaru_tui::shell::Input>, trie: &NotesTrie) -> (Shell, Recording, Exit) {
    pump_staged_over(keys.into_iter().map(Into::into).collect(), trie)
}

/// The same pump over any implementation of the composer's port.
///
/// Separate from [`pump_over`] so a check can stage a fast tier whose answer
/// **changes during the pump**, which a `NotesTrie` cannot be made to do from
/// outside without a second thread racing the run.
///
/// It reaches the same `pump_staged_painting` every other helper does — that
/// function took a `&NotesTrie` until 2026-09-14 and takes the port instead,
/// which narrows what it can ask for rather than widening it: `absence` and
/// `matches` are the only two things it ever used.
fn pump_entries(
    keys: Vec<zaru_tui::shell::Input>,
    trie: &dyn zaru_tui::composer::Entries,
) -> (Shell, Recording, Exit) {
    pump_staged_painting(
        keys.into_iter().map(Into::into).collect(),
        trie,
        Palette::Coloured,
    )
}

/// The same pump under a palette a check chose.
///
/// The product's own `Surface::draw` path, which is what makes this different
/// from painting a shell into a `TestBackend` by hand: `Recording` holds its
/// palette exactly as `Crossterm` holds the one `NO_COLOR` gave it, so a check
/// here exercises the seam a session actually goes through.
fn pump_painting(
    keys: Vec<zaru_tui::shell::Input>,
    trie: &NotesTrie,
    palette: Palette,
) -> (Shell, Recording, Exit) {
    pump_staged_painting(keys.into_iter().map(Into::into).collect(), trie, palette)
}

/// The pump every helper above reaches, over what the terminal handed across.
fn pump_staged_over(
    struck: Vec<zaru_tui::shell::Struck>,
    trie: &NotesTrie,
) -> (Shell, Recording, Exit) {
    pump_staged_painting(struck, trie, Palette::Coloured)
}

/// The same, under a palette.
///
/// The palette is a second axis rather than a second pump: every helper above
/// reaches this one function, and the two that have no opinion about colour
/// pass what the product passes when `NO_COLOR` is unset.
///
/// **Each pump owns a home**, removed when it returns. Until 2026-09-27 the
/// runner here had no home to be handed, so every slash command a check typed
/// read the person's own `~/.zaru` — see [`crate::config::Home`].
fn pump_staged_painting(
    struck: Vec<zaru_tui::shell::Struck>,
    trie: &dyn zaru_tui::composer::Entries,
    palette: Palette,
) -> (Shell, Recording, Exit) {
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    pump_in(
        struck,
        trie,
        palette,
        &crate::config::Home::at(scratch.store_root()),
    )
}

/// The same, under a home a check chose, for a check that reads that home
/// on both sides of the pump.
fn pump_in(
    struck: Vec<zaru_tui::shell::Struck>,
    trie: &dyn zaru_tui::composer::Entries,
    palette: Palette,
    home: &crate::config::Home,
) -> (Shell, Recording, Exit) {
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::painting(Arc::clone(&restores), 72, palette);
    let source = Source::staged(struck);
    let pace = Held::default();
    let mut shell = shell();
    let runner = crate::cli::Run {
        version: VERSION,
        report_at: REPORT_AT,
        home,
        variables: &crate::config::Variables::none(),
    };
    shell.composer_mut().set_absence(trie.absence());
    let mut turns = Turnable::Cannot(vec![zaru_tui::shell::port::Line::new(
        zaru_tui::shell::port::Register::Failed,
        CANNOT.to_owned(),
    )]);
    let pumped = futures_lite_block_on(run(
        &mut shell,
        &mut surface,
        &source,
        &pace,
        &runner,
        trie,
        &Vocabulary,
        &crate::terminal::ProjectPaths::under(None),
        &mut turns,
        None,
        &mut no_commands(),
    ))
    .expect("the recording terminal never fails");
    assert_eq!(
        source.contended(),
        0,
        "the source was contended {} time(s), which a single-threaded pump cannot do",
        source.contended()
    );
    let exit = match pumped.outcome {
        crate::terminal::driver::Pumped::Left(exit) => exit,
        crate::terminal::driver::Pumped::Switch { to: id, .. } => {
            panic!("the pump asked to switch to {id} rather than leaving")
        }
    };
    (shell, surface, exit)
}

// ------------------------------------------------- ADR-0008 clause 3, whole

/// A clock that never advances, for a pane whose check is not about quiet.
///
/// `Pane::during` takes a clock because ADR-0028 D5's quiet line is measured
/// against one. A pane whose check is about something else is handed this, so
/// the elapsed quiet is always zero, the line can never be earned, and every
/// check written before that line existed asserts exactly what it asserted.
#[derive(Debug)]
struct Stopped;

impl zaru_core::iteration::Clock for Stopped {
    fn now(&self) -> core::time::Duration {
        core::time::Duration::ZERO
    }
}

/// The one [`Stopped`], so a pane can borrow it without a local per check.
static STOPPED: Stopped = Stopped;

/// A clock the check sets, so every elapsed time is an exact value.
#[derive(Debug, Default)]
struct Ticking(std::sync::Mutex<core::time::Duration>);

impl zaru_core::iteration::Clock for Ticking {
    fn now(&self) -> core::time::Duration {
        *self.0.lock().expect("clock poisoned")
    }
}

/// A model that answers once, so the turn is one exchange and no tool runs.
#[derive(Debug)]
struct OneAnswer(&'static str);

impl zaru_core::tool_call::Model for OneAnswer {
    fn capabilities(&self) -> zaru_core::tool_call::Capabilities {
        zaru_core::tool_call::Capabilities { tool_calling: true }
    }

    async fn respond(
        &self,
        _request: &zaru_core::tool_call::ModelRequest<'_>,
    ) -> Result<zaru_core::tool_call::ModelResponse, zaru_core::iteration::PortFailure> {
        Ok(zaru_core::tool_call::ModelResponse::Text {
            echo: None,
            text: self.0.to_owned(),
            tokens: zaru_core::tool_call::TokenUsage {
                prompt: 7,
                completion: 3,
            },
        })
    }
}

/// A tool surface that offers nothing, because this turn asks for nothing.
#[derive(Debug, Default)]
struct NoTools(Vec<zaru_core::tool_call::ToolDescriptor>);

impl zaru_core::tool_call::ToolExecutor for NoTools {
    fn descriptors(&self) -> &[zaru_core::tool_call::ToolDescriptor] {
        &self.0
    }

    async fn execute(
        &mut self,
        _request: &zaru_core::tool_call::ToolRequest,
    ) -> Result<zaru_core::tool_call::ToolOutcome, zaru_core::iteration::PortFailure> {
        Err(zaru_core::iteration::PortFailure::new(
            "this turn asks for no tool",
        ))
    }
}

/// A context policy that renders the task, holding nothing.
#[derive(Debug, Default)]
struct Plain;

impl zaru_core::iteration::ContextPolicy for Plain {
    async fn assemble(
        &self,
        turn: &zaru_core::iteration::Turn<'_>,
    ) -> Result<zaru_core::iteration::Prompt, zaru_core::iteration::ContextRefusal> {
        let rendered = match turn {
            zaru_core::iteration::Turn::Initial { task } => (*task).to_owned(),
            _ => "not this check's turn".to_owned(),
        };
        Ok(zaru_core::iteration::Prompt::new(
            zaru_core::redaction::Redacted::by(&Nothing, &rendered),
        ))
    }
}

/// A redactor holding nothing, so a check can build a `Redacted`.
#[derive(Debug, Default)]
struct Nothing;

impl zaru_core::redaction::Redactor for Nothing {
    fn redact<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        std::borrow::Cow::Borrowed(text)
    }
}

/// **ADR-0008 clause 3.** One emission, two consumers, on one slice.
///
/// The clause is "The event stream is consumed by both the terminal renderer
/// and the transcript writer, **from one emission**". The transcript writer
/// has been on the loop's slice since a provider client was wired to it, and
/// the arc that put it there said what was missing: "the shell is handed a
/// transcript rather than being a sink on that slice, and putting it there is
/// the arc that owns `zaru-tui`".
///
/// Both are on the slice here and the loop is the emitter, so this is the
/// clause rather than a restatement of it: `run` "constructs each event once
/// and hands the same value to every registered sink in turn". Neither arm
/// travels through the other — the file is read back off the filesystem with
/// `std::fs` and the pane's lines are read off the shell — and both are
/// compared against the events, so an implementation that painted the file
/// rather than the emission could not satisfy it.
/// An inner loop nothing supplies, for the turns these checks drive.
///
/// `zaru-cli` carried one of these in its **product** tree until 2026-09-05,
/// when [ADR-0009] D4's branch got a real implementation and the uninhabited
/// stand-in was deleted with the refusal it stood beside. A check that drives
/// `tool_call::run` over a turn with no validators still has to name a type
/// for the `None`, and an empty enum is the one that cannot be constructed by
/// mistake — which is why it is here, in the test tree, rather than back in
/// the product one.
///
/// [ADR-0009]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0009-project-manifest-and-validators
enum NoInner {}

impl zaru_core::tool_call::InnerLoop for NoInner {
    /// Unreachable: there is no value of `Self` to have called it on.
    async fn iterate(
        &self,
        _task: &str,
    ) -> Result<zaru_core::iteration::Outcome, zaru_core::iteration::PortFailure> {
        match *self {}
    }
}

#[test]
fn one_emission_reaches_the_transcript_and_the_pane() {
    use zaru_core::tool_call::{Ports, Start, ToolCalling};

    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let path = scratch.store_root().join("transcript.jsonl");
    std::fs::create_dir_all(path.parent().expect("the path has a parent"))
        .expect("the scratch root is writable");

    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut written = crate::compose::Records::appending_to(&path).expect("the transcript opens");

    let model = OneAnswer("the rehearsal number is 4173");
    let mut tools = NoTools::default();
    let policy = Plain;
    let clock = Ticking::default();
    let witness = ToolCalling::required(&model, "a-model").expect("the model calls tools");

    let outcome = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let mut painted = PaneSink::over(&pane);
        let mut sinks: [&mut dyn zaru_core::tool_call::EventSink; 2] = [&mut written, &mut painted];
        let ran = futures_lite_block_on(zaru_core::tool_call::run(
            3,
            Start::Task("say the number"),
            zaru_core::tool_call::ToolCallCeiling::unlimited(),
            witness,
            Ports {
                model: &model,
                tools: &mut tools,
                context: &policy,
                clock: &clock,
                redactor: &Nothing,
            },
            Option::<&NoInner>::None,
            &mut sinks,
        ));
        assert_eq!(
            painted.contended(),
            0,
            "the pane's lock was contended, which a single-threaded turn cannot do; the sink \
             dropped {} event(s)",
            painted.contended()
        );
        ran
    };
    outcome.expect("the staged turn answers");

    // The file, read back with `std::fs` rather than through the sink.
    let bytes = std::fs::read_to_string(&path).expect("the transcript is there");
    let recorded: Vec<zaru_core::tool_call::Event> = bytes
        .lines()
        .map(|line| match serde_json::from_str::<Record>(line) {
            Ok(Record::TurnLoop(event)) => event,
            other => panic!("a line is not one of the outer loop's events: {other:?}"),
        })
        .collect();
    assert!(
        !recorded.is_empty(),
        "the turn wrote no event at all, so this check compared two empty lists"
    );
    // The conversation's own messages are on the file and paint nothing: what
    // the model was sent is the next turn's, and a person sees a call through
    // the lines the other events give. Asserted rather than filtered in
    // silence, so a turn that recorded no message would redden here.
    let messages = recorded
        .iter()
        .filter(|event| matches!(event, zaru_core::tool_call::Event::Message(_)))
        .count();
    assert_eq!(
        messages, 2,
        "the turn's two messages, the task and the answer, are not both on the file"
    );
    let recorded: Vec<zaru_core::tool_call::Event> = recorded
        .into_iter()
        .filter(|event| !matches!(event, zaru_core::tool_call::Event::Message(_)))
        .collect();

    // The pane, read off the shell.
    let painted: Vec<String> = shell
        .pane_lines()
        .into_iter()
        .map(|line| line.text)
        .collect();
    assert_eq!(
        painted.len(),
        recorded.len(),
        "the file holds {} event(s) and the pane holds {} line(s), so the two consumers did not \
         see one emission:\n  file: {recorded:?}\n  pane: {painted:?}",
        recorded.len(),
        painted.len()
    );
    for (event, line) in recorded.iter().zip(painted.iter()) {
        assert_eq!(
            line,
            &crate::terminal::vocabulary::turn_line(event)
                .expect("every event here paints a line")
                .text,
            "the pane's line is not this event's line: {event:?}"
        );
    }
    // The first record is the turn this caller named, which is what makes the
    // turn number the caller's rather than one the loop restarts.
    assert!(
        matches!(
            recorded.first(),
            Some(zaru_core::tool_call::Event::TurnStarted { n: 3, .. })
        ),
        "the loop did not start the turn the caller numbered: {:?}",
        recorded.first()
    );
}

// -------------------------------------------- ADR-0011 D3, answered in a pane

/// The question is answered in the pane, and only `y` is a yes.
///
/// The accepting arm and the declining arms are in one check so that an
/// implementation answering the same way to everything fails whichever way it
/// answers. The declining set is `Shell::key`'s own — `n`, `Esc` and `Enter`,
/// the last being the default the prompt renders as `N`.
#[test]
fn a_question_is_answered_in_the_pane_and_only_y_is_a_yes() {
    use crate::tools::port::{Answer, Confirm as _};

    for (key, expected) in [
        (Key::Char('y'), Answer::Once),
        (Key::Char('Y'), Answer::Once),
        // D3's third answer, since 2026-09-14: allow this exact line for the
        // rest of the session. It is a *third* value rather than a second
        // yes, so a check that read a `bool` could not tell it from `y`.
        (Key::Char('a'), Answer::ForThisSession),
        (Key::Char('A'), Answer::ForThisSession),
        (Key::Char('n'), Answer::No),
        (Key::Char('N'), Answer::No),
        (Key::Esc, Answer::No),
        (Key::Enter, Answer::No),
    ] {
        let mut shell = shell();
        let restores: Restores = Arc::new(AtomicUsize::new(0));
        // A key the shell ignores first, so the loop is asserted to keep
        // asking rather than to answer whatever it read.
        let mut surface = Recording::of(restores);
        let source = Source::scripted(vec![press(Key::Char('q')), press(key)]);
        let pace = Held::default();
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let confirm = PaneConfirm::over(&pane, &source, &pace);

        let answered = confirm
            .confirm(&Question {
                statement: "run `rm -rf build` in /home/someone/project".to_owned(),
                detail: Vec::new(),
                prominent: true,
                answers: crate::tools::prompt::Answers::ToolCall,
                about: None,
            })
            .expect("the pane answered");
        assert_eq!(
            answered, expected,
            "{key:?} was read as {answered:?} rather than {expected:?}"
        );
    }
}

/// A terminal that stops answering is a failure, never a `no`.
///
/// `crate::tools::prompt`'s own rule, stated for this surface: answering
/// `false` would put "the user declined" in the transcript of a question
/// nobody saw. **Its accepting sibling is the check above**, which answers.
#[test]
fn a_pane_that_runs_out_of_keys_refuses_rather_than_declining() {
    use crate::tools::port::Confirm as _;

    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(restores);
    let source = Source::scripted(Vec::new());
    let pace = Held::default();
    let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
    let confirm = PaneConfirm::over(&pane, &source, &pace);

    let outcome = confirm.confirm(&Question {
        statement: "write build/out.txt".to_owned(),
        detail: Vec::new(),
        prominent: false,
        answers: crate::tools::prompt::Answers::ToolCall,
        about: None,
    });
    let failure = outcome.expect_err("a pane with no answer must not answer");
    assert!(
        failure.to_string().contains("stopped answering"),
        "the failure does not say what happened: {failure}"
    );
}

/// The question the pane paints is the statement it was handed, and the pane
/// is what the user is looking at while it stands.
#[test]
fn the_question_reaches_the_painted_frame_before_a_key_is_read() {
    use crate::tools::port::Confirm as _;

    const STATEMENT: &str = "run `rm -rf build` in /home/someone/project";
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(restores);
    let source = Source::scripted(vec![press(Key::Char('y'))]);
    let pace = Held::default();
    {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let confirm = PaneConfirm::over(&pane, &source, &pace);
        confirm
            .confirm(&Question {
                statement: STATEMENT.to_owned(),
                detail: Vec::new(),
                prominent: true,
                answers: crate::tools::prompt::Answers::ToolCall,
                about: None,
            })
            .expect("the pane answered");
    }

    let first = surface
        .frames
        .first()
        .expect("no frame was painted")
        .clone();
    let rows: String = first.join("\n");
    // The statement crosses unchanged, which is ADR-0011 D3's own rule; the
    // frame is 72 columns wide, so the assertion is on the part that fits.
    assert!(
        rows.contains("run `rm -rf build`"),
        "the question was not painted before the answer was read:\n{rows}"
    );
    assert!(
        rows.contains(zaru_tui::shell::render::PROMINENT),
        "ADR-0011 D6's prominence did not reach the frame:\n{rows}"
    );
}

// ------------------------------------------- the terminal is always given back

/// A restore written at the end of a loop is a restore that happens on the
/// paths the author thought of. This one is a `Drop`.
#[test]
fn the_terminal_is_restored_on_an_ordinary_exit() {
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    {
        let _guard = Guard::new(Counting(Arc::clone(&restores)));
        assert_eq!(
            restores.load(Ordering::SeqCst),
            0,
            "the guard restored before it was dropped"
        );
    }
    assert_eq!(
        restores.load(Ordering::SeqCst),
        1,
        "the terminal was not given back when the guard went out of scope"
    );
}

/// The path that matters. A panic that left the terminal in raw mode would
/// make ADR-0016 D3's defect report unreadable at the moment the user most
/// needs to read it, because the report is written to a terminal that is no
/// longer echoing or wrapping.
#[test]
fn the_terminal_is_restored_when_the_shell_panics() {
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&restores);

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _guard = Guard::new(Counting(counted));
        panic!("a defect inside the pump");
    }));
    std::panic::set_hook(previous);

    assert!(
        unwound.is_err(),
        "the panic did not happen, so this check asserted nothing"
    );
    assert_eq!(
        restores.load(Ordering::SeqCst),
        1,
        "the terminal was not given back when the shell panicked"
    );
}

/// Restoring by hand and then dropping hands the terminal back once, not
/// twice. A second restore would leave the alternate screen a second time,
/// which on a real terminal scrolls the user's own scrollback away.
#[test]
fn the_terminal_is_restored_exactly_once_when_it_is_also_restored_by_hand() {
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    {
        let mut guard = Guard::new(Counting(Arc::clone(&restores)));
        guard.restore_now();
        assert_eq!(restores.load(Ordering::SeqCst), 1);
        guard.restore_now();
    }
    assert_eq!(
        restores.load(Ordering::SeqCst),
        1,
        "the terminal was handed back more than once"
    );
}

// ----------------------------------------------- ADR-0015 D2, one vocabulary

/// The adapter answers from this crate's own closed enum and holds no list.
///
/// Walked from `Namespace::ALL` on both sides, so this cannot pass by two
/// lists agreeing: one of the two arms is the enum itself.
#[test]
fn the_vocabulary_is_adr_0015_d2s_own_closed_set() {
    let rows = Vocabulary.namespaces();
    assert_eq!(
        rows.len(),
        Namespace::ALL.len(),
        "the shell sees a different number of namespaces than ADR-0015 D2's table carries"
    );
    for (row, namespace) in rows.iter().zip(Namespace::ALL) {
        assert_eq!(row.slash, namespace.slash());
        assert_eq!(row.governs, namespace.governs());
        assert_eq!(row.built, namespace.is_built());
        assert_eq!(row.verbs, namespace.slash_verbs());
    }
}

/// ADR-0010 D4's in-session spellings, which the subcommand surface cannot
/// carry because outside a session they are flags.
#[test]
fn the_in_session_verbs_of_session_are_adr_0010_d4s_four() {
    assert_eq!(
        Namespace::Session.slash_verbs(),
        &["resume", "continue", "list", "rm"]
    );
    assert_eq!(
        Namespace::Session.verbs(),
        &["list", "rm"],
        "the out-of-session verbs changed, and `--resume` and `--continue` are flags there"
    );
}

/// `approve` asks on standard input, which a session has taken, so a session
/// offers `/validators list` alone; the question itself is put on the pane
/// before the first turn that would run a validator.
#[test]
fn the_in_session_verbs_of_validators_leave_out_approve() {
    assert_eq!(Namespace::Validators.slash_verbs(), &["list"]);
    assert_eq!(Namespace::Validators.verbs(), &["approve", "list"]);
}

/// The accepting sibling: only `/session` and `/validators` differ, and every
/// other namespace answers identically on both surfaces rather than by a
/// second list.
#[test]
fn every_namespace_but_session_and_validators_answers_identically_on_both_surfaces() {
    for namespace in Namespace::ALL {
        if matches!(namespace, Namespace::Session | Namespace::Validators) {
            continue;
        }
        assert_eq!(
            namespace.slash_verbs(),
            namespace.verbs(),
            "{namespace} answers two different verb lists for one operation"
        );
    }
}

/// ADR-0014 D5's nearest match is the one implementation, reached from both
/// surfaces.
#[test]
fn the_nearest_match_is_the_one_the_out_of_session_parser_uses() {
    // Two different answers, so an implementation that always returned one
    // namespace cannot pass. The `-> /session` arm alone was satisfied by
    // returning the nearest to *anything*, which a red-watch found.
    assert_eq!(Vocabulary.nearest("sessoin"), Some("/session"));
    assert_eq!(Vocabulary.nearest("modles"), Some("/models"));
    assert_eq!(
        Vocabulary.nearest_verb("/session", "resmue"),
        Some("resume")
    );
    assert_eq!(
        Vocabulary.nearest_verb("/runtime", "anything"),
        None,
        "a namespace that takes no verb offered one anyway"
    );
}

/// Every namespace this build implements reaches a request from the slash
/// side, and the ones that do not are exactly the two ADR-0010 D4 leaves
/// unanswered.
///
/// # This check exists because a rebase found the hole it closes
///
/// `dispatch`'s fall-through is a wildcard, and an eleventh **built**
/// namespace added without an arm there is reported to the user as
/// unavailable rather than failing to compile. That happened: `/providers`
/// arrived on `main` while this arc was in flight, `cli::namespace`'s own
/// exhaustive matches caught it one layer up, and nothing would have caught it
/// here. So the vocabulary is walked rather than listed.
///
/// The two exceptions are named rather than skipped. `/session resume` and
/// `/session continue` from **inside** a session are an operation no record
/// describes — what resuming does to the session you are already in is not
/// stated anywhere — so they are refused rather than answered, which is a
/// decision and belongs in a check.
#[test]
fn every_built_namespace_reaches_a_request_from_the_slash_side() {
    let mut unreachable: Vec<(&str, Option<&str>)> = Vec::new();
    for namespace in Vocabulary.namespaces() {
        if !namespace.built {
            continue;
        }
        let verbs: Vec<Option<&'static str>> = if namespace.verbs.is_empty() {
            vec![None]
        } else {
            namespace.verbs.iter().copied().map(Some).collect()
        };
        let mut any = false;
        for verb in verbs {
            // A command whose argument is required needs a plausible one, or
            // this check would report "unavailable" for a command that is
            // reachable and was simply asked wrongly. The words are the
            // check's own literals rather than anything the product produced.
            let words: Vec<String> = match (namespace.slash, verb) {
                ("/config", Some("explain")) => vec!["runtime.tier".to_owned()],
                ("/session", Some("rm")) => vec!["01JQZX8N3K4M5P6R7S8T9V0W1X".to_owned()],
                // ADR-0007 D7's `use` takes the alias whose role is to move.
                ("/notes", Some("use")) => vec!["work".to_owned()],
                _ => Vec::new(),
            };
            let named = request_for(&zaru_tui::shell::Command {
                slash: namespace.slash,
                verb,
                words,
            });
            if named.is_none() {
                unreachable.push((namespace.slash, verb));
            } else {
                any = true;
            }
        }
        assert!(
            any,
            "`{}` is built and no verb of it reaches a request, so a user inside a session is \
             told it is unavailable while `zaru {}` runs",
            namespace.slash,
            namespace.slash.trim_start_matches('/')
        );
    }

    assert_eq!(
        unreachable,
        vec![("/session", Some("resume")), ("/session", Some("continue"))],
        "the set of slash spellings that reach no request is not the two ADR-0010 D4 leaves \
         unanswered"
    );
}

/// ADR-0015 D2's shadowing rule, read against the table it is about.
///
/// # This exists because the two checks that looked like it do not read D2's
/// table
///
/// `zaru-tui`'s `the_shells_own_leave_word_shadows_no_namespace` and
/// `every_namespace_the_vocabulary_carries_is_read_as_itself` each say, in
/// their own documentation, that they are asserted "against whatever the
/// vocabulary carries rather than against a list written here, so an eleventh
/// namespace spelled `/exit` is caught by this check rather than by somebody
/// remembering". That is true of the vocabulary they are handed and false of
/// D2's table: both walk `StagedVocabulary`, a hand-written array in
/// `zaru-tui`'s own fixtures, and `zaru-tui` cannot read `Namespace::ALL`
/// because the dependency runs the other way. So a namespace added here
/// reaches neither, and somebody does have to remember. Their documentation
/// is corrected in the same commit as this check; the property they were
/// written for lives here, where the real table is.
#[test]
fn the_shells_leave_word_shadows_no_namespace_in_the_real_table() {
    let taken: Vec<&'static str> = Namespace::ALL.iter().map(|n| n.slash()).collect();
    // Liveness: a walk that produced nothing would satisfy the assertion
    // below without asserting anything, which is the shape this workspace
    // keeps replacing.
    assert!(
        taken.contains(&Namespace::Runtime.slash()),
        "this walk read {} spelling(s) and none of them is `/runtime`, so it read nothing that \
         could shadow anything",
        taken.len()
    );
    assert!(
        !taken.contains(&zaru_tui::shell::command::LEAVE),
        "the shell's leave word `{}` shadows one of ADR-0015 D2's namespaces: {taken:?}",
        zaru_tui::shell::command::LEAVE
    );
}

// --------------------------------------- ADR-0015 D2, one operation, two ways

/// The clause this arc exists for. A slash command runs the **same function**
/// its subcommand spelling runs, so the two spellings cannot come to disagree.
#[test]
fn a_slash_command_produces_what_its_subcommand_spelling_produces() {
    // **One home and one environment for both spellings, and both are this
    // check's.** Both read `~/.zaru` until 2026-09-27, so the comparison
    // passed on any machine whose own configuration agreed with itself --
    // which is every machine -- and both folded layer 4 from the process's
    // own `ZARU_*` variables until later the same day, so an undeclared one
    // in the developer's shell refused both alike and the check found no
    // output to compare. The library's re-run guard,
    // `no_check_in_this_crate_reads_a_home_or_an_environment_it_was_not_handed`,
    // is what found each.
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let runner = crate::cli::Run {
        version: VERSION,
        report_at: REPORT_AT,
        home: &home,
        variables: &crate::config::Variables::none(),
    };
    let outside = runner.execute(&crate::cli::invocation::CommandLine {
        request: Request::Runtime,
        overrides: Overrides::default(),
    });

    let (shell, _, _) = pump_in(
        typed("/runtime").into_iter().map(Into::into).collect(),
        &NotesTrie::nothing_cached(WORKSPACE),
        Palette::Coloured,
        &home,
    );
    let inside: Vec<String> = shell
        .pane_lines()
        .into_iter()
        .map(|line| line.text)
        .collect();

    for line in &outside.lines {
        assert!(
            inside.contains(line),
            "`/runtime` did not produce the line `zaru runtime` produces: {line:?} is absent \
             from {inside:?}"
        );
    }
    assert!(
        !outside.lines.is_empty(),
        "the out-of-session command produced nothing, so this check compared two empty lists"
    );
}

/// ADR-0015 D2's `/help` row: the in-session spelling paints exactly what
/// `--help` prints, and refuses nothing.
///
/// # Why it compares against the printed lines rather than a sample of them
///
/// The row's whole content is that the two spellings are one table. A check
/// that asserted `/help` paints *some* help would pass against a second,
/// shorter help text written beside the first, which is the drift D2's
/// one-table rule exists to prevent — and which was measured to be tempting,
/// because the printed table needs 37 rows at 100 columns against a pane of
/// 22 and the pane shows the tail. So every line
/// [`crate::cli::help::lines`] produces must be a line the pane was given, and
/// the count is asserted too so a renderer that painted nothing cannot pass.
#[test]
fn adr_0015_d2s_help_row_paints_what_help_prints_and_refuses_nothing() {
    let (shell, _, _) = pump(typed("/help"));
    let given = shell.pane_lines();
    let painted: Vec<String> = given.iter().map(|line| line.text.clone()).collect();
    let printed = crate::cli::help::lines(VERSION);
    assert!(
        !printed.is_empty(),
        "the help produced no lines, so this check compared two empty lists"
    );
    for line in &printed {
        assert!(
            painted.contains(line),
            "`/help` did not paint the line `--help` prints: {line:?} is absent from {painted:?}"
        );
    }
    // **The register rather than a substring.** This arm read
    // `line.contains("there is no")` when it was written, and it fired on the
    // green tree against the `init` row's own summary — "write a project
    // manifest into this directory, once, **if there is none**". A refusal is
    // a register, not a phrase, so that is what is read.
    let refused: Vec<&String> = given
        .iter()
        .filter(|line| line.register == zaru_tui::shell::Register::Failed)
        .map(|line| &line.text)
        .collect();
    assert!(
        refused.is_empty(),
        "`/help` painted a refusal rather than answering: {refused:?}"
    );
}

/// The four namespaces D2 names and this build does not implement are refused
/// in the pane saying so, and the session stays open.
#[test]
fn an_unbuilt_namespace_is_refused_in_the_pane_and_the_shell_stays_open() {
    let mut keys = typed("/stack install");
    keys.extend(typed("/exit"));
    let (shell, _, exit) = pump(keys);

    let said: String = shell
        .pane_lines()
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        said.contains("does not implement it yet"),
        "the pane does not carry the refusal: {said}"
    );
    assert_eq!(exit.code(), 0, "the shell did not exit 0 on the leave word");
}

/// A task is answered in the pane, the shell stays open, and **nothing on this
/// machine gains a session**.
///
/// The second half is the one that matters and it is why this check counts
/// sessions rather than only reading the pane. Until 2026-09-05 the pane's
/// task arm executed a `Request::Task` through a real `cli::Run`, and after
/// the arc that made that request run a turn, this check drove a path that
/// would mint a session, ask a model an empty prompt and read the user's own
/// standard input — under the developer's real `HOME`, because nothing here
/// can set one. It stayed green only because the machine running it had no
/// provider key.
///
/// So the count is taken through the product's own store, before and after,
/// and an unreadable store on either side is the same answer on both. The
/// staging is asserted too, so a pump that did nothing could not satisfy it.
///
/// **The store counted is the pump's own home, since 2026-09-27**, and until
/// then it was the developer's real `~/.zaru` — read on purpose, because
/// that was where an in-process mint would have landed. It is not any more:
/// the runner takes its home from its caller, so the home a mint would reach
/// is the one handed to it, and that is the one counted.
#[test]
fn a_task_is_answered_in_the_pane_and_mints_no_session() {
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let before = sessions_under(&home);

    let mut keys = typed("rename the widget");
    keys.extend(typed("/exit"));
    let (shell, surface, exit) = pump_in(
        keys.into_iter().map(Into::into).collect(),
        &NotesTrie::nothing_cached(WORKSPACE),
        Palette::Coloured,
        &home,
    );

    let said: String = shell
        .pane_lines()
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        said.contains(CANNOT),
        "the pane does not carry the notice a task gets; it said {said:?}"
    );
    assert_eq!(exit.code(), 0);
    assert!(
        surface.frames.len() > 2,
        "the shell closed rather than staying open: only {} frames were painted",
        surface.frames.len()
    );

    let after = sessions_under(&home);
    assert_eq!(
        before, after,
        "typing a task at the prompt changed what sessions exist on this machine: \
         {before:?} before, {after:?} after"
    );
}

/// The typed line is echoed above whatever the turn produces.
///
/// The survey's row 5: on Enter the typed text "vanishes from the composer and
/// **is never rendered anywhere**", so "a person scrolling a long session
/// cannot tell which answer belongs to which question". This is that line.
///
/// # Why this drives the arm with no provider, and why that is not a weaker case
///
/// `run_a_turn` needs a real `GeminiClient` and no offline check can reach it,
/// which is the lesson `Pane`'s `Drop` records in this same file: a line placed
/// there had a mutation deleting it redden **nothing**, and "a property whose
/// only guarantee is that somebody remembered to write one line is the shape
/// this workspace keeps replacing". So the echo is in `run`'s task arm, which
/// this pump reaches, and which covers `Turnable::Cannot` as well — a person
/// typing into a session that resolved no provider sees their own line above
/// the refusal rather than a refusal floating over nothing.
///
/// # What discriminates
///
/// **The order**, not the presence. The echo has to be *above* what the turn
/// said, because a line under its own answer is the confusion row 5 is about;
/// so the two are found by offset. And the wording is `vocabulary::spoken`'s,
/// the same function `--resume` replays a `Record::Conversation` through, so
/// this asserts the same string the file will render to.
///
/// **The mutant:** deleting the `shell.notice` in `run`'s `Action::Task` arm,
/// which is what every build before 2026-09-06 did.
///
/// **The accepting sibling** is the second half: a slash command is not a task
/// and is echoed by nobody, so this cannot pass against a shell that prints a
/// `user:` line for every input it receives.
#[test]
fn the_typed_line_is_echoed_above_what_the_turn_said() {
    use crate::session::Voice;

    let task = "rename the widget";
    let mut keys = typed(task);
    keys.extend(typed("/exit"));
    let (shell, _surface, _exit) = pump(keys);

    let said: String = shell
        .pane_lines()
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n");

    let echo = format!("{}: {task}", Voice::User.spoken_as());
    let at = said.find(&echo).unwrap_or_else(|| {
        panic!("the typed line was never rendered anywhere, which is the survey's row 5: {said:?}")
    });
    let answered = said
        .find(CANNOT)
        .expect("the staging's own refusal must be on the pane, or nothing here is ordered");
    assert!(
        at < answered,
        "the typed line is echoed below what the turn said, so a reader still cannot tell \
         which answer belongs to which question: {said:?}"
    );

    // The accepting sibling: a slash command is not a task and nobody echoes
    // it, so this check cannot pass against a shell that prints a `user:` line
    // for every input.
    let (only_commands, _, _) = pump(typed("/exit"));
    let commanded: String = only_commands
        .pane_lines()
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !commanded.contains(&format!("{}: ", Voice::User.spoken_as())),
        "a session in which nothing was asked painted a user line anyway: {commanded:?}"
    );
}

/// Every session id under `home`'s session root, or `None` when the root
/// cannot be read at all.
///
/// `None` on both sides of a pump is the same answer as an equal list: a home
/// with no `sessions/` is one where a session could only have been created by
/// making the directory, which is exactly what is being asserted did not
/// happen.
fn sessions_under(home: &crate::config::Home) -> Option<Vec<crate::session::SessionId>> {
    crate::session::SessionStore::root_in(home)
        .ok()
        .map(crate::session::SessionStore::reading)
        .and_then(|store| store.ids().ok())
}

// ------------------------------------------- ADR-0008 D1's outer loop, rendered

/// Every one of the outer loop's events, in the order a turn emits them.
///
/// Built once and walked by the two checks below, so neither carries a list of
/// its own and a seventh event has to be given a register here rather than
/// falling into whatever the last arm was.
fn every_turn_event() -> Vec<zaru_core::tool_call::Event> {
    use core::time::Duration;
    use zaru_core::tool_call::{Event, TurnEnding};

    let took = Duration::from_millis(1_250);
    let mut events = vec![
        Event::TurnStarted { n: 2, of: Some(8) },
        Event::ModelResponded {
            round: 1,
            tokens: 451,
            calls: 1,
            elapsed: took,
        },
        Event::ToolRequested {
            round: 1,
            call: 1,
            name: "fs.read".to_owned(),
        },
        Event::ToolPermissionDecided {
            round: 1,
            call: 1,
            statement: "read notes.txt in /home/someone/project".to_owned(),
            permitted: true,
        },
        Event::ToolCompleted {
            round: 1,
            call: 1,
            name: "fs.read".to_owned(),
            failed: false,
            content_bytes: 42,
            elapsed: took,
        },
        Event::ToolRefused {
            round: 1,
            call: 2,
            name: "cmd.run".to_owned(),
            because: "the user declined".to_owned(),
            elapsed: took,
        },
    ];
    for ending in [
        TurnEnding::Answered,
        TurnEnding::Stopped,
        TurnEnding::CeilingReached,
        TurnEnding::Iterated {
            iterations: 3,
            succeeded: true,
        },
        TurnEnding::Iterated {
            iterations: 3,
            succeeded: false,
        },
    ] {
        events.push(Event::TurnEnded {
            n: 2,
            ending,
            rounds: 1,
            elapsed: took,
        });
    }
    events
}

/// The pane's line for a turn event, through the path a resumed session uses.
fn painted_turn_line(event: &zaru_core::tool_call::Event) -> zaru_tui::shell::port::Line {
    let pane = Pane::of(&[Record::TurnLoop(event.clone())]);
    let mut lines = pane.lines();
    assert_eq!(lines.len(), 1, "one record did not produce one line");
    lines.remove(0)
}

/// The outer loop's events are sentences in this shell's own registers, and
/// **not** a `Debug` dump in the narration one.
///
/// Until 2026-09-05 the arm was `Line::new(Register::Plain, format!("{event:?}"))`,
/// so every event rendered as its Rust shape and three registers this shell
/// defines were unreachable from a real turn. That was already what a person
/// saw: `zaru --resume <id>` at a terminal over a session `zaru "<task>"`
/// created painted whole turns that way.
///
/// The second arm is what discriminates. A rendering that carried the variant's
/// own identifier is a `Debug` of it whatever else it also says, and no
/// sentence composed for a reader has a reason to contain one.
#[test]
fn every_turn_event_renders_in_a_register_this_shell_defines_and_never_as_debug() {
    use zaru_tui::shell::port::Register;

    let expected = [
        Register::Plain,
        Register::Plain,
        Register::Call,
        Register::Call,
        Register::Call,
        // ADR-0011 D6 gives the harness no veto and the user's "no" is an
        // answer, so a refused call is announced -- never `Failed`.
        Register::Announced,
        Register::Succeeded,
        Register::Failed,
        // ADR-0008 D5: exhaustion is neither.
        Register::Exhausted,
        Register::Succeeded,
        Register::Exhausted,
    ];
    let events = every_turn_event();
    assert_eq!(
        events.len(),
        expected.len(),
        "the event list and the register list are different lengths, so this \
         check would have compared a prefix"
    );

    let identifiers = [
        "TurnStarted",
        "ModelResponded",
        "ToolRequested",
        "ToolPermissionDecided",
        "ToolCompleted",
        "ToolRefused",
        "TurnEnded",
        "TurnEnding",
    ];
    for (event, want) in events.iter().zip(expected) {
        let line = painted_turn_line(event);
        assert_eq!(
            line.register, want,
            "{event:?} rendered in {:?} rather than {want:?}",
            line.register
        );
        for identifier in identifiers {
            assert!(
                !line.text.contains(identifier),
                "the line for {event:?} carries the Rust identifier {identifier:?}, so it \
                 is a `Debug` of the event rather than a sentence: {:?}",
                line.text
            );
        }
        assert!(
            !line.text.trim().is_empty(),
            "{event:?} rendered as nothing at all"
        );
    }
}

/// A refused call and a failed turn are different registers, and each carries
/// the words its own event holds.
///
/// Two arms in opposite directions. A rendering that put everything in the
/// error register would satisfy the second and fail the first; one that put
/// everything in a decision register would do the reverse.
#[test]
fn a_refused_call_is_announced_and_a_stopped_turn_is_failed() {
    use zaru_tui::shell::port::Register;

    let events = every_turn_event();
    let refused = painted_turn_line(
        events
            .iter()
            .find(|event| matches!(event, zaru_core::tool_call::Event::ToolRefused { .. }))
            .expect("the staged events carry a refusal"),
    );
    assert_eq!(
        refused.register,
        Register::Announced,
        "a declined prompt was rendered in {:?}; ADR-0011 D6 makes it a decision \
         and its own event says a consumer renders it \"never in the error one\"",
        refused.register
    );
    assert!(
        refused.text.contains("the user declined"),
        "the refusal does not carry the refusing surface's own words: {:?}",
        refused.text
    );

    let stopped = painted_turn_line(
        events
            .iter()
            .find(|event| {
                matches!(
                    event,
                    zaru_core::tool_call::Event::TurnEnded {
                        ending: zaru_core::tool_call::TurnEnding::Stopped,
                        ..
                    }
                )
            })
            .expect("the staged events carry a stopped turn"),
    );
    assert_eq!(
        stopped.register,
        Register::Failed,
        "a turn that stopped without answering was rendered in {:?}",
        stopped.register
    );
    assert_ne!(
        refused.register, stopped.register,
        "a declined prompt and a failed turn render identically, so a reader \
         cannot tell an answer they gave from a failure they did not"
    );
}

// ------------------------------------------- ADR-0008 D3's eight events, rendered

/// Every one of the inner loop's events, in the order a run emits them.
///
/// Built once and walked by the check below, so it carries no list of its own
/// and a ninth event has to be given a sentence here rather than falling into
/// whatever the last arm was. Both `ExhaustionReason` variants and all three
/// `ValidatorOutcome`s appear, because each is a separate arm of the rendering
/// and a fixture carrying one of the three would leave two unexercised.
fn every_loop_event() -> Vec<zaru_core::iteration::Event> {
    use core::time::Duration;
    use zaru_core::iteration::{Event, ExhaustionReason, ValidatorOutcome};

    let took = Duration::from_millis(1_250);
    let mut events = vec![
        Event::IterationStarted { n: 2, of: 5 },
        Event::CandidateGenerated {
            tokens: 451,
            elapsed: took,
        },
        Event::ExecutionCompleted {
            exit_code: 1,
            stdout_bytes: 42,
            stderr_bytes: 7,
            elapsed: took,
        },
    ];
    for outcome in [
        ValidatorOutcome::Passed,
        ValidatorOutcome::Failed,
        ValidatorOutcome::Skipped,
    ] {
        events.push(Event::ValidatorEvaluated {
            name: "tests".to_owned(),
            outcome,
            detail: "2 of 3 assertions held".to_owned(),
        });
    }
    events.push(Event::IterationFailed {
        n: 2,
        reason: "the third assertion did not hold".to_owned(),
        elapsed: took,
    });
    events.push(Event::RefinementConstructed {
        n: 2,
        failure_excerpt: "the third assertion did not hold".to_owned(),
    });
    events.push(Event::LoopSucceeded {
        iterations: 3,
        elapsed: took,
        total_elapsed: took,
    });
    for reason in [
        ExhaustionReason::CeilingReached,
        ExhaustionReason::ContextWindowExceeded {
            needed: 9_000,
            window: 8_000,
        },
    ] {
        events.push(Event::LoopExhausted {
            iterations: 3,
            reason,
            last_failure: Some("the third assertion did not hold".to_owned()),
        });
    }
    events
}

/// The pane's line for a loop event, through the path a resumed session uses.
fn painted_loop_line(event: &zaru_core::iteration::Event) -> zaru_tui::shell::port::Line {
    let pane = Pane::of(&[Record::Loop(event.clone())]);
    let mut lines = pane.lines();
    assert_eq!(lines.len(), 1, "one record did not produce one line");
    lines.remove(0)
}

/// The inner loop's events are sentences, and **not** a `Debug` dump of the
/// two enums they carry.
///
/// The sibling of
/// [`every_turn_event_renders_in_a_register_this_shell_defines_and_never_as_debug`],
/// for the loop whose events [ADR-0008] D3 actually enumerates. That check
/// found the outer loop rendering as its Rust shape; this one holds the two
/// places the inner loop still did on 2026-09-05 — `ValidatorEvaluated`'s
/// outcome, rendered `{outcome:?}`, and `LoopExhausted`'s reason, rendered
/// `{reason:?}` and so printing `ContextWindowExceeded { needed: 9000, window:
/// 8000 }` at a reader.
///
/// The second is the load-bearing one. ADR-0008 D3's own words for why that
/// variant carries its two numbers are that "D7 asks for a *clear* reason and
/// a reader cannot act on 'the window was exceeded' without knowing by how
/// much" — and a struct dump is not a clear reason, it is the numbers with the
/// field names of the type that holds them.
///
/// The identifier list is what discriminates. A rendering that carried a
/// variant's own identifier is a `Debug` of it whatever else it also says, and
/// no sentence composed for a reader has a reason to contain one.
///
/// [ADR-0008]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0008-the-agent-loop
#[test]
fn every_loop_event_renders_as_a_sentence_and_never_as_debug() {
    let identifiers = [
        "IterationStarted",
        "CandidateGenerated",
        "ExecutionCompleted",
        "ValidatorEvaluated",
        "IterationFailed",
        "RefinementConstructed",
        "LoopSucceeded",
        "LoopExhausted",
        "ValidatorOutcome",
        "Passed",
        "Failed",
        "Skipped",
        "ExhaustionReason",
        "CeilingReached",
        "ContextWindowExceeded",
        "needed:",
        "window:",
    ];

    for event in every_loop_event() {
        let line = painted_loop_line(&event);
        for identifier in identifiers {
            assert!(
                !line.text.contains(identifier),
                "the line for {event:?} carries the Rust identifier {identifier:?}, so it \
                 is a `Debug` of the event rather than a sentence: {:?}",
                line.text
            );
        }
        assert!(
            !line.text.trim().is_empty(),
            "{event:?} rendered as nothing at all"
        );
    }
}

/// [ADR-0028] D2's own subject is in the register D2's heading names, and
/// still never in the register its second half reserves.
///
/// # Both halves of one clause, asserted apart
///
/// D2's heading is "Failure is shown, **in its own register**, never as an
/// error", and its body is "never in the register reserved for defects". Until
/// 2026-09-14 an iteration's failure was `Register::Plain` — the register of
/// ordinary narration — which honoured the body and not the heading, and left
/// D2's remaining word, "coloured", unsatisfiable: colouring `Plain` colours
/// every line of narration and is a theme rather than a register. `Setback` is
/// the register the heading names, accepted as an Update on that record under
/// the coordinator's ruling of 2026-09-13 23:58Z and open to Jeshua's veto.
///
/// **Three assertions rather than one.** `Setback` alone would pass on a
/// renderer that put every line there; `not Failed` alone is what stood before
/// and says nothing about the heading; `not Plain` is what changed.
///
/// The cell-level form of the same claim —  read out of a painted buffer with
/// the colour on it — is
/// [`corpus_an_iteration_failure_never_carries_the_error_registers_colour`].
///
/// [ADR-0028]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0028-execution-narrative
#[test]
fn an_iteration_failure_is_a_setback_and_never_the_error_register() {
    let line = painted_loop_line(&zaru_core::iteration::Event::IterationFailed {
        n: 2,
        reason: "greets: failed".to_owned(),
        elapsed: core::time::Duration::from_millis(2_570),
    });

    assert_eq!(
        line.register,
        Register::Setback,
        "ADR-0028 D2's heading is \"Failure is shown, in its own register\", and an \
         iteration's failure rendered in {:?} instead: {:?}",
        line.register,
        line.text
    );
    assert_ne!(
        line.register,
        Register::Failed,
        "ADR-0028 D2 puts an iteration's failure \"never in the register reserved for \
         defects\", which is ADR-0016 D1's error register: {:?}",
        line.text
    );
    assert_ne!(
        line.register,
        Register::Plain,
        "an iteration's failure is back in the register of ordinary narration, which is \
         what the Update of 2026-09-14 on ADR-0028 D2 moved it out of: {:?}",
        line.text
    );
}

/// Only a validator that **failed** is a setback, and the other two outcomes
/// are ordinary narration.
///
/// The accepting sibling of the check above, and it is the arm that stops
/// `Setback` becoming a second name for `Plain`. A skip is deliberately not a
/// setback: [ADR-0009] D2's `skipped` is a validator whose prerequisite
/// failed, so the setback belongs to the prerequisite and its own row already
/// carries it.
///
/// Walks every variant of the outcome enum rather than the two the change was
/// about, so a fourth outcome arriving with no register decision is a failure
/// here as well as a build error in `vocabulary::register_for`.
///
/// [ADR-0009]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0009-project-manifest-and-validators
#[test]
fn only_a_failing_validator_is_a_setback() {
    use zaru_core::iteration::ValidatorOutcome as What;

    for (outcome, expected) in [
        (What::Failed, Register::Setback),
        (What::Passed, Register::Plain),
        (What::Skipped, Register::Plain),
    ] {
        let line = painted_loop_line(&zaru_core::iteration::Event::ValidatorEvaluated {
            name: "greets".to_owned(),
            outcome,
            detail: "the third assertion did not hold".to_owned(),
        });
        assert_eq!(
            line.register,
            expected,
            "a validator that {} rendered in {:?} rather than {expected:?}: {:?}",
            crate::cli::render::validator_outcome(outcome),
            line.register,
            line.text
        );
    }
}

/// The window route's line carries both of its numbers, in the words the
/// binary already uses for them.
///
/// **Two callers, one wording.** [`crate::cli::render::exhaustion`] is what
/// `zaru "<task>"` prints when an iterated turn exhausts, and it is what the
/// pane paints; a second phrasing here would let the exit-code reader and the
/// person watching disagree about why a run stopped. So the assertion is
/// against that function's own output rather than against a literal this check
/// owns — a literal would pass a renderer that had drifted from the binary.
#[test]
fn the_exhaustion_reason_the_pane_paints_is_the_one_the_binary_prints() {
    use zaru_core::iteration::ExhaustionReason;

    for reason in [
        ExhaustionReason::CeilingReached,
        ExhaustionReason::ContextWindowExceeded {
            needed: 9_000,
            window: 8_000,
        },
    ] {
        let line = painted_loop_line(&zaru_core::iteration::Event::LoopExhausted {
            iterations: 3,
            reason,
            last_failure: None,
        });
        let said = crate::cli::render::exhaustion(3, reason);
        assert!(
            line.text.contains(&said),
            "the pane says {:?} where the binary says {said:?}, so one run has two \
             explanations depending on where it is read",
            line.text
        );
    }
}

/// As much of a line as a 72-column pane can show.
///
/// The pane truncates to its width, so a check that looked for the whole
/// sentence would fail on every line longer than the frame and would be
/// asserting the terminal's width rather than the renderer's output.
fn as_far_as_the_frame_shows(text: &str) -> String {
    text.trim().chars().take(40).collect()
}

/// The inner loop's narrative is painted as it arrives, and it is on the
/// frame — [ADR-0028] D1 and D3.
///
/// D1: iteration state changes "surface as plain-English events inline in the
/// conversation: what was tried, what failed, what changed, what succeeded".
/// D3: the harness "renders the loop's typed events per [ADR-0008] D3" and
/// "**neither reconstructs the narrative from inference**".
///
/// Until 2026-09-05 nothing subscribed to that stream at all:
/// `compose::Inner` handed `iteration::run` the transcript writer alone, so
/// every one of these lines existed only in `transcript.jsonl` and was
/// reachable only by `zaru --resume <id>` afterwards. A person watching a run
/// saw the turn start and the turn end.
///
/// **Read off `TestBackend`, not off the shell.** `Recording` collects the
/// rows of each painted frame out of the backend's buffer, so this asserts
/// what a terminal would actually show rather than what the shell was told —
/// and it paints once per event, which is what "as the work proceeds" means.
///
/// [ADR-0008]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0008-the-agent-loop
/// [ADR-0028]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0028-execution-narrative
#[test]
fn the_inner_loops_narrative_is_painted_on_the_frame_as_it_arrives() {
    use crate::compose::Narrator;
    use crate::terminal::driver::PaneNarrator;

    let events = every_loop_event();
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));

    let narrator = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let narrator = PaneNarrator::over(&pane);
        for event in &events {
            narrator.narrate(event);
        }
        narrator.contended()
    };
    assert_eq!(
        narrator, 0,
        "the pane's lock was contended, which a single-threaded run cannot do; \
         the narrator dropped {narrator} event(s)"
    );

    assert_eq!(
        surface.frames.len(),
        events.len(),
        "the pane painted {} frame(s) for {} event(s); the narrative is supposed \
         to arrive as the work proceeds rather than in one repaint at the end",
        surface.frames.len(),
        events.len()
    );

    // Each line on the frame painted at the moment its event arrived, rather
    // than all of them on the last one. The pane shows the tail -- ADR-0010
    // D4's "re-renders the last" -- so a long enough run scrolls its own
    // opening off, and looking only at the end would assert the pane's height.
    // This is also the stronger claim: it is what "as the work proceeds" means.
    for (index, event) in events.iter().enumerate() {
        let line = crate::terminal::vocabulary::loop_line(event);
        let wanted = as_far_as_the_frame_shows(&line.text);
        let frame = surface.frames[index].join("\n");
        assert!(
            frame.contains(&wanted),
            "the frame painted when {event:?} arrived does not carry its line: \
             expected {wanted:?} in\n{frame}"
        );
    }
}

/// Exhaustion, success and failure are three glyphs on the frame, not one.
///
/// [ADR-0008] D5 makes exhaustion "not an error and … not a success", and its
/// trigger clause 4 asks for a test that asserts the distinction. That clause
/// is already satisfied off the binary's exit code; this holds the same
/// property one layer out, where a person reads it — the three registers reach
/// the painted buffer as three different opening glyphs.
///
/// The glyphs themselves are not asserted, because `Register::glyph`'s own
/// documentation says three of the six are drafted and open to Jeshua's veto.
/// What is asserted is that no two of the three are the same, which is what
/// D5 actually requires and what survives a change of characters.
///
/// [ADR-0008]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0008-the-agent-loop
#[test]
fn success_exhaustion_and_failure_reach_the_frame_as_three_different_glyphs() {
    use crate::compose::Narrator;
    use crate::terminal::driver::PaneNarrator;

    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));

    // All three through the sinks a real turn uses, so this asserts the
    // production paths rather than a register handed straight to the pane.
    // Success and exhaustion are the inner loop's own terminal events; the
    // error register has no iteration event by design -- ADR-0028 D2 keeps an
    // iteration's failure out of it -- so it comes from the outer loop's
    // `TurnEnding::Stopped`, which is what that register is for.
    let succeeded = zaru_core::iteration::Event::LoopSucceeded {
        iterations: 2,
        elapsed: core::time::Duration::from_millis(500),
        total_elapsed: core::time::Duration::from_millis(900),
    };
    let exhausted = zaru_core::iteration::Event::LoopExhausted {
        iterations: 3,
        reason: zaru_core::iteration::ExhaustionReason::CeilingReached,
        last_failure: None,
    };
    let stopped = zaru_core::tool_call::Event::TurnEnded {
        n: 1,
        ending: zaru_core::tool_call::TurnEnding::Stopped,
        rounds: 1,
        elapsed: core::time::Duration::from_millis(500),
    };

    {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let narrator = PaneNarrator::over(&pane);
        narrator.narrate(&succeeded);
        narrator.narrate(&exhausted);
        let mut sink = PaneSink::over(&pane);
        zaru_core::tool_call::EventSink::emit(&mut sink, &stopped);
    }

    let wanted = [
        crate::terminal::vocabulary::loop_line(&succeeded).text,
        crate::terminal::vocabulary::loop_line(&exhausted).text,
        crate::terminal::vocabulary::turn_line(&stopped)
            .expect("an ending paints a line")
            .text,
    ];
    let frame = surface.frames.last().expect("a frame was painted");
    let opening: Vec<char> = wanted
        .iter()
        .map(|text| {
            let wanted = as_far_as_the_frame_shows(text);
            let row = frame
                .iter()
                .find(|row| row.contains(&wanted))
                .unwrap_or_else(|| panic!("the frame has no row for {wanted:?}: {frame:?}"));
            row.trim_start()
                .chars()
                .next()
                .unwrap_or_else(|| panic!("the row for {text:?} opens with nothing"))
        })
        .collect();

    assert_ne!(
        opening[0], opening[1],
        "success and exhaustion open with the same glyph {:?}, so a reader \
         cannot tell a loop that finished from one that ran out",
        opening[0]
    );
    assert_ne!(
        opening[1], opening[2],
        "exhaustion and a defect open with the same glyph {:?}; ADR-0008 D5 \
         says exhaustion is not an error",
        opening[1]
    );
    assert_ne!(
        opening[0], opening[2],
        "success and a defect open with the same glyph {:?}",
        opening[0]
    );
}

// -------------------------------------------------------------- ADR-0011 D3

/// ADR-0011 D3's question crosses to the shell with its sentence unchanged.
///
/// That record's port says the statement "is composed once, by the decision,
/// and handed here — rather than composed where it is rendered — so that what
/// the user was told and what the harness believes it asked cannot drift
/// apart". A conversion that reworded it would be that drift.
#[test]
fn a_question_crosses_to_the_shell_with_its_statement_unchanged() {
    for prominent in [false, true] {
        let question = Question {
            statement: "run `rm -rf build` in /home/someone/project".to_owned(),
            detail: vec!["runs, as split:".to_owned(), "  rm".to_owned()],
            prominent,
            answers: crate::tools::prompt::Answers::ToolCall,
            about: None,
        };
        let crossed = question_for_the_shell(&question);
        assert_eq!(crossed.statement, question.statement);
        assert_eq!(crossed.prominent, question.prominent);
        assert_eq!(
            crossed.detail, question.detail,
            "the detail is composed by the decision and handed across; a conversion that dropped \
             or reworded it would be exactly the drift D3's port exists to prevent"
        );
    }
}

/// The default reaches the buffer through the real pump, not only through the
/// shell's own unit check.
#[test]
fn a_confirmation_renders_its_default_through_the_pump() {
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let source = Source::scripted(vec![press(Key::Enter)]);
    let pace = Held::default();
    let mut shell = shell();
    shell.ask(question_for_the_shell(&Question {
        statement: "run `rm -rf build`".to_owned(),
        detail: Vec::new(),
        prominent: true,
        answers: crate::tools::prompt::Answers::ToolCall,
        about: None,
    }));
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let runner = crate::cli::Run {
        version: VERSION,
        report_at: REPORT_AT,
        home: &home,
        variables: &crate::config::Variables::none(),
    };
    futures_lite_block_on(run(
        &mut shell,
        &mut surface,
        &source,
        &pace,
        &runner,
        &NotesTrie::nothing_cached(WORKSPACE),
        &Vocabulary,
        &crate::terminal::ProjectPaths::under(None),
        &mut Turnable::Cannot(Vec::new()),
        None,
        &mut no_commands(),
    ))
    .expect("pump");

    let first = surface.frames.first().expect("no frame was painted");
    // The vocabulary asserted here is the plain prompt's own constant, so this
    // cannot pass by two spellings agreeing: there is one source and the pane
    // paints what it was handed. **The constant is deliberately not repeated
    // here** -- writing `[y/N]` in this check would be the second spelling the
    // lift removed, one layer out. What is asserted instead is that it says
    // something, so the `contains` below cannot pass on an empty needle.
    let vocabulary = crate::tools::prompt::SUFFIX.trim();
    assert!(
        !vocabulary.is_empty(),
        "the plain prompt's answers are empty, so the assertion below is `contains(\"\")`"
    );
    // The line is longer than one row of this frame, so the rows are read
    // as the words they wrap: the pane breaks at spaces and at nothing else.
    let read = first
        .iter()
        .map(|row| row.trim_end())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        read.contains(vocabulary),
        "the plain prompt's answers line is not in the pane's first frame: {first:#?}"
    );
    assert!(
        first.iter().any(|row| row.contains("! run `rm -rf build`")),
        "ADR-0011 D6's marking is not in the frame: {first:#?}"
    );
    assert_eq!(
        shell.answer(),
        Some(zaru_tui::shell::Answered::No),
        "Enter through the pump did not decline"
    );
}

/// The pane and the plain prompt agree on the one case they share.
///
/// # They cannot be one function, and this says why rather than sharing a name
///
/// `tools::prompt::answer` reads a **typed line** — it trims, it accepts `yes`
/// as well as `y`, and it treats end of input as a no. The pane reads a
/// **keystroke**: there is no line to trim, no `yes` to spell, and no end of
/// input to see. So the two rules are two rules, and forcing them into one
/// would mean inventing an input model neither surface has.
///
/// What they share is the answer to "what is a yes", and that is asserted on
/// both sides here rather than assumed from the fact that both say `y`. The
/// decline arm is the one that discriminates: an implementation where
/// everything accepts would pass the first assertion alone.
#[test]
fn the_pane_and_the_plain_prompt_agree_on_what_a_yes_is() {
    use crate::tools::port::Answer;
    use crate::tools::prompt::answer;

    assert_eq!(
        answer(crate::tools::prompt::Answers::ToolCall, Some("y")),
        Answer::Once,
        "the plain prompt does not accept `y`"
    );
    assert_eq!(
        answer(crate::tools::prompt::Answers::ToolCall, Some("a")),
        Answer::ForThisSession,
        "the plain prompt does not accept `a`, so the two surfaces offer different answers"
    );
    assert_eq!(
        answer(crate::tools::prompt::Answers::ToolCall, Some("")),
        Answer::No,
        "the plain prompt accepts an empty line"
    );
    assert_eq!(
        answer(crate::tools::prompt::Answers::ToolCall, None),
        Answer::No,
        "the plain prompt accepts end of input"
    );

    let mut accepting = shell();
    accepting.ask(question_for_the_shell(&Question {
        statement: "run `rm -rf build`".to_owned(),
        detail: Vec::new(),
        prominent: false,
        answers: crate::tools::prompt::Answers::ToolCall,
        about: None,
    }));
    let _ = accepting.key(
        press(Key::Char('y')),
        ratatui::layout::Rect::new(0, 0, 80, 10),
        core::time::Duration::from_millis(1),
        &NotesTrie::nothing_cached(WORKSPACE),
        &Vocabulary,
        &crate::terminal::ProjectPaths::under(None),
    );
    assert_eq!(
        accepting.answer(),
        Some(zaru_tui::shell::Answered::Once),
        "the pane does not accept `y`"
    );

    let mut declining = shell();
    declining.ask(question_for_the_shell(&Question {
        statement: "run `rm -rf build`".to_owned(),
        detail: Vec::new(),
        prominent: false,
        answers: crate::tools::prompt::Answers::ToolCall,
        about: None,
    }));
    let _ = declining.key(
        press(Key::Enter),
        ratatui::layout::Rect::new(0, 0, 80, 10),
        core::time::Duration::from_millis(1),
        &NotesTrie::nothing_cached(WORKSPACE),
        &Vocabulary,
        &crate::terminal::ProjectPaths::under(None),
    );
    assert_eq!(
        declining.answer(),
        Some(zaru_tui::shell::Answered::No),
        "the pane accepts the default, where the plain prompt declines an empty line"
    );
}

// ------------------------------------------------------- the tty branch itself

/// Only a session request opens a shell, and each names which session.
///
/// A shell that opened for `zaru runtime` would turn a question into a
/// session, and ADR-0010 D1 makes a session a directory on disk. **A bare
/// `zaru` is the third**, since 2026-09-06: it is not a question but the
/// request to be in one, and it mints.
#[test]
fn only_a_session_request_opens_a_shell_and_each_names_which() {
    let id = crate::session::SessionId::parse("01JQZX8N3K4M5P6R7S8T9V0W1X").expect("a ULID");
    assert_eq!(opening_for(&Request::Session), Some(Opening::New));
    assert_eq!(
        opening_for(&Request::Continue),
        Some(Opening::MostRecentHere)
    );
    assert_eq!(
        opening_for(&Request::Resume { id: id.clone() }),
        Some(Opening::Existing(id))
    );
    for request in [
        Request::Help,
        Request::Version,
        Request::Runtime,
        Request::Models,
        Request::Init,
        Request::SessionsList,
        Request::NotesTokens,
    ] {
        assert!(
            opening_for(&request).is_none(),
            "{request:?} would have opened a shell"
        );
    }
}

/// The pump gives the terminal back and exits 0 on the leave word.
#[test]
fn the_pump_exits_zero_on_the_leave_word() {
    let (_, _, exit) = pump(typed("/exit"));
    assert_eq!(exit.code(), 0);
}

/// ADR-0005 D3's fast tier, driven through the real pump and read out of the
/// terminal's own buffer.
///
/// This is the check the deleted one said would have to change: it asserted
/// that nothing implemented the trie. Something does.
///
/// **The rows are read from the frame, never from the composer.** Every
/// expected value is a literal written here, so neither arm of the comparison
/// travels back through the code that painted it.
#[test]
fn a_populated_fast_tier_puts_its_matches_on_the_strip_as_the_user_types() {
    let trie = NotesTrie::attached_to(
        vec![
            entry(
                "architecture/bóunded",
                "Bóunded Contexts ✦",
                CachedKind::Page,
            ),
            entry("atoms/mémbrane", "Mémbrane ✦", CachedKind::Atom),
            entry("operations/tésting", "Tésting ✦", CachedKind::Page),
        ],
        WORKSPACE,
    );
    assert_eq!(trie.cached(), 3, "the check staged three entities");
    assert_eq!(
        trie.absence(),
        None,
        "a populated tier has nothing to apologise for"
    );

    let (_, surface, _) = pump_over(keys("mém"), &trie);
    let last = surface.frames.last().expect("the pump painted a frame");
    let strip = strip_rows(last);
    assert_eq!(
        strip,
        vec!["Mémbrane ✦"],
        "typing `mém` should put the one entity whose name begins with it on the strip; the \
         frame's composer rows were {strip:?}"
    );

    let (_, surface, _) = pump_over(keys("bó"), &trie);
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert_eq!(
        strip,
        vec!["Bóunded Contexts ✦"],
        "and a two-character prefix is served by the fast tier alone, which is ADR-0005 D1 row 4"
    );
}

/// An entry in another workspace is never shown, and the same entry in the
/// attached one is.
///
/// ADR-0006 D2 makes the attached workspace the composer's scope. The
/// accepting sibling moves the *attachment* rather than the entry, so a
/// filter that refused everything cannot pass: the corpus is byte-identical
/// across the two halves and only the workspace this session is attached to
/// changes.
#[test]
fn an_entry_from_another_workspace_is_never_shown_and_the_same_entry_attached_is() {
    let corpus = vec![
        CachedEntry::new(
            WORKSPACE,
            "architecture/bóunded",
            "Ours ✦",
            CachedKind::Page,
        ),
        CachedEntry::new(
            "aegis",
            "architecture/bóunded",
            "Theirs ✦",
            CachedKind::Page,
        ),
    ];

    // Typed against the PATH the two share, which is the whole point: the key
    // is identical in both workspaces, so nothing but the attachment can be
    // what separates them.
    let (_, surface, _) = pump_over(
        keys("architecture/bó"),
        &NotesTrie::attached_to(corpus.clone(), WORKSPACE),
    );
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert_eq!(
        strip,
        vec!["Ours ✦"],
        "the attached workspace's entity is shown and the other workspace's is not, though both \
         share a path; the composer rows were {strip:?}"
    );

    let (_, surface, _) = pump_over(
        keys("architecture/bó"),
        &NotesTrie::attached_to(corpus, "aegis"),
    );
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert_eq!(
        strip,
        vec!["Theirs ✦"],
        "and attaching to the other workspace shows its entity, so the rule is the attachment \
         rather than a refusal of everything: the composer rows were {strip:?}"
    );
}

/// With nothing cached the strip says why, where before it painted nothing.
///
/// This is what a user sees on every machine today, and it is the difference
/// this arc makes to the real artefact. The sentence is read out of the
/// terminal's buffer and compared against the constant the product spells
/// once.
#[test]
fn with_nothing_cached_the_strip_says_so_rather_than_going_blank() {
    let trie = NotesTrie::nothing_cached(WORKSPACE);
    assert_eq!(trie.cached(), 0);

    let (_, surface, _) = pump_over(keys("mém"), &trie);
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert_eq!(
        strip,
        vec![NOTHING_CACHED.to_owned()],
        "an empty fast tier must say why rather than paint nothing; the composer rows were \
         {strip:?}"
    );
    assert!(
        NOTHING_CACHED.chars().count() <= 72,
        "the line is {} characters and the shell's own frame is 72 columns wide, so a longer one \
         is clipped rather than wrapped",
        NOTHING_CACHED.chars().count()
    );
}

/// A slash line reaches neither the trie nor the strip, driven through the
/// real pump.
///
/// The composer's own check counts consultations; this one asserts the
/// consequence a user sees, over a tier that would have had something to say.
#[test]
fn a_slash_line_puts_nothing_on_the_strip_though_the_tier_could_have_answered() {
    let trie = NotesTrie::attached_to(
        vec![entry("nótes/one", "Nótes ✦", CachedKind::Page)],
        WORKSPACE,
    );

    let (_, surface, _) = pump_over(keys("nót"), &trie);
    assert_eq!(
        strip_rows(surface.frames.last().expect("a frame")),
        vec!["Nótes ✦"],
        "the tier answers this prefix, which is what makes the next half a statement about the \
         slash rather than about an empty trie"
    );

    let (_, surface, _) = pump_over(keys("/nót"), &trie);
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert!(
        strip.is_empty(),
        "`/nót` is a command line and ADR-0015 D2 decides that before the strip sees a \
         keystroke; the composer rows were {strip:?}"
    );
}

/// What the strip renders is what the trie holds, byte for byte.
///
/// **The strip is deliberately not a redaction seam**, confirmed 2026-09-05
/// under directive 20 and recorded on ADR-0008's clause 6 Update. That clause
/// puts a `Redactor` on "every path from captured bytes into a model prompt";
/// a hint strip is neither, and the titles are the user's own notes read back
/// to them. ADR-0005's own Positive section is "The user *sees* what their
/// cortex knows", and a strip that altered a user's own note titles in front
/// of them would be the opposite of it.
///
/// So the assertion is identity and the mutant is **any transform at all**.
/// The staged title carries a value shaped like a held secret, and it is
/// asserted present rather than absent — which is the arm that would fail if
/// somebody wired a redactor in here.
#[test]
fn what_the_strip_renders_is_what_the_trie_holds_byte_for_byte() {
    let title = "nn_mcp_ábcd1234 · a nóte of mine ✦";
    let trie = NotesTrie::attached_to(
        vec![entry("nótes/awkward", title, CachedKind::Page)],
        WORKSPACE,
    );

    let (_, surface, _) = pump_over(keys("nót"), &trie);
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert_eq!(
        strip,
        vec![title.to_owned()],
        "the strip must render the cached title unchanged; a transform of any kind — redaction, \
         truncation, case folding — moves this comparison. The composer rows were {strip:?}"
    );
}

// ---------------------------------------------------------------------------
// ADR-0013 D3 and D4 — the two announcement lines, in the pane
// ---------------------------------------------------------------------------

/// D3's line, transcribed: `◈ compacted 34 earlier turns · 18.2k → 2.1k
/// tokens · full history in transcript`.
///
/// The marker is asserted to come from the **register** rather than from the
/// text, which is ADR-0008 D3's split — "the loop emits it; the terminal does
/// not reach in" — read from the other side.
///
/// The mutant: emitting `◈` in `render::announcement` as well, which doubles
/// it on the rendered line.
#[test]
fn a_compaction_announces_itself_in_the_panes_announcement_register() {
    use zaru_core::context::{Announcement, Compaction};
    use zaru_tui::shell::port::Register;

    let transcript =
        crate::terminal::vocabulary::Transcript::of(&[crate::session::Record::Compacted(
            Compaction {
                announcements: vec![Announcement::Compacted {
                    turns: 34,
                    before: 18_200,
                    after: 2_100,
                }],
                raw: None,
                summary: None,
            },
        )]);
    let lines = zaru_tui::shell::port::TranscriptSource::lines(&transcript);

    assert_eq!(
        lines.len(),
        1,
        "one announcement is one line; got {lines:?}"
    );
    assert_eq!(
        lines[0].register,
        Register::Announced,
        "ADR-0002 D3 puts a compaction on the interrupt channel and ADR-0013 D3 opens its line \
         with the announcement marker, so it belongs in the announcement register"
    );
    assert_eq!(
        lines[0].text,
        "compacted 34 earlier turns · ~18.2k → ~2.1k tokens, estimated · full history in \
         transcript",
        "ADR-0013 D3 spells this line, with the two figures marked as the estimates they are"
    );
    assert!(
        !lines[0].text.contains('◈'),
        "the glyph is the register's -- `zaru-tui`'s own contract is that the shell \"chooses the \
         glyph and nothing else\" -- so a producer that emitted one would put it on the line twice"
    );
}

/// D4's line, transcribed: `◈ dropped attachment: adrs/0117-aegis-edge-mode ·
/// re-attach with [[`.
///
/// Both parts of the identity are asserted present, because `ItemId`'s own
/// documentation is that "two workspaces may each hold
/// `architecture/bounded-contexts` and they are different pages".
///
/// The mutant: rendering `identity.path()` alone, which reddens the workspace
/// assertion.
#[test]
fn a_dropped_attachment_names_its_workspace_its_path_and_how_to_get_it_back() {
    use zaru_core::context::{Announcement, Compaction, ItemId};

    let transcript =
        crate::terminal::vocabulary::Transcript::of(&[crate::session::Record::Compacted(
            Compaction {
                announcements: vec![Announcement::AttachmentDropped {
                    identity: ItemId::new("adrs", "0117-aegis-edge-mode")
                        .expect("both parts are named"),
                    how_to_reattach: "re-attach with [[".to_owned(),
                }],
                raw: None,
                summary: None,
            },
        )]);
    let lines = zaru_tui::shell::port::TranscriptSource::lines(&transcript);

    assert_eq!(
        lines[0].text, "dropped attachment: adrs/0117-aegis-edge-mode · re-attach with [[",
        "ADR-0013 D4 spells this line, and the workspace is part of the identity rather than \
         decoration"
    );
}

/// One `compact` call can announce several times — a layer-6 summary and then
/// one line per attachment D4 had to drop — and the pane shows all of them.
///
/// This is why `lines_for` returns many. D4: "Removing their choice without
/// telling them is worse than running out", so a renderer that showed the
/// first announcement and dropped the rest would drop exactly the lines that
/// clause exists to guarantee.
///
/// The mutant: taking `announcements.first()` instead of mapping them all.
#[test]
fn every_announcement_of_one_compaction_reaches_the_pane() {
    use zaru_core::context::{Announcement, Compaction, ItemId};

    let dropped = |path: &str| Announcement::AttachmentDropped {
        identity: ItemId::new("adrs", path).expect("both parts are named"),
        how_to_reattach: "re-attach with [[".to_owned(),
    };
    let transcript =
        crate::terminal::vocabulary::Transcript::of(&[crate::session::Record::Compacted(
            Compaction {
                announcements: vec![
                    Announcement::Compacted {
                        turns: 2,
                        before: 900,
                        after: 40,
                    },
                    dropped("0117-aegis-edge-mode"),
                    dropped("0118-something-else"),
                ],
                raw: None,
                summary: None,
            },
        )]);
    let lines = zaru_tui::shell::port::TranscriptSource::lines(&transcript);

    assert_eq!(
        lines.len(),
        3,
        "three announcements came out of one compaction and all three are lines the user is owed; \
         the pane rendered {}: {lines:?}",
        lines.len()
    );
    assert!(
        lines[2].text.contains("0118-something-else"),
        "the last announcement is the one a one-line-per-record renderer would lose; the pane \
         showed {:?}",
        lines[2].text
    );
}

// ---------------------------------------------- the asynchronous terminal source

/// The reader thread stops and is joined when the source is dropped.
///
/// ADR-0005's and ADR-0008's gap paragraphs asked for "a source that could be
/// polled beside the turn", and a source with a thread behind it owes one
/// thing back: **the thread cannot outlive the shell.** A detached reader
/// would keep the terminal's event source open after the guard gave the
/// terminal back, and whatever read standard input next would be racing it.
///
/// The body here is not the terminal's — see `Source::over` for why the two
/// are separate — so what this asserts is the flag, the join and the ordering,
/// which is all of the lifecycle.
///
/// # Why the body sleeps, when nothing else in this module does
///
/// The mutant is *drop the join and keep the flag*, and it is the shape
/// library verification-lessons §57 is written about: with a body that ends
/// the instant it sees the flag, a detached drop still usually observes it
/// ended, so the watch is a coin and a green run says nothing. **That mutation
/// survived the first form of this check**, which is how the fixture below
/// came to be written this way.
///
/// So the shutdown path is made slow *on purpose* and by a definite amount.
/// The sleep is in the fixture, never in an assertion: what is asserted is an
/// ordering — did `drop` return before the body finished — and the mutant
/// turns a `Duration` of `SHUTDOWN` into one of microseconds, five orders of
/// magnitude apart. That is a defect made certain rather than likelier, which
/// is what §57 asks for.
#[test]
fn the_reader_thread_is_stopped_and_joined_when_the_source_is_dropped() {
    use core::sync::atomic::{AtomicBool, Ordering};

    /// Long enough that no scheduler confuses "joined" with "raced past".
    const SHUTDOWN: core::time::Duration = core::time::Duration::from_millis(300);

    let ended = Arc::new(AtomicBool::new(false));
    let watched = Arc::clone(&ended);
    let source = Source::over(move |sender, stop| {
        // One key first, so the check knows the thread really ran rather than
        // returning before it started.
        let _ = sender.send(press(Key::Char('z')).into());
        while !stop.load(Ordering::Acquire) {
            std::hint::spin_loop();
        }
        std::thread::sleep(SHUTDOWN);
        watched.store(true, Ordering::Release);
    });

    // Staging: the thread is alive and has produced something. A real runtime,
    // because this genuinely waits on another thread -- `futures_lite_block_on`
    // is the helper for adapters that never yield and it says so when they do.
    let runtime = crate::compose::turn::runtime().expect("a runtime");
    assert_eq!(
        runtime.block_on(source.next()),
        Some(press(Key::Char('z')).into()),
        "the reader thread produced nothing, so this check would assert its exit without ever \
         having asserted its entry"
    );
    assert!(
        !ended.load(Ordering::Acquire),
        "the reader thread ended before the source was dropped, so dropping it proves nothing"
    );

    let started = std::time::Instant::now();
    drop(source);
    let waited = started.elapsed();

    assert!(
        ended.load(Ordering::Acquire),
        "`Source`'s drop returned while the reader thread was still running, so nothing joins it \
         and it can outlive the shell; the drop took {waited:?} against a shutdown path of \
         {SHUTDOWN:?}"
    );
}

/// A drained script ends; a source with keys left does not.
///
/// The two answers a synchronous reader has to tell apart, asserted together
/// so neither can be read as the other. `Taken::Ended` is what makes a
/// confirmation refuse rather than decline.
#[test]
fn a_source_says_nothing_yet_and_never_again_in_different_words() {
    let source = Source::scripted(vec![press(Key::Char('y'))]);
    assert_eq!(
        source.try_next(),
        Taken::Struck(press(Key::Char('y')).into())
    );
    assert_eq!(
        source.try_next(),
        Taken::Ended,
        "a drained script must end, or a pane out of keys would wait for ever"
    );

    // A live reader that has sent nothing yet says `Nothing`, which is the
    // answer a beat is painted through.
    let waiting = Source::over(|_sender, stop| {
        while !stop.load(core::sync::atomic::Ordering::Acquire) {
            std::hint::spin_loop();
        }
    });
    assert_eq!(
        waiting.try_next(),
        Taken::Nothing,
        "a source whose reader has sent nothing must not report that it has ended"
    );
}

/// The pane keeps painting while a question stands and nothing has arrived.
///
/// ADR-0011 D3's prompt is answered in the pane, and until 2026-09-05 the pane
/// stopped while it waited. The beat is what makes the wait a repaint, and it
/// is counted rather than timed: `Held` returns at once, so this check cannot
/// pass or fail on how the machine scheduled.
#[test]
fn a_standing_question_paints_on_every_beat_it_waits() {
    use crate::tools::port::Confirm as _;
    use core::sync::atomic::Ordering;

    // A reader that answers only after three beats have been waited, so the
    // loop is asserted to paint *through* the wait rather than once at the
    // start. The interesting element is in the middle of the run, not at
    // either end of it (library verification-lessons §54).
    let beats = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&beats);
    let source = Source::over(move |sender, _stop| {
        while counted.load(Ordering::SeqCst) < 3 {
            std::hint::spin_loop();
        }
        let _ = sender.send(press(Key::Char('y')).into());
    });

    /// A beat that reports into the counter the reader above is watching.
    #[derive(Debug)]
    struct Counted(Arc<AtomicUsize>);
    impl crate::terminal::source::Pace for Counted {
        fn wait(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn elapse(&self) -> impl Future<Output = ()> + Send {
            self.0.fetch_add(1, Ordering::SeqCst);
            core::future::ready(())
        }
    }
    impl zaru_core::iteration::Clock for Counted {
        fn now(&self) -> core::time::Duration {
            crate::terminal::source::TICK
                * u32::try_from(self.0.load(Ordering::SeqCst)).expect("the staged beat count fits")
        }
    }

    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let pace = Counted(Arc::clone(&beats));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);
    // The meter `run_a_turn` hands the race, on the same clock the pane
    // reads, and the question asked from **inside** the raced future, which
    // is where a tool call's confirmation is asked from in a turn. The pane
    // is built the way `run_a_turn` builds it and is told nothing about the
    // meter: its start reaching the question is the race's hand-off, so a
    // turn that lost it would freeze the row here too.
    let meter = crate::terminal::driver::Meter::started(&pace, &|| None);
    let painted = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &pace));
        let confirm = PaneConfirm::over(&pane, &source, &pace);
        let raced = futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            Some(&meter),
            async {
                confirm.confirm(&Question {
                    statement: "write build/out.txt".to_owned(),
                    detail: Vec::new(),
                    prominent: false,
                    answers: crate::tools::prompt::Answers::ToolCall,
                    about: None,
                })
            },
        ));
        let crate::terminal::driver::Raced::Ran(answered) = raced else {
            panic!("the question did not finish inside the race: {raced:?}")
        };
        answered.expect("the pane answered")
    };
    assert_eq!(
        painted,
        crate::tools::port::Answer::Once,
        "`y` was read as a decline"
    );

    assert!(
        beats.load(Ordering::SeqCst) >= 3,
        "the confirmation waited {} beat(s); the reader answers only after three, so a loop that \
         blocked on the channel instead of pacing could not have got here",
        beats.load(Ordering::SeqCst)
    );
    let rows = status_rows(&surface);
    for beat in 1..=3 {
        let expected = crate::terminal::vocabulary::seconds(crate::terminal::source::TICK * beat);
        assert!(
            rows.iter().any(|row| row.contains(&expected)),
            "the standing question never painted {expected:?}; its rows were {rows:#?}"
        );
    }
    // One frame for the question, then one per beat waited, then one for the
    // answer. The floor is what discriminates a loop that painted once.
    assert!(
        surface.frames.len() >= beats.load(Ordering::SeqCst),
        "the pane painted {} frame(s) across {} beat(s), so it is not repainting while it waits",
        surface.frames.len(),
        beats.load(Ordering::SeqCst)
    );
    assert_eq!(
        source.contended(),
        0,
        "the source was contended {} time(s), which a single-threaded confirmation cannot do",
        source.contended()
    );
}

// -------------------------- the pane repaints and reads keys while a turn runs

/// A future that finishes only once the check lets it, so a turn can be held
/// suspended for exactly as long as the check needs and not one beat longer.
///
/// **It is not a timer.** `poll` reads a flag, so what makes it finish is
/// something the check did rather than something the machine scheduled
/// (library verification-lessons §57).
struct HeldOpen {
    release: Arc<std::sync::atomic::AtomicBool>,
    finished: Arc<std::sync::atomic::AtomicBool>,
}

impl Future for HeldOpen {
    type Output = &'static str;

    fn poll(
        self: core::pin::Pin<&mut Self>,
        context: &mut core::task::Context<'_>,
    ) -> core::task::Poll<Self::Output> {
        if self.release.load(Ordering::SeqCst) {
            self.finished.store(true, Ordering::SeqCst);
            core::task::Poll::Ready("the turn finished")
        } else {
            // Wake immediately: this stands in for a provider await, which is
            // woken by a socket rather than by a clock, and a future that
            // never re-armed would stall the whole `select!`.
            context.waker().wake_by_ref();
            core::task::Poll::Pending
        }
    }
}

/// A beat that releases the held turn once its gate opens.
///
/// Deterministic in both directions: the turn cannot finish before the gate is
/// open and the beats counted, and it cannot fail to finish after.
#[derive(Debug)]
struct Releasing<'a> {
    beats: Arc<AtomicUsize>,
    after: usize,
    /// The source the keys are being read out of, and how many it owes.
    ///
    /// **The gate was the reader thread's own "I have finished sending" flag
    /// until 2026-09-14, and that flag is not the moment this staging needs.**
    /// See [`Source::delivered`](crate::terminal::source::Source::delivered)
    /// for the interleaving it let through and the two runner failures that
    /// found it.
    source: &'a Source,
    owed: usize,
    release: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::terminal::source::Pace for Releasing<'_> {
    fn wait(&self) {
        self.count();
    }

    /// **Counted when polled, not when created**, and that is the whole of why
    /// this is a `poll_fn` rather than a `ready`.
    ///
    /// `tokio::select!` evaluates every branch's expression before it polls
    /// any of them, so a beat that counted at construction counted on the very
    /// iteration the turn won — which released the turn before the terminal
    /// branch had ever been polled, and the first form of these checks read an
    /// empty composer because of it. A beat is a beat that was *waited*.
    fn elapse(&self) -> impl Future<Output = ()> + Send {
        let beats = Arc::clone(&self.beats);
        let release = Arc::clone(&self.release);
        let after = self.after;
        let source = self.source;
        let owed = self.owed;
        core::future::poll_fn(move |_| {
            let waited = beats.fetch_add(1, Ordering::SeqCst) + 1;
            // **Both, and the second is the one that is a moment rather than
            // a claim.** A source that still owes a key has not handed it
            // over, whatever any thread believes about its own progress.
            if waited >= after && source.delivered() >= owed {
                release.store(true, Ordering::SeqCst);
            }
            core::task::Poll::Ready(())
        })
    }
}

/// The pace is also the clock, and that is what makes a live figure checkable.
///
/// [ADR-0028] D5's meter reads a [`Clock`](zaru_core::iteration::Clock) on
/// every beat, so in a check the two have to agree about what a beat is worth.
/// Reading this counter as `TICK × beats` makes the elapsed figure an
/// **exact** number — `0.10s` after one beat, `0.30s` after three — where a
/// clock a check could not set would leave it asserting about how the machine
/// happened to schedule, which is what `Held`'s own documentation exists to
/// refuse (library verification-lessons §57).
///
/// It is deliberately the same value rather than a second fixture: a pace and
/// a clock that could disagree about how long a beat took would let a check
/// pass while the two readings drifted.
///
/// [ADR-0028]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0028-execution-narrative
impl zaru_core::iteration::Clock for Releasing<'_> {
    fn now(&self) -> core::time::Duration {
        let beats = self.beats.load(Ordering::SeqCst);
        crate::terminal::source::TICK * u32::try_from(beats).unwrap_or(u32::MAX)
    }
}

impl Releasing<'_> {
    /// How many beats have been waited, for a staging that keys on them.
    fn beats_so_far(&self) -> usize {
        self.beats.load(Ordering::SeqCst)
    }

    fn count(&self) {
        let beats = self.beats.fetch_add(1, Ordering::SeqCst) + 1;
        if beats >= self.after && self.source.delivered() >= self.owed {
            self.release.store(true, Ordering::SeqCst);
        }
    }
}

/// Everything a race check needs, staged together.
struct Raceable {
    beats: Arc<AtomicUsize>,
    release: Arc<std::sync::atomic::AtomicBool>,
    finished: Arc<std::sync::atomic::AtomicBool>,
}

impl Raceable {
    /// A turn released once `source` has delivered everything it owes and
    /// `after` beats have been waited.
    ///
    /// # The gate is a moment, and it was a claim until 2026-09-14
    ///
    /// It read: "`race` is `biased` and polls the terminal before the beat, so
    /// a buffered key is always taken before a beat fires; therefore the first
    /// beat after the reader has finished sending is a beat at which the
    /// channel is provably drained." The premise is true and the conclusion
    /// does not follow. The reader thread's flag says values were **sent**;
    /// the terminal branch can observe an empty channel and the beat branch
    /// can read that flag **in the same evaluation**, with the thread running
    /// between the two — and the turn is then released over keys nobody read.
    ///
    /// That is library [verification lessons] §74 exactly: an assertion about
    /// the order of events produced by two parties is an assertion about the
    /// scheduler. It cost two failures on a hosted runner — runs 34798764292
    /// and 34801344643, `"the line typed during the turn is not in the
    /// composer; it reads \"\""` and `"no frame painted `saffron` on the input
    /// row, so the keystrokes never reached the composer or were never
    /// painted"` — against 0 in 120 isolated runs and 0 in 12 whole-suite runs
    /// on the machine it was written on, idle and under load.
    ///
    /// So the gate is [`Source::delivered`](crate::terminal::source::Source::delivered),
    /// which counts what **left** the channel. A source still owing a key
    /// cannot release the turn, whatever any thread believes about itself, and
    /// there is no window for the scheduler to fit between.
    ///
    /// `owed` is zero for every check that stages no keys, which is what keeps
    /// those checks' meaning exactly what it was: a gate over nothing is open
    /// at once, so they are still purely "after `after` beats".
    ///
    /// [verification lessons]: https://100monkeys-ai.cortex.page/project-management/p/lessons/verification-lessons-4
    fn gated(after: usize, source: &Source, owed: usize) -> (Self, Releasing<'_>) {
        let beats = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pace = Releasing {
            beats: Arc::clone(&beats),
            after,
            source,
            owed,
            release: Arc::clone(&release),
        };
        (
            Self {
                beats,
                release,
                finished: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            },
            pace,
        )
    }

    fn turn(&self) -> HeldOpen {
        HeldOpen {
            release: Arc::clone(&self.release),
            finished: Arc::clone(&self.finished),
        }
    }
}

/// Everything a metered race needs, staged: the pace that is also the clock,
/// the turn it releases, and the shell the meter writes to.
///
/// The token reader is a closure the check owns, so what "the provider
/// reported" is at any beat is a value this check chose rather than one a
/// provider produced — which is the only way to drive `Meter` without a key,
/// a network or a `Prepared`.
struct Metered {
    reported: Arc<std::sync::Mutex<Option<crate::providers::TokenUsage>>>,
}

impl Metered {
    fn new() -> Self {
        Self {
            reported: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// What the provider says it has spent, from now on.
    fn reports(&self, usage: Option<crate::providers::TokenUsage>) {
        *self.reported.lock().expect("the check owns this lock") = usage;
    }

    fn reader(&self) -> impl Fn() -> Option<crate::providers::TokenUsage> + use<> {
        let slot = Arc::clone(&self.reported);
        move || slot.lock().expect("the check owns this lock").clone()
    }
}

/// A provider that reports a different figure at each stage of one turn,
/// keyed on the **beat count** rather than on a sleep.
///
/// **The first version of this staged the figures from a thread with two
/// `sleep`s and it was not an instrument**: `Releasing` returns at once, so
/// four beats passed in microseconds and the check failed against its own
/// staging rather than against the product. Keying on the beat makes the
/// three stages happen in a fixed order every run, which is library
/// verification-lessons §57 — a check over a random instrument is not a check.
fn reports_by_beat<'a>(
    pace: &'a Releasing<'_>,
) -> impl Fn() -> Option<crate::providers::TokenUsage> + use<'a> {
    move || match pace.beats_so_far() {
        0 | 1 => None,
        2 | 3 => Some(crate::providers::TokenUsage::counted(390, 79)),
        _ => Some(crate::providers::TokenUsage::counted(902, 145)),
    }
}

/// The status row of every frame a metered race painted.
fn status_rows(surface: &Recording) -> Vec<String> {
    surface
        .frames
        .iter()
        .map(|frame| frame[0].trim_end().to_owned())
        .collect()
}

// ------------------------------- ADR-0028 D5's quiet line, audit-2 row 2

/// How many beats of [`crate::terminal::source::TICK`] make one
/// [`crate::terminal::source::QUIET`], plus enough to watch what happens next.
///
/// Derived rather than written, so changing `QUIET` changes these checks
/// instead of silently leaving them asserting about a boundary that moved.
fn beats_past_quiet() -> usize {
    let quiet =
        crate::terminal::source::QUIET.as_nanos() / crate::terminal::source::TICK.as_nanos();
    usize::try_from(quiet).expect("a small beat count") + 5
}

/// Arm or disarm the pane by putting real events through the real sink.
///
/// The product's own path: `PaneSink` is what `compose::turn::run_one` writes
/// to, so a check that armed a field directly would be asserting about a
/// field rather than about the events `Pane::armed_by` reads.
fn emit_into<S: crate::terminal::driver::Surface + Send>(
    pane: &std::sync::Mutex<TurnPane<'_, S>>,
    events: &[zaru_core::tool_call::Event],
) {
    let mut sink = crate::terminal::driver::PaneSink::over(pane);
    for event in events {
        zaru_core::tool_call::EventSink::emit(&mut sink, event);
    }
    assert_eq!(
        sink.contended(),
        0,
        "the sink could not lock the pane, so this check staged nothing"
    );
}

/// How many rows of the last painted frame carry the quiet line.
fn quiet_rows(surface: &Recording) -> usize {
    surface
        .frames
        .last()
        .expect("the race painted no frame at all")
        .iter()
        .filter(|row| row.contains(crate::compose::prose::STILL_GENERATING))
        .count()
}

/// The first frame carrying the quiet line, if any did.
fn first_quiet_frame(surface: &Recording) -> Option<usize> {
    surface.frames.iter().position(|frame| {
        frame
            .iter()
            .any(|row| row.contains(crate::compose::prose::STILL_GENERATING))
    })
}

/// One turn, held open for `beats`, with the pane armed by `events` first.
fn quiet_race(
    beats: usize,
    events: &[zaru_core::tool_call::Event],
    delta: Option<&str>,
) -> Recording {
    let (source, owed) = live_source(Vec::new());
    let (staged, pace) = Raceable::gated(beats, &source, owed);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);
    let (sender, mut deltas) = tokio::sync::mpsc::unbounded_channel();
    if let Some(text) = delta {
        sender
            .send(text.to_owned())
            .expect("the receiver is alive in this scope");
    }
    let meter = crate::terminal::driver::Meter::started(&pace, &|| None);

    let raced = {
        // **The pace is the clock**, so the quiet an exchange is measured
        // against and the beats the race counts are one number. A second
        // clock here could drift past `QUIET` on a beat the race had not
        // reached, which would make this a check over two instruments.
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &pace));
        emit_into(&pane, events);
        futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            Some(&mut deltas),
            Some(&meter),
            staged.turn(),
        ))
    };
    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Ran("the turn finished")
    );
    assert!(
        staged.finished.load(Ordering::SeqCst),
        "the staged turn never ran, so this check asserted nothing"
    );
    surface
}

/// An exchange begins and put a first event on the pane.
fn turn_started() -> zaru_core::tool_call::Event {
    zaru_core::tool_call::Event::TurnStarted { n: 1, of: Some(8) }
}

/// [ADR-0028] D5's quiet line is said **once** when an exchange generates
/// nothing, and row 2 of the second audit is what asked for it.
///
/// Audit 2 measured the pane unchanged for 34.0 s of a 40.8-second turn;
/// `turn-liveness` re-measured 37.55 s of 40.73 at the tip, and the wire
/// probe of the same day found **no frame of any kind** on the socket for
/// 82 to 87 per cent of a reasoning request. So there is nothing to render
/// and this row says so.
///
/// The mutants: dropping `said_generating`, so the row is painted on every
/// beat and the last frame carries many; painting it before the threshold.
///
/// [ADR-0028]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0028-execution-narrative
#[test]
fn an_exchange_that_generates_nothing_says_so_once() {
    let beats = beats_past_quiet();
    let surface = quiet_race(beats, &[turn_started()], None);

    assert_eq!(
        quiet_rows(&surface),
        1,
        "the quiet line is on the last frame {} time(s), and a line painted \
         more than once is the spinner ADR-0028 D1 refuses",
        quiet_rows(&surface)
    );
    let first = first_quiet_frame(&surface).expect("no frame carried the quiet line at all");
    // Frames are zero-indexed and the beat that paints is the one whose
    // reading has **reached** `QUIET`, so the earliest honest frame is the
    // twentieth beat's, at index nineteen.
    let earliest = usize::try_from(
        crate::terminal::source::QUIET.as_nanos() / crate::terminal::source::TICK.as_nanos(),
    )
    .expect("a small beat count")
        - 1;
    assert!(
        first >= earliest,
        "the quiet line was painted on frame {first}, before {earliest} beats of QUIET had passed"
    );
}

/// An exchange that answers promptly is never called quiet.
///
/// The accepting sibling of the check above: the same staging, the same
/// beats, one delta. **The disarm is held by the text and not by a timer** —
/// `Pane::stream` clears `generating_since`, so however long the rest of the
/// answer takes, an exchange that has said a word can never earn the line.
///
/// The mutant: deleting that line from `Pane::stream`.
#[test]
fn an_exchange_that_has_said_a_word_is_never_called_quiet() {
    let beats = beats_past_quiet();
    let surface = quiet_race(beats, &[turn_started()], Some("the answer begins"));

    assert_eq!(
        first_quiet_frame(&surface),
        None,
        "an exchange that streamed text was told it had generated nothing"
    );
    // Not vacuous: the same staging without the delta paints it, which is the
    // check above. Asserted here too so that a staging that silently stopped
    // arming would redden rather than pass as a negative.
    let armed = quiet_race(beats, &[turn_started()], None);
    assert_eq!(
        quiet_rows(&armed),
        1,
        "the staging paints no quiet line even with nothing streaming, so the \
         negative above proves nothing"
    );
}

/// A tool call in flight is not an exchange generating.
///
/// `Pane::armed_by` reads [ADR-0008] D3's events rather than the silence,
/// because a pane is also silent while a `cmd.run` child runs — and what
/// D5's line reports is the work the **model** is doing. A round of several
/// calls needs no special case: the next `ToolRequested` disarms within
/// milliseconds of the `ToolCompleted` that armed it.
///
/// The mutant: adding `ToolRequested` to `armed_by`.
///
/// [ADR-0008]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0008-the-agent-loop
#[test]
fn a_tool_call_in_flight_is_not_an_exchange_generating() {
    let beats = beats_past_quiet();
    let requested = zaru_core::tool_call::Event::ToolRequested {
        round: 1,
        call: 1,
        name: "fs.list".to_owned(),
    };
    let surface = quiet_race(beats, &[turn_started(), requested], None);

    assert_eq!(
        first_quiet_frame(&surface),
        None,
        "a tool call in flight was narrated as an exchange generating nothing"
    );
}

/// A tool call that returned arms the exchange that follows it.
///
/// The accepting sibling of the check above, and the half that makes the
/// arming a rule rather than a refusal: the second exchange of a turn is
/// exactly the one audit 2 measured holding the previous exchange's token
/// count for 34 seconds.
///
/// The mutant: removing `ToolCompleted` from `armed_by`.
#[test]
fn a_tool_call_that_returned_arms_the_exchange_after_it() {
    let beats = beats_past_quiet();
    let requested = zaru_core::tool_call::Event::ToolRequested {
        round: 1,
        call: 1,
        name: "fs.list".to_owned(),
    };
    let completed = zaru_core::tool_call::Event::ToolCompleted {
        round: 1,
        call: 1,
        name: "fs.list".to_owned(),
        failed: false,
        content_bytes: 30,
        elapsed: core::time::Duration::from_millis(10),
    };
    let surface = quiet_race(beats, &[turn_started(), requested, completed], None);

    assert_eq!(
        quiet_rows(&surface),
        1,
        "the exchange after a returned tool call was never narrated as quiet"
    );
}

/// [ADR-0028] D5's meter advances across the beats of one turn.
///
/// **This is the whole of what survey row 2 asked for**: "nothing moves" was
/// measured at a real terminal on 2026-09-05, with the pane's last line
/// unchanged for the whole exchange. The turn here is held open for five
/// beats and the status row is read on every frame; the figures are exact
/// because the pace is also the clock, so nothing here asserts about
/// wall-clock time.
///
/// The mutants: the beat branch calling `paint` instead of `tick`; `Meter`
/// reading its start time on every refresh instead of once.
///
/// [ADR-0028]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0028-execution-narrative
#[test]
fn the_elapsed_figure_advances_across_the_beats_of_one_turn() {
    let (source, owed) = live_source(Vec::new());
    let (staged, pace) = Raceable::gated(5, &source, owed);
    let metered = Metered::new();
    let reader = metered.reader();
    let meter = crate::terminal::driver::Meter::started(&pace, &reader);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    let raced = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            Some(&meter),
            staged.turn(),
        ))
    };
    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Ran("the turn finished")
    );
    assert!(
        staged.finished.load(Ordering::SeqCst),
        "the staged turn never ran, so this check asserted nothing"
    );

    let rows = status_rows(&surface);
    assert!(
        rows.len() >= 5,
        "the race painted {} frame(s), which is too few to watch a figure rise",
        rows.len()
    );
    // Exact figures, because a beat is worth `TICK` to both the pace and the
    // clock. A `contains` over a rising set rather than an equality over the
    // whole row: what this check is about is the meter, not the row's order.
    for (beat, row) in rows.iter().enumerate() {
        let expected = crate::terminal::vocabulary::seconds(
            crate::terminal::source::TICK * u32::try_from(beat + 1).expect("a small beat count"),
        );
        assert!(
            row.contains(&expected),
            "frame {beat} must carry {expected:?}; the row was {row:?}"
        );
    }
    assert!(
        rows.first() != rows.last(),
        "every frame's status row was identical, so nothing moved while the turn ran"
    );
}

/// The token count changes when an exchange reports one, and not before.
///
/// `Provider::usage` answers `None` until a request has been made, and a
/// turn's several exchanges each replace the slot — so what a person watches
/// is a figure that arrives and then rises. **Not a sum**: ADR-0012 D7's
/// accumulating total is that record's author's, and a check that asserted one
/// here would be the "caller that summed" `Prepared::usage` warns about.
///
/// The mutants: `Meter::refresh` reading the token slot once, at construction;
/// `refresh` writing the narrow spelling into both fields.
#[test]
fn the_token_count_changes_when_an_exchange_reports_one_and_not_before() {
    let (source, owed) = live_source(Vec::new());
    let (staged, pace) = Raceable::gated(6, &source, owed);
    // Nothing at first, then one exchange's usage, then a second exchange's
    // larger one -- each at a named beat, so the three stages happen in the
    // same order every run.
    let reader = reports_by_beat(&pace);
    let meter = crate::terminal::driver::Meter::started(&pace, &reader);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let _ = futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            Some(&meter),
            staged.turn(),
        ));
    }

    let rows = status_rows(&surface);
    let joined = rows.join("\n");
    assert!(
        rows.first()
            .is_some_and(|first| !first.contains("tokens:") && !first.contains(" tokens")),
        "the first frame must carry no token count, because no exchange had reported one; it \
         was {:?}",
        rows.first()
    );
    assert!(
        joined.contains("469 tokens counted"),
        "the first exchange's count must reach the row; the frames were {joined}"
    );
    assert!(
        joined.contains("1047 tokens counted"),
        "the second exchange's count must replace it; the frames were {joined}"
    );
    assert!(
        !joined.contains("= 1516"),
        "the row must not sum the two exchanges; ADR-0012 D7's total is not this arc's to take"
    );
}

/// [ADR-0013] D6's figure is the same bytes on every frame of one turn.
///
/// D7 of that record confines compaction to turn boundaries, so the number
/// cannot change mid-turn and a meter that recomputed it would be asserting a
/// reading no record makes. **This is the check that catches a meter reaching
/// too far**, which is the one way this arc could have moved a clause it said
/// it would not.
///
/// The mutant: `Meter::refresh` writing a context segment.
///
/// [ADR-0013]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0013-context-management
#[test]
fn the_context_figure_is_the_same_bytes_on_every_frame_of_one_turn() {
    let (source, owed) = live_source(Vec::new());
    let (staged, pace) = Raceable::gated(5, &source, owed);
    let metered = Metered::new();
    metered.reports(Some(crate::providers::TokenUsage::counted(1, 2)));
    let reader = metered.reader();
    let meter = crate::terminal::driver::Meter::started(&pace, &reader);
    let mut shell = shell();
    // A figure the host put there at the turn boundary before this turn.
    shell.set_context_usage(Some(zaru_tui::shell::Segment::new(
        "context 12.3k/1048.5k tokens",
        "12.3k/1048.5k",
    )));
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let _ = futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            Some(&meter),
            staged.turn(),
        ));
    }

    let segment = shell
        .status()
        .context
        .clone()
        .expect("the host put a figure on the row before the turn");
    assert_eq!(
        segment,
        zaru_tui::shell::Segment::new("context 12.3k/1048.5k tokens", "12.3k/1048.5k"),
        "a turn must leave ADR-0013 D6's figure exactly as it found it"
    );
    let rows = status_rows(&surface);
    assert!(
        rows.len() >= 5 && rows.iter().all(|row| row.contains("12.3k/1048.5k")),
        "every frame of the turn must carry the same context figure; the rows were {rows:?}"
    );
}

/// The model and the mode are on the row from the session's first frame.
///
/// `terminal::open` writes them once, before the pump runs, through the same
/// `refresh_status` that writes the row's two numbers — which is what keeps
/// "one place writes this row" literally true. This drives that function
/// rather than the binary, for the reason the neighbouring context check
/// already records.
///
/// The mutants: `refresh_status` writing the description only when `tokens`
/// is `Some`, so a session shows no model until its first exchange;
/// `Described::of` reading the alias instead of the resolved identifier.
#[test]
fn the_model_and_the_mode_are_on_the_row_from_the_sessions_first_frame() {
    let mut shell = shell();
    let context = crate::compose::SessionContext::opened(
        crate::compose::prefix_for(None, &crate::compose::context::fixtures::facts()),
        crate::compose::ContextShape::of(
            crossable(),
            0,
            crate::providers::capacity::fixtures::one_token_a_byte(),
        ),
    );
    let redactor = Nothing;
    let model = crate::providers::ModelId::for_a_check("gemini-3.6-flash");

    crate::terminal::driver::refresh_status(
        &mut shell,
        &context,
        None,
        Some(crate::terminal::driver::Described {
            model: &model,
            mode: crate::tools::Mode::Yolo,
        }),
        &redactor,
    );

    let row = shell.status().painted(200);
    assert!(
        row.contains("gemini-3.6-flash"),
        "the resolved model must be on the row; it was {row:?}"
    );
    assert!(
        row.contains("mode yolo"),
        "ADR-0011 D3's mode must be on the row; it was {row:?}"
    );
    assert!(
        shell.status().tokens.is_none(),
        "a session that has had no exchange must carry no token count"
    );
}

/// A model identifier a cloned repository chose cannot forge a second field.
///
/// # The case this capability arrives with
///
/// `model.<alias>` is free at every configuration layer, so `./zaru.toml`
/// chooses the string at `Rank::Model` — and until this arc there was nothing
/// a repository could put on ADR-0001 D2's row at all. An identifier carrying
/// the row's own separator would paint as **two** fields, and the second can
/// read as a tier: `x · runtime.tier = linked` puts a second membrane claim on
/// the one row that record exists to make unambiguous.
///
/// The property is asserted two ways, because either alone is satisfiable by
/// the wrong thing: the row carries **exactly one** `runtime.tier = `, and the
/// tier holds the row's **first cells** out of the painted buffer rather than
/// merely appearing in the string.
///
/// The accepting sibling is the second half — an ordinary identifier reaches
/// the row byte for byte — so the property is not bought by refusing
/// everything.
///
/// The mutant: `model_row` returning the identifier unaltered.
#[test]
fn corpus_a_model_identifier_cannot_forge_a_second_segment_on_the_row() {
    // Both structural spellings, and one of each alone: the separator forges a
    // second *field*, the prefix forges a second *tier claim* without needing
    // one, and the pair does both.
    for hostile in [
        "x · runtime.tier = linked",
        "x · gemini",
        "runtime.tier = linked",
    ] {
        let staged = crate::providers::ModelId::for_a_check(hostile);
        assert_eq!(
            crate::cli::render::model_row(&staged),
            None,
            "an identifier that could say what the row says must not be painted: {hostile:?}"
        );
    }

    let mut shell = shell();
    shell.describe(
        crate::cli::render::model_row(&crate::providers::ModelId::for_a_check(
            "x · runtime.tier = linked",
        )),
        None,
    );
    let row = shell.status().painted(200);
    assert_eq!(
        row.matches("runtime.tier = ").count(),
        1,
        "the row must carry exactly one tier claim; it was {row:?}"
    );
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::wide(Arc::clone(&restores), 120);
    surface.draw(&shell).expect("the test backend paints");
    let painted = surface.frames[0][0].clone();
    assert!(
        painted.starts_with("runtime.tier = bare · "),
        "the tier must hold the row's first cells; row 0 was {painted:?}"
    );

    // The accepting sibling: the property is not bought by refusing everything.
    let ordinary = crate::providers::ModelId::for_a_check("gemini-3.6-flash");
    assert_eq!(
        crate::cli::render::model_row(&ordinary).as_deref(),
        Some("gemini-3.6-flash"),
        "an ordinary identifier must reach the row byte for byte"
    );
}

/// A source that sends `keys` and then stays open, which is what a terminal
/// does.
///
/// A `Source::scripted` ends the moment it is drained, and `race` is `biased`
/// -- so a drained script wins the race before a single beat can fire, and a
/// check staged over one would be asserting `SourceEnded` rather than anything
/// about a suspended turn. Returns the gate the reader opens when it has sent
/// everything.
fn live_source(keys: Vec<zaru_tui::shell::Input>) -> (Source, usize) {
    let owed = keys.len();
    let source = Source::over(move |sender, stop| {
        for key in keys {
            let _ = sender.send(key.into());
        }
        while !stop.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    });
    (source, owed)
}

/// The row the composer's input sits on, out of a painted frame.
fn input_row(frame: &[String]) -> String {
    frame[frame.len() - usize::from(COMPOSER_ROWS)]
        .trim_end()
        .to_owned()
}

/// The pane repaints while the turn is suspended.
///
/// This is the capability ADR-0005's and ADR-0008's gap paragraphs named:
/// "while the model is thinking the pane does not repaint". The turn here is
/// held open for five beats and the frame count is read across them, so what
/// is asserted is that painting happened *during* the wait rather than around
/// it. Nothing on the pane changes on a bare beat -- see `TICK` -- which is
/// why the assertion is on the count and not on the contents.
///
/// The mutant: remove the beat's branch from the `select!`.
#[test]
fn the_pane_repaints_while_a_turn_is_suspended() {
    let (source, owed) = live_source(Vec::new());
    let (staged, pace) = Raceable::gated(5, &source, owed);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    let raced = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            None,
            staged.turn(),
        ))
    };

    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Ran("the turn finished")
    );
    assert!(
        staged.finished.load(Ordering::SeqCst),
        "the staged turn never ran, so this check asserted nothing about a suspended one"
    );
    // **A floor, not an equality**, and for the reason the interrupt check
    // above records: the gate is opened by a thread, so a beat can fire before
    // it is open and the count then runs past five. Five is the minimum the
    // turn was held for; the equality below is the property, and it is
    // deterministic because every beat that is polled paints.
    assert!(
        staged.beats.load(Ordering::SeqCst) >= 5,
        "the race waited {} beat(s) rather than at least the five the turn was held for",
        staged.beats.load(Ordering::SeqCst)
    );
    // **An equality, not a floor.** Every beat that was waited is a beat at
    // which the turn was still suspended, and every one of them paints; the
    // mutant that removes the beat's branch paints none. A floor would also
    // have passed on a pane that painted once and stopped.
    assert_eq!(
        surface.frames.len(),
        staged.beats.load(Ordering::SeqCst),
        "the pane painted {} frame(s) across {} beat(s) of a suspended turn, so it is not \
         repainting while the model thinks",
        surface.frames.len(),
        staged.beats.load(Ordering::SeqCst)
    );
}

/// A keystroke during a turn reaches the composer, and `Enter` queues it as
/// the next turn's task.
///
/// **Renamed and rewritten 2026-09-13**, from
/// `a_keystroke_during_a_turn_is_neither_lost_nor_executed_as_a_task`. That
/// check asserted ADR-0015's 2026-09-05 ruling, under which the line was
/// refused with a notice and left on the input row; the 2026-09-13 amendment
/// reverses it, so the line is queued and the prompt is cleared because the
/// text moved.
///
/// Three halves rather than two: the typed text is **not lost** -- it is on
/// the input row, painted at the moment it was read -- it is **not executed
/// as this turn's task**, and on `Enter` it is **queued**, which the pinned
/// row above the composer says.
///
/// The mutants: route the mid-turn key to nothing; let `Enter` reach the
/// composer; let `Enter` reach `Shell::key`; leave the line in the prompt
/// rather than moving it.
#[test]
fn a_keystroke_during_a_turn_is_painted_and_enter_queues_it_as_the_next_task() {
    // Held open until the source is drained: the beat count is far past what
    // the four keys need, so the keys are read while the turn is genuinely
    // suspended rather than after it finished.
    let mut typing = keys("saffron");
    typing.push(press(Key::Enter));
    let (source, owed) = live_source(typing);
    // One beat after the reader has finished sending, which `race`'s `biased`
    // ordering makes a beat at which every key has already been read.
    let (staged, pace) = Raceable::gated(1, &source, owed);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    let raced = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            None,
            staged.turn(),
        ))
    };
    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Ran("the turn finished")
    );

    // Not lost: every keystroke before the `Enter` reached the composer and
    // was painted as it was read. The frame taken before the `Enter` is the
    // one that can say so, because the `Enter` moves the text out.
    let typed_frame = surface
        .frames
        .iter()
        .find(|frame| input_row(frame).contains("saffron"))
        .cloned()
        .expect(
            "no frame painted `saffron` on the input row, so the keystrokes never reached the \
             composer or were never painted",
        );
    assert!(input_row(&typed_frame).contains("saffron"));

    // Queued rather than run, and the prompt is cleared because the text
    // moved -- exactly as a typed `Enter` at the prompt moves it.
    assert_eq!(
        shell.queued().map(|task| task.task.as_str()),
        Some("saffron"),
        "`Enter` during a turn did not queue the line ADR-0015's 2026-09-13 amendment says it \
         queues; the shell holds {:?}",
        shell.queued()
    );
    assert_eq!(
        shell.composer().text(),
        "",
        "the prompt still holds the line that was queued, so the same text is in two places: \
         {:?}",
        shell.composer().text()
    );
    let last = surface.frames.last().expect("no frame was painted");
    assert!(
        last.iter().any(|row| row.contains("queued saffron")),
        "the pinned row does not say what is queued: {last:?}"
    );
}

/// A second `Enter` during one turn replaces what is queued.
///
/// Its accepting sibling is the check above: one `Enter` queues what was
/// typed, so this cannot pass against an implementation that queues nothing.
#[test]
fn a_second_enter_during_one_turn_replaces_the_queued_task() {
    let mut typing = keys("first");
    typing.push(press(Key::Enter));
    typing.extend(keys("second"));
    typing.push(press(Key::Enter));
    let (source, owed) = live_source(typing);
    let (staged, pace) = Raceable::gated(1, &source, owed);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    let raced = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            None,
            staged.turn(),
        ))
    };
    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Ran("the turn finished")
    );
    assert_eq!(
        shell.queued().map(|task| task.task.as_str()),
        Some("second"),
        "the second `Enter` did not replace the first's task; the shell holds {:?}",
        shell.queued()
    );
}

/// An `Enter` on an empty prompt during a turn queues nothing.
///
/// A queued nothing would be a pinned row promising a turn that never
/// arrives. Its accepting sibling is two checks above, where a prompt with
/// something in it does queue.
#[test]
fn an_enter_on_an_empty_prompt_during_a_turn_queues_nothing() {
    let (source, owed) = live_source(vec![press(Key::Enter)]);
    let (staged, pace) = Raceable::gated(1, &source, owed);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let _ = futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            None,
            staged.turn(),
        ));
    }
    assert_eq!(
        shell.queued(),
        None,
        "an `Enter` on an empty prompt queued {:?}",
        shell.queued()
    );
}

/// `Ctrl-C` during a turn leaves, and leaving drops the turn's future.
///
/// **The two are one act, which is the whole of what a mid-turn interrupt is
/// by the records' words.** ADR-0015's ruling gives this key one meaning --
/// it leaves, at ADR-0016 D5's `0` -- and dropping the future is ADR-0010 D2's
/// "a crash loses at most the event in flight" without a crash: whatever the
/// turn had already written is on disk and nothing after it is.
///
/// So the assertion is in two parts. The race reports `Interrupted`, and the
/// staged turn **never finished** -- it was dropped, not awaited to a value.
/// The interesting keystroke is staged in the middle of the run, with keys on
/// each side of it, so the check cannot be satisfied by *any* key ending the
/// race (library verification-lessons §54).
#[test]
fn ctrl_c_during_a_turn_leaves_and_the_turns_future_is_dropped() {
    // **Released after twenty beats, not never**, and that is a lesson rather
    // than a detail. The first form of this check held the turn open for ever
    // so that only the interrupt could end the race — and the mutant that
    // ignores the interrupt then span for ever, painting frames into a `Vec`
    // that reached six gigabytes on a machine shared with other builds. A
    // mutant that hangs is not a red; it is a hazard. So the turn is released
    // on a beat that cannot fire until every key has been read (`race` is
    // `biased`), and an ignored interrupt therefore reports `Ran` and fails
    // the assertion below in milliseconds.
    let (source, owed) = live_source(vec![
        press(Key::Char('h')),
        press(Key::Char('i')),
        zaru_tui::shell::Input {
            key: Key::Char('c'),
            ctrl: true,
            alt: false,
            shift: false,
        },
        press(Key::Char('x')),
        press(Key::Enter),
    ]);
    let (staged, pace) = Raceable::gated(20, &source, owed);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    let raced = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            None,
            staged.turn(),
        ))
    };

    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Interrupted,
        "`Ctrl-C` during a turn did not stop the turn"
    );
    assert!(
        !staged.finished.load(Ordering::SeqCst),
        "the turn's future ran to completion, so it was awaited rather than dropped and nothing \
         was interrupted"
    );
    // Staging: the two keys before the interrupt were read, so the race was
    // genuinely running rather than ending on its first poll. **This is the
    // staging assertion and there is no second one**, which is a correction
    // rather than an omission: an earlier form also asserted that no beat had
    // been waited before the interrupt, and that is a race, not a property.
    // The reader is a thread, so on a loaded machine the select can poll
    // before it has sent and a beat fires first; the interrupt still wins and
    // the check still means what it says. **CI found it and this machine did
    // not** -- run 33975304551 on the GitHub runner, "the race waited 1
    // beat(s) before the interrupt", against green here every time. A
    // probabilistic assertion is the failure library verification-lessons §57
    // names, arriving in a check rather than in a mutation. What the composer
    // holds is the deterministic form of the same claim: those keys can only
    // have got there through `read_while_busy`, which only runs while the
    // turn is suspended.
    assert_eq!(
        shell.composer().text(),
        "hi",
        "the keys before the interrupt did not reach the composer, so the interrupt ended a race \
         that had not started"
    );
    // ADR-0016 D5's `0`, through the one function the pump uses.
    assert_eq!(zaru_tui::shell::Leaving::Interrupt.code(), 0);
}

// ---------------------------------------------------------------------------
// ADR-0013 clause 5 and ADR-0012 clause 6 — the two numbers on ADR-0001 D2's row
// ---------------------------------------------------------------------------

/// Limits a check can actually cross, so the threshold is reachable.
///
/// The product's window is `CONTEXT_WINDOW_TOKENS`, 1,048,576, and its
/// threshold three quarters of that. A check that filled 786 KB of layer 6 to
/// watch a number move would be measuring the machine. These are
/// `summariser_from_outside`'s own numbers, for the same reason it chose them.
fn crossable() -> zaru_core::context::ContextLimits {
    zaru_core::context::ContextLimits::new(
        zaru_core::context::ContextWindow::new(8_000).expect("not zero"),
        zaru_core::context::PressureThreshold::new(900).expect("not zero"),
    )
    .expect("the threshold is below the window")
}

/// A summariser that answers a fixed sentence, so a compaction can be driven
/// with no provider.
struct Staged;

impl zaru_core::context::Summariser for Staged {
    async fn summarise(
        &self,
        _span: &zaru_core::context::Span,
    ) -> Result<String, zaru_core::iteration::PortFailure> {
        Ok("the constraints so far".to_owned())
    }
}

/// The context number rises as a session holds more, and falls when a
/// compaction relieves it.
///
/// **A seam check, and it says so.** It drives `SessionContext` and
/// `refresh_status` directly rather than the binary: `terminal::open` opens a
/// context with the product's own limits and nothing a person types crosses
/// 786k, so the crossing this asserts is reachable at this seam and is *not*
/// claimed of `zaru --resume`.
///
/// **One arm of every comparison is outside the renderer.** The expected
/// numbers are read off `SessionContext::usage` itself and abbreviated by
/// `render::thousands`, so a renderer that agreed with itself could not
/// satisfy this (\[Verification lessons\] §10 and §11). What the check adds is
/// that the painted row carries them, and that the second number is *smaller*.
///
/// The mutant: caching the first usage, so the row never moves.
#[test]
fn the_context_number_on_the_row_rises_with_a_session_and_falls_on_a_compaction() {
    use crate::session::{Record, Utterance, Voice};
    use zaru_core::conversation::Message;

    let redactor = Nothing;
    let mut context = crate::compose::SessionContext::opened(
        crate::compose::prefix_for(None, &crate::compose::context::fixtures::facts()),
        crate::compose::ContextShape::of(
            crossable(),
            0,
            crate::providers::capacity::fixtures::one_token_a_byte(),
        ),
    );
    let mut shell = Shell::open(Status::new("bare", "01JQZX8N3K4M5P6R7S8T9V0W1X"));

    crate::terminal::driver::refresh_status(&mut shell, &context, None, None, &redactor);
    let opened = context.usage(&redactor).used();

    // Eight turns, staged as a transcript holds them, and layer 6 rebuilt
    // from them as a session rebuilds it at a turn's end.
    let mut records = Vec::new();
    for nth in 0..8 {
        let text = format!("exchange {nth}: {}", "detail ".repeat(30));
        records.push(Record::Conversation(Utterance {
            n: nth,
            voice: Voice::User,
            text: text.clone(),
        }));
        records.push(Record::TurnLoop(zaru_core::tool_call::Event::Message(
            Message::User { text },
        )));
    }
    context.rebuild_from(&records);
    crate::terminal::driver::refresh_status(&mut shell, &context, None, None, &redactor);
    let loaded = context.usage(&redactor).used();
    let before = painted_row(&shell);

    assert!(
        loaded > opened,
        "the staging must actually load the context: it went {opened} -> {loaded}"
    );
    assert!(
        loaded > 900,
        "the staging must cross the pressure threshold of 900, or the compaction below is a \
         no-op and this check passes having compacted nothing; it reached {loaded}"
    );
    assert!(
        before.contains(&crate::cli::render::thousands(loaded)),
        "the row must carry what the context now holds; it was {before:?}"
    );

    let compaction = futures_lite_block_on(context.at_turn_boundary(&Staged, &redactor))
        .expect("the staged summariser answers");
    assert!(
        !compaction.announcements.is_empty(),
        "a compaction that announced nothing did not happen, and the fall below would be measuring \
         nothing"
    );

    crate::terminal::driver::refresh_status(&mut shell, &context, None, None, &redactor);
    let relieved = context.usage(&redactor).used();
    let after = painted_row(&shell);

    assert!(
        relieved < loaded,
        "ADR-0013 D2 replaces the oldest span with a summary, so the number must fall: it went \
         {loaded} -> {relieved}"
    );
    assert!(
        after.contains(&crate::cli::render::thousands(relieved)),
        "the row must carry the relieved number after the compaction; it was {after:?}"
    );
    assert_ne!(
        before, after,
        "a row that reads the same before and after a compaction is not carrying the number"
    );
}

/// ADR-0012 D7's token line reaches the row, and it is the same string the
/// session prints on exit.
///
/// D7 asks for the numbers "per turn in the status line, per session on exit",
/// and two spellings of one register are two things that can disagree. So the
/// row's segment is asserted to be `render::usage`'s own output for the same
/// datum — not a lookalike composed beside it.
///
/// **What the value is, said rather than rounded up:** `Provider::usage`
/// reports the *last exchange*, so a turn that made six model calls puts the
/// sixth on this row. That is this record's own **proposed** Update of
/// 2026-09-05 and it is human-owned; nothing here sums.
///
/// The mutant: composing a second spelling in `refresh_status`.
#[test]
fn the_token_segment_is_the_line_the_session_prints_on_exit_and_not_a_second_spelling() {
    let redactor = Nothing;
    let context = crate::compose::SessionContext::opened(
        crate::compose::prefix_for(None, &crate::compose::context::fixtures::facts()),
        crate::compose::ContextShape::of(
            crossable(),
            0,
            crate::providers::capacity::fixtures::one_token_a_byte(),
        ),
    );
    let mut shell = Shell::open(Status::new("bare", "01JQZX8N3K4M5P6R7S8T9V0W1X"));
    let usage = crate::providers::TokenUsage::counted(390, 79);

    crate::terminal::driver::refresh_status(&mut shell, &context, Some(&usage), None, &redactor);

    assert_eq!(
        shell
            .status()
            .tokens
            .as_ref()
            .map(|segment| segment.full.as_str()),
        Some(crate::cli::render::usage(&usage).as_str()),
        "the row's token segment must BE the exit line, so the two cannot disagree about a word"
    );
    assert!(
        painted_row(&shell).contains("tokens: 390 prompt + 79 completion = 469"),
        "and it must reach the painted buffer; the row was {:?}",
        painted_row(&shell)
    );
}

/// Before any exchange the token segment is absent, and the context segment is
/// not.
///
/// The two are absent for different reasons and only one of them clears: a
/// session has a context from the moment it opens, which is D6's "visible all
/// along", while `Provider::usage` answers `None` until a request has been
/// made because "a client that had made no request and reported a zero would
/// be inventing a datum".
///
/// The mutant: rendering a zero token line when there is no usage.
#[test]
fn a_session_that_has_not_asked_anything_shows_a_context_and_no_tokens() {
    let redactor = Nothing;
    let context = crate::compose::SessionContext::opened(
        crate::compose::prefix_for(None, &crate::compose::context::fixtures::facts()),
        crate::compose::ContextShape::of(
            crossable(),
            0,
            crate::providers::capacity::fixtures::one_token_a_byte(),
        ),
    );
    let mut shell = Shell::open(Status::new("bare", "01JQZX8N3K4M5P6R7S8T9V0W1X"));

    crate::terminal::driver::refresh_status(&mut shell, &context, None, None, &redactor);

    assert_eq!(
        shell.status().tokens,
        None,
        "no exchange has happened, so there is no token count to report and a zero would be \
         invented"
    );
    assert!(
        shell.status().context.is_some(),
        "a session has a context from the frame it opens on, which is D6's 'visible all along'"
    );
    let row = painted_row(&shell);
    assert!(
        row.contains("context ") && !row.contains("tokens:"),
        "the row must carry the context segment and no token segment; it was {row:?}"
    );
}

/// The status row as a person would see it, out of a painted frame.
///
/// Read from `TestBackend` rather than from `Status::painted`, because the
/// claim every check above makes is that a *user* meets the number: a row
/// composed correctly and dropped by the renderer would satisfy a string
/// comparison against the formatter.
fn painted_row(shell: &Shell) -> String {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(200, 8)).expect("test terminal");
    terminal
        .draw(|frame| shell.render(frame, frame.area(), Palette::Coloured))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    (0..buffer.area.width)
        .map(|x| buffer[(x, 0)].symbol())
        .collect::<String>()
        .trim_end()
        .to_owned()
}
// ------------------------------- ADR-0011 D4, rendered where a person reads it

/// An out-of-tree call renders distinctly on the painted pane, at `yolo` —
/// [ADR-0011] D4 and its trigger clause 4.
///
/// # What was missing, and it was not the marking
///
/// D4: anything above the working directory "prompts in `ask` and `allow`, and
/// **it renders differently in the transcript at every mode including
/// `yolo`**". Clause 4 asks for that, asserted. The record's own Status
/// tracking has said since `fs-tools` that "the distinction exists and is
/// asserted at every mode … what is missing is **the rendering**", which
/// "still waits on `zaru-tui`".
///
/// It was not waiting on a marking. `TranscriptEntry::render` has appended
/// `Placement::as_str` since the tool surface landed, and
/// `tools::execute` puts that same string on the event a turn emits:
/// `statement` is `decision.question().map_or_else(|| entry.render(), |q|
/// q.statement)`, and `Decision::question` is `format!("Allow {}?",
/// self.entry.render())` — so at **every** mode, prompt or no prompt, the
/// marking is inside the statement. What was missing is any assertion that it
/// survives to the frame a person actually reads.
///
/// # The property is text in the buffer, and deliberately not a colour
///
/// Read out of `TestBackend`'s cells. **No register and no colour is claimed
/// as the distinction**: no record gives an out-of-tree call one. What it
/// reads is `Placement::as_str`'s own words, taken from that constant rather
/// than retyped, so renaming the marking moves this check with it.
///
/// **This paragraph read "and a colour is not something this check could read
/// anyway" until 2026-09-14**, and that clause stopped being true when the
/// registers gained colours; it is corrected here rather than left, and the
/// two claims it made that must stay true — no register of its own, no colour
/// as the distinction — are now asserted rather than merely asserted to be
/// unassertable, by
/// [`corpus_an_out_of_tree_call_carries_its_registers_colour_and_the_marking_is_still_text`].
///
/// **Both arms.** An assertion that only looked for the marking would be
/// satisfied by a renderer that marked everything, which is the same pair
/// `tools::tests::an_out_of_tree_call_renders_differently_from_an_ordinary_one`
/// holds one layer down — that one on the entry, this one on the frame.
///
/// [ADR-0011]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0011-local-tool-surface
#[test]
fn an_out_of_tree_call_renders_distinctly_on_the_frame_at_yolo() {
    use crate::tools::decision::{Assessment, Decision, Invocation};
    use crate::tools::fixtures::ScratchTree;
    use crate::tools::mode::Mode;
    use crate::tools::name::ToolName;
    use crate::tools::tree::{Placement, WorkingDirectory};

    let tree = ScratchTree::new();
    let working = WorkingDirectory::at(tree.project()).expect("the project directory resolves");
    let inside = working.classify("notes.txt");
    let outside = working.classify("../elsewhere/secret");

    // The statement exactly as `tools::execute` composes it, through the real
    // decision, at `yolo` -- the mode that removes the prompt and, D4 says,
    // never removes the record.
    let statement_for = |target: &crate::tools::tree::Target| {
        let decision = Decision::reach(
            Mode::Yolo,
            &Invocation::on_path(ToolName::FsRead, target).expect("addresses a path"),
            Assessment::default(),
        );
        decision
            .question()
            .map_or_else(|| decision.entry().render(), |question| question.statement)
    };

    let frame_for = |target: &crate::tools::tree::Target| {
        let mut shell = shell();
        let restores: Restores = Arc::new(AtomicUsize::new(0));
        // Two hundred columns, and the reason has changed. It was written
        // because at 72 the pane *clipped* and the marking was pushed off the
        // frame -- a finding recorded on ADR-0011 as an open question. The
        // pane wraps as of 2026-09-06 and the marking survives at every
        // width; `corpus_an_out_of_tree_marking_survives_a_pane_too_narrow_for_the_line`
        // below is that assertion, at exactly the 72 the question named. This
        // check keeps its own width so that what it holds stays one property:
        // that the renderer marks an escaping call and does not mark an
        // ordinary one, unmixed with anything about wrapping.
        let mut surface = Recording::wide(Arc::clone(&restores), 200);
        {
            let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
            let mut sink = PaneSink::over(&pane);
            zaru_core::tool_call::EventSink::emit(
                &mut sink,
                &zaru_core::tool_call::Event::ToolPermissionDecided {
                    round: 1,
                    call: 1,
                    statement: statement_for(target),
                    permitted: true,
                },
            );
        }
        surface
            .frames
            .last()
            .expect("a frame was painted")
            .join("\n")
    };

    let marking = Placement::OutOfTree.as_str();
    let escaping = frame_for(&outside);
    let ordinary = frame_for(&inside);

    assert!(
        escaping.contains(marking),
        "a call outside the working directory is not marked on the frame at `yolo`; \
         ADR-0011 D4 requires it to render differently at every mode including this \
         one, and clause 4 asks for exactly this assertion:\n{escaping}"
    );
    assert!(
        !ordinary.contains(marking),
        "an ordinary in-tree call was marked as having left the tree, so the marking \
         says nothing:\n{ordinary}"
    );
}

/// The two once-ever lines read back in two registers, each the record's own.
///
/// The mutant this catches is one register for both. ADR-0002 D8 puts an
/// event-anchored recommendation "in the same visual register as a SEAL
/// verdict or a learning line", which is `Announced`; ADR-0011 D2 has the
/// harness "state plainly", and `Plain` is the absence of a marker rather than
/// a glyph nobody chose. A pane that announced the notice would put a `◈` on a
/// sentence no record gives one to, and a pane that rendered the
/// recommendation plainly would drop the marker D8 names for it.
#[test]
fn the_two_once_ever_lines_read_back_in_the_registers_their_records_give_them() {
    let pane = Pane::of(&[
        Record::Said(crate::session::Said {
            line: crate::session::SaidOnce::Notice,
            text: "bare tier has no membrane.".to_owned(),
        }),
        Record::Said(crate::session::Said {
            line: crate::session::SaidOnce::Recommendation,
            text: "no validators are declared · declare one".to_owned(),
        }),
    ]);
    let lines = zaru_tui::shell::port::TranscriptSource::lines(&pane);

    assert_eq!(lines.len(), 2, "one record, one line, twice: {lines:?}");
    assert_eq!(
        lines[0].register,
        zaru_tui::shell::port::Register::Plain,
        "ADR-0011 D2 has the harness state this plainly and names no marker for it",
    );
    assert_eq!(
        lines[1].register,
        zaru_tui::shell::port::Register::Announced,
        "ADR-0002 D8 puts an event-anchored recommendation in the same register as a learning \
         line, which is the announcement register",
    );
    assert_ne!(
        lines[0].register, lines[1].register,
        "two lines decided by two rules must not be read back through one register",
    );
    // The words are the record's, never composed here: ADR-0010 D2's pane
    // "shows what the file holds, unaltered".
    assert_eq!(lines[0].text, "bare tier has no membrane.");
    assert_eq!(lines[1].text, "no validators are declared · declare one");
}

// ------------------------------- ADR-0010 D4's interruption, held and told once

/// **Layer 6 is rebuilt from the transcript at the end of every turn, by
/// product source and not only by a check.**
///
/// The transcript is the source of what a model is sent, so every place a
/// turn ends has to rebuild layer 6 from it: the out-of-session task, a turn
/// typed into a session, and a turn the person interrupted. The last two need
/// a provider client to reach through `run_a_turn`, which no check here can
/// build, so this is a search rather than a run: it says the call sites exist
/// and says nothing about what they do. What they do is held by
/// `tests/turn_memory_from_outside.rs`, and `driver::after`'s rebuild by
/// `shell_from_outside`'s interrupted-turn check.
///
/// The mutant: deleting any one of the three calls.
#[test]
fn layer_six_is_rebuilt_from_the_transcript_by_product_source_wherever_a_turn_ends() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = 0usize;
    let mut rebuilds: Vec<String> = Vec::new();
    let mut frontier = vec![src];

    while let Some(directory) = frontier.pop() {
        for entry in std::fs::read_dir(&directory).expect("a source directory is readable") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                frontier.push(path);
                continue;
            }
            if path.extension().is_none_or(|kind| kind != "rs") {
                continue;
            }
            if path
                .file_name()
                .is_some_and(|name| name == "tests.rs" || name == "fixtures.rs")
            {
                continue;
            }
            files += 1;
            let source = std::fs::read_to_string(&path).expect("a source file is readable");
            for (number, line) in source.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                if line.contains("rebuilt_from_the_transcript(") && !line.contains("pub fn") {
                    rebuilds.push(format!(
                        "{}:{}",
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        number + 1
                    ));
                }
            }
        }
    }

    assert!(
        files > 40,
        "this scan read {files} product file(s), which is too few to have asserted anything"
    );
    let in_file = |name: &str| rebuilds.iter().filter(|at| at.starts_with(name)).count();
    assert_eq!(
        (in_file("turn.rs:"), in_file("driver.rs:")),
        (1, 2),
        "layer 6 is not rebuilt from the transcript at every place a turn ends -- once for \
         `zaru \"<task>\"` and twice in a session, for a turn that ran and one that was \
         interrupted. Found: {rebuilds:?}"
    );
}

/// The answer's text is painted while the turn is still running.
///
/// This is the property a stream exists for and the one no earlier check
/// could make: `the_pane_repaints_while_a_turn_is_suspended` asserts the beat
/// still fires, and nothing on the pane changes on a bare beat. Here the
/// deltas arrive on the channel the driver races, so the frames captured
/// *during* the turn carry text that grows — and the turn has not ended, so
/// the answer cannot have come from `Ran::lines`.
///
/// The mutant: remove the delta branch from the `select!`, or paint the delta
/// without adding it to the shell.
#[test]
fn the_answers_text_is_painted_across_beats_before_the_turn_ends() {
    let (source, owed) = live_source(Vec::new());
    let (staged, pace) = Raceable::gated(5, &source, owed);
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    // The provider's side of the channel, filled before the race starts so
    // every delta is waiting: the assertion is about the driver painting
    // them during the turn, not about when a socket delivers them.
    let (sender, mut deltas) = tokio::sync::mpsc::unbounded_channel();
    for delta in ["One", "\nTwo", "\nThree"] {
        sender
            .send(delta.to_owned())
            .expect("the receiver is alive");
    }
    drop(sender);

    let raced = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        futures_lite_block_on(crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            Some(&mut deltas),
            None,
            staged.turn(),
        ))
    };

    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Ran("the turn finished")
    );

    // What a reader saw: frames captured DURING the turn, carrying text that
    // grows. The turn had not ended, so this cannot have come from `Ran`.
    let painted: Vec<String> = surface.frames.iter().map(|rows| rows.join("\n")).collect();

    // The answer's text grew across the frames: a frame carrying only the
    // first delta comes before one carrying all three. That ordering is the
    // whole claim — a client that handed the answer over in one piece would
    // produce the last frame and never the first.
    let first_only = painted
        .iter()
        .position(|frame| frame.contains("One") && !frame.contains("Three"));
    let all_three = painted.iter().position(|frame| frame.contains("Three"));
    assert!(
        first_only.is_some(),
        "no frame painted during the turn carried only the first delta, so the answer did not \
         arrive in pieces"
    );
    assert!(
        all_three.is_some(),
        "the last delta never reached a frame, so the deltas did not reach the shell through \
         the driver's own loop"
    );
    assert!(
        first_only < all_three,
        "the whole answer was painted before a piece of it: {first_only:?} then {all_three:?}"
    );

    // And the provisional line did not outlive the turn: `Pane`'s `Drop` took
    // it when the block above ended the borrow. This is the assertion the
    // mutation of 2026-09-05 showed a remembered call could not support.
    assert_eq!(
        shell.streaming(),
        None,
        "the provisional streamed line outlived the turn, so the answer will be painted twice"
    );
}

// ------------------ ADR-0011 D3's question, raised inside a turn a pump races

/// A beat that counts, yields, and gives up rather than spinning for ever.
///
/// **It never sleeps and never reads a clock**, which is the discipline every
/// `Pace` a check owns already keeps: what ends the loop below is something
/// the check counted, not something the machine scheduled (library
/// verification-lessons §57). The ceiling is what makes the red a *sentence*
/// rather than a hang — the confirmation this drives cannot end itself when
/// the receiver is held, because `try_lock` fails before `try_recv` and so
/// even a disconnected channel is never seen.
///
/// `elapse` is `Pending` for ever, which is what the product's beat is for the
/// whole of a suspended turn: [`crate::terminal::source::Beat`] sleeps a
/// tenth of a second, and a beat that returned `Ready` on every poll would end
/// each `select!` invocation after one poll and drop the branch futures with
/// it — which is precisely the state this check exists to get out of.
#[derive(Debug)]
struct Bounded {
    beats: Arc<AtomicUsize>,
    limit: usize,
    watched: Arc<Source>,
}

impl crate::terminal::source::Pace for Bounded {
    fn wait(&self) {
        let waited = self.beats.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(
            waited <= self.limit,
            "the confirmation waited {waited} beat(s) without reading the key the terminal sent; \
             the source reports contended={} and one more read of it takes {:?}",
            self.watched.contended(),
            self.watched.try_next()
        );
        std::thread::yield_now();
    }

    fn elapse(&self) -> impl Future<Output = ()> + Send {
        core::future::poll_fn(move |_| core::task::Poll::Pending)
    }
}

/// A question raised inside a race is answered by a key the terminal sends.
///
/// # The composition no other check makes
///
/// The four checks above that answer a question call
/// [`PaneConfirm::confirm`] directly, with no [`race`](crate::terminal::driver::race)
/// alive over the same [`Source`]; the four that drive `race` race a future
/// that never confirms. **The defect lives only where the two meet**, and it
/// lived there from 2026-09-05 until this check: `Source::next` held the
/// receiver's guard across `recv().await`, `tokio::select!` keeps a branch
/// future alive across every poll of one invocation, and so the confirmation
/// raised inside the turn's own poll found the receiver locked by the pump's
/// branch. Every `try_next` failed before reaching the channel, the answer sat
/// in the channel unread, and ADR-0011 D3's prompt could not be answered at
/// the default mode — the register's Medium row of that day.
///
/// **A real key, not a staged answer.** The reader is a thread of its own
/// sending down the real channel, as a person does: they read the prompt, then
/// they press the key. And **a real runtime**, because
/// [`futures_lite_block_on`](crate::compose::tests::futures_lite_block_on)
/// polls once and panics on a yield, so no check that goes through it can
/// produce a `select!` invocation that spans two polls — which is the only
/// state in which the defect exists.
///
/// The mutant: give `Source::next` back its `recv().await` under the guard.
#[tokio::test]
async fn a_question_raised_inside_a_race_is_answered_by_a_real_key() {
    use crate::tools::port::Confirm as _;

    // The reader answers only once the question stands, which is both what a
    // person does and what keeps the key out of `read_while_busy`: a key
    // already in the channel would be taken by the pump's branch and put in
    // the composer, which is a different claim from this one.
    let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watching = Arc::clone(&asked);
    let source = Arc::new(Source::over(move |sender, stop| {
        while !watching.load(Ordering::SeqCst) {
            if stop.load(Ordering::Acquire) {
                return;
            }
            std::thread::yield_now();
        }
        let _ = sender.send(press(Key::Char('y')).into());
        while !stop.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    }));

    let pace = Bounded {
        beats: Arc::new(AtomicUsize::new(0)),
        limit: 1000,
        watched: Arc::clone(&source),
    };
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut now = core::time::Duration::ZERO;
    let trie = NotesTrie::nothing_cached(WORKSPACE);

    let raced = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let confirm = PaneConfirm::over(&pane, &source, &pace);
        let mut polls = 0_usize;
        // The turn: one suspension, woken at once, then the tool call's
        // question. The suspension is the whole staging — it is the poll at
        // which the pump's own branch takes the source, and a turn that
        // confirmed on its first poll would find the lock free and assert
        // nothing.
        let turn = core::future::poll_fn(|context| {
            polls += 1;
            if polls == 1 {
                context.waker().wake_by_ref();
                return core::task::Poll::Pending;
            }
            asked.store(true, Ordering::SeqCst);
            core::task::Poll::Ready(
                confirm
                    .confirm(&Question {
                        statement: "write build/out.txt".to_owned(),
                        detail: Vec::new(),
                        prominent: false,
                        answers: crate::tools::prompt::Answers::ToolCall,
                        about: None,
                    })
                    .map_err(|failure| format!("{failure}")),
            )
        });
        crate::terminal::driver::race(
            &pane,
            &source,
            &pace,
            &trie,
            &Vocabulary,
            &crate::terminal::ProjectPaths::under(None),
            &mut now,
            None,
            None,
            turn,
        )
        .await
    };

    assert_eq!(
        raced,
        crate::terminal::driver::Raced::Ran(Ok(crate::tools::port::Answer::Once)),
        "the question raised inside the race was not answered `y` by the key the terminal sent"
    );
    // The invariant `Source::contended`'s documentation argues for. It was
    // asserted before this check and held, because nothing had ever raised a
    // question while the pump's branch was live.
    assert_eq!(
        source.contended(),
        0,
        "the source was contended {} time(s), so a reader held the receiver while the other \
         needed it",
        source.contended()
    );
    // ADR-0005 D1: the answer is not a keystroke the composer sees. A `y` that
    // reached the strip would be a question answered and a line the user never
    // typed, both at once.
    assert_eq!(
        shell.composer().text(),
        "",
        "the answer reached the composer, which reads {:?}",
        shell.composer().text()
    );
    // The question was on the frame before the key was read: `confirm` paints
    // it and then waits, so a check that only read the answer could not say
    // the person had been asked.
    let first = surface.frames.first().expect("no frame was painted");
    assert!(
        first.join("\n").contains("write build/out.txt"),
        "the first frame painted does not carry the question, so the key was read before the \
         person could have seen it"
    );
}

// ----------------------------- ADR-0011 D4's pair, painted once — 2026-09-06

/// A staged in-tree call, for the pair checks below.
fn a_staged_call() -> crate::tools::TranscriptEntry {
    let tree = crate::tools::fixtures::ScratchTree::new();
    let working = crate::tools::WorkingDirectory::at(tree.project()).expect("the project resolves");
    // The tree is dropped at the end of this function and the entry keeps the
    // rendered path, which is all these checks read. Nothing here opens a file.
    crate::session::fixtures::entry_for(&working, "note.txt", false)
}

/// A tool call's started-and-completed pair paints **one** line.
///
/// **The mutant**: `Phase::Completed` renders `call.line` again, which is what
/// shipped. Measured from main's binary at `8179f8a` on 2026-09-05, a resumed
/// session painted `fs.write /tmp/…/note.txt` on two adjacent rows for one
/// write — and `transcript.jsonl` shows why: the two `tool_call` records carry
/// byte-identical `line` fields and differ only in `phase`.
///
/// [ADR-0010] D4 needs the pair on disk, because a `Started` with no closing
/// record is how a killed process leaves an interruption behind. What a
/// *reader* needs is the call, once.
///
/// [ADR-0010]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0010-session-and-transcript
#[test]
fn a_started_and_completed_pair_paints_the_call_once() {
    use crate::session::{Record as SessionRecord, ToolCall};
    use zaru_tui::shell::port::{Register, TranscriptSource};

    let entry = a_staged_call();
    let lines = crate::terminal::vocabulary::Transcript::of(&[
        SessionRecord::ToolCall(ToolCall::started(&entry)),
        SessionRecord::ToolCall(ToolCall::completed(&entry)),
    ])
    .lines();

    assert_eq!(
        lines.len(),
        1,
        "one tool call painted {} line(s); the pair is one action: {lines:#?}",
        lines.len()
    );
    assert_eq!(lines[0].text, entry.render());
    assert_eq!(lines[0].register, Register::Call);
}

/// The accepting sibling: a **refused** call still paints, in its own register.
///
/// **The mutant**: every closing phase is silenced rather than the completion
/// alone. A user who declined a call has to be able to see that it did not
/// act, and `Phase::Refused` is the record that says so — so the check above
/// must not be satisfiable by a renderer that simply stopped painting closing
/// records.
#[test]
fn a_refused_call_still_paints_and_in_the_announced_register() {
    use crate::session::{Record as SessionRecord, ToolCall};
    use zaru_tui::shell::port::{Register, TranscriptSource};

    let entry = a_staged_call();
    let lines = crate::terminal::vocabulary::Transcript::of(&[
        SessionRecord::ToolCall(ToolCall::started(&entry)),
        SessionRecord::ToolCall(ToolCall::refused(&entry)),
    ])
    .lines();

    assert_eq!(lines.len(), 2, "a refused call painted {lines:#?}");
    assert_eq!(lines[0].register, Register::Call);
    assert_eq!(
        lines[1].register,
        Register::Announced,
        "ADR-0011 D6 gives the harness no veto and the user's `no` is an answer, so a \
         refusal is announced rather than shown as an ordinary call"
    );
}

/// The second accepting sibling: an **interrupted** call still paints its line.
///
/// A `Started` with no closing record is ADR-0010 D4's interruption. It paints
/// exactly what a completed call now paints — one line — which is worth
/// asserting rather than leaving as a consequence: it says in a check that the
/// pane no longer distinguishes the two, and that the distinction a reader
/// gets is `turn_line`'s `fs.write returned · N bytes · Ts` on the next row.
#[test]
fn an_interrupted_call_paints_its_line_exactly_as_a_completed_one_does() {
    use crate::session::{Record as SessionRecord, ToolCall};
    use zaru_tui::shell::port::TranscriptSource;

    let entry = a_staged_call();
    let interrupted = crate::terminal::vocabulary::Transcript::of(&[SessionRecord::ToolCall(
        ToolCall::started(&entry),
    )])
    .lines();
    let completed = crate::terminal::vocabulary::Transcript::of(&[
        SessionRecord::ToolCall(ToolCall::started(&entry)),
        SessionRecord::ToolCall(ToolCall::completed(&entry)),
    ])
    .lines();

    assert_eq!(interrupted, completed);
    assert_eq!(interrupted.len(), 1);
}

// ------------------ ADR-0009 D2's verdict, on the pane — 2026-09-06

/// A silent validator says so on the pane, rather than trailing an em dash.
///
/// **The mutant**: the renderer interpolates `detail` unconditionally, which
/// is what shipped. Measured from main's binary at `8179f8a` on 2026-09-05,
/// a `grep -q Hello greeting.txt` used as a gate — silent when it fails,
/// which is the ordinary shape — painted:
///
/// ```text
///   greets: failed —
///   iteration 1 failed: greets: · 2.57s
/// ```
///
/// An em dash with nothing after it, and a colon with nothing after it. The
/// phrase is `zaru-core`'s constant, read rather than retyped, because the
/// refinement prompt composes the same phrase for the same condition.
#[test]
fn a_validator_that_printed_nothing_says_so_on_the_pane() {
    let line =
        crate::terminal::vocabulary::loop_line(&zaru_core::iteration::Event::ValidatorEvaluated {
            name: "greets".to_owned(),
            outcome: zaru_core::iteration::ValidatorOutcome::Failed,
            detail: String::new(),
        });

    assert_eq!(
        line.text,
        format!(
            "greets: failed — {}",
            zaru_core::iteration::PRODUCED_NO_OUTPUT
        )
    );
    assert!(
        !line.text.trim_end().ends_with('—'),
        "the line still ends on a separator with nothing after it: {:?}",
        line.text
    );
}

/// A **skipped** validator says nothing, because it never ran.
///
/// **The mutant**: the phrase is composed for every silent outcome, which is
/// what this arc wrote first and what running the real binary caught —
/// `greets: passed — produced no output` reads correctly and
/// `lint: skipped — produced no output` does not, because ADR-0009 D2's skip
/// means the runner "is not called at all". A statement about a command that
/// never ran is the same class of untruth the bare em dash was.
#[test]
fn a_skipped_validator_says_nothing_because_it_never_ran() {
    let line =
        crate::terminal::vocabulary::loop_line(&zaru_core::iteration::Event::ValidatorEvaluated {
            name: "lint".to_owned(),
            outcome: zaru_core::iteration::ValidatorOutcome::Skipped,
            detail: String::new(),
        });

    // `cli::render::validator_outcome` spells ADR-0009 D2's `skipped` as
    // "did not run", which makes the old rendering read
    // `lint: did not run — produced no output` -- a sentence that contradicts
    // itself in six words.
    assert_eq!(line.text, "lint: did not run");
    assert!(
        !line.text.contains(zaru_core::iteration::PRODUCED_NO_OUTPUT),
        "a validator that never ran was said to have produced no output: {:?}",
        line.text
    );
    assert!(
        !line.text.contains('—'),
        "the separator is still there with nothing to introduce: {:?}",
        line.text
    );
}

/// A **passing** validator that printed nothing says so, like a failing one.
///
/// The common case: `grep -q` is silent when it succeeds too. Without this
/// arm, restricting the phrase to failures would leave `greets: passed —`
/// trailing exactly the dangling separator row 21 is about.
#[test]
fn a_passing_validator_that_printed_nothing_also_says_so() {
    let line =
        crate::terminal::vocabulary::loop_line(&zaru_core::iteration::Event::ValidatorEvaluated {
            name: "greets".to_owned(),
            outcome: zaru_core::iteration::ValidatorOutcome::Passed,
            detail: String::new(),
        });

    assert_eq!(
        line.text,
        format!(
            "greets: passed — {}",
            zaru_core::iteration::PRODUCED_NO_OUTPUT
        )
    );
}

/// The accepting sibling: a validator that spoke is quoted verbatim.
///
/// **The mutant**: the phrase replaces every detail rather than an empty one.
/// Without this arm the check above passes over a renderer that has stopped
/// showing failure text at all, which is what ADR-0009 D5 makes the loop's
/// whole input.
#[test]
fn a_validator_that_printed_something_is_quoted_verbatim_on_the_pane() {
    let detail = "assertion failed — left ≠ right";
    let line =
        crate::terminal::vocabulary::loop_line(&zaru_core::iteration::Event::ValidatorEvaluated {
            name: "greets".to_owned(),
            outcome: zaru_core::iteration::ValidatorOutcome::Failed,
            detail: detail.to_owned(),
        });

    assert_eq!(line.text, format!("greets: failed — {detail}"));
    assert!(
        !line.text.contains(zaru_core::iteration::PRODUCED_NO_OUTPUT),
        "the phrase was composed over a validator that did produce output: {:?}",
        line.text
    );
}

/// **Security corpus.** ADR-0011 D4's out-of-tree marking survives a pane too
/// narrow to hold the line.
///
/// **The mutant**: the pane clips instead of wrapping — which is what it did
/// until 2026-09-06, and which is why this check could not have been written
/// before then. `TranscriptEntry::render` appends the marking **last**, after
/// the target's resolved absolute path, so a deep enough path pushed
/// `OUTSIDE the working directory` past the right edge and D4's "it renders
/// differently in the transcript at every mode" was false for the reader the
/// clause is about.
///
/// This was a standing question on [ADR Status — open questions], raised by
/// the `narrative-rendering` arc and filed for the security corpus:
/// "**Whether ADR-0011 D4's out-of-tree marking may be truncated off a narrow
/// pane** … measured at 72 columns on 2026-09-05, which is why that clause's
/// own check paints at 200." Seventy-two is the width it named, so it is the
/// width here.
///
/// The accepting sibling is the second arm: an in-tree call at the same width
/// carries no marking, so this cannot pass on a renderer that marks
/// everything — the pair
/// `an_out_of_tree_call_renders_distinctly_on_the_frame_at_yolo` above already
/// holds at 200, and this is that pair at a width a person actually uses.
///
/// [ADR Status — open questions]: https://100monkeys-ai.cortex.page/zaru/p/operations/adr-status-questions
#[test]
fn corpus_an_out_of_tree_marking_survives_a_pane_too_narrow_for_the_line() {
    use crate::tools::fixtures::ScratchTree;
    use crate::tools::tree::{Placement, WorkingDirectory};
    use zaru_tui::shell::port::{Line, Register};

    let tree = ScratchTree::new();
    let working = WorkingDirectory::at(tree.project()).expect("the project directory resolves");
    let escaping = crate::session::fixtures::entry_for(&working, "../elsewhere/secret", true);
    let ordinary = crate::session::fixtures::entry_for(&working, "notes.txt", false);

    let marking = Placement::OutOfTree.as_str();
    assert!(
        escaping.render().contains(marking),
        "the staged entry is not marked at all, so nothing below is about the pane"
    );
    // Seventy-two columns, the width the open question measured at, and the
    // rows read out of the buffer rather than out of `Line::rows`.
    let rows_at_72 = |entry: &crate::tools::TranscriptEntry| {
        let mut shell = shell();
        shell.notice(Line::new(Register::Call, entry.render()));
        painted_at(&shell, 72, 24).join("\n")
    };

    let escaped = rows_at_72(&escaping);
    assert!(
        escaped.contains(marking),
        "at 72 columns the out-of-tree marking is not on the frame; ADR-0011 D4 requires \
         the call to render differently at every mode, and a marking a narrow terminal \
         cannot show renders no differently to the reader that clause is about:\n{escaped}"
    );

    let inside = rows_at_72(&ordinary);
    assert!(
        !inside.contains(marking),
        "an ordinary in-tree call was marked as having left the tree, so the marking says \
         nothing:\n{inside}"
    );
}

/// [ADR-0010] D2's seventh producer, replayed in order above the new turn.
///
/// D4: a resume "re-renders the last stretch of transcript so the user can see
/// where they were", and until 2026-09-06 the file held no word of what was
/// asked or answered, so what a person saw on resuming a two-turn session was
/// loop bookkeeping. This is the pane half of that: the records are staged and
/// the assertion is read out of the painted **buffer**, not out of
/// `Line::rows`, so what is held is what a terminal actually shows.
///
/// **The order is the assertion, not the presence.** Four lines all present in
/// any arrangement would be satisfied by a pane that grouped every user line
/// together and every answer after them, which is exactly what a reader
/// scrolling a session cannot use — the survey's row 5 complaint is that "a
/// person ... cannot tell which answer belongs to which question". So each
/// line is sought in the remainder of the frame after the one before it.
///
/// **The mutant:** `lines_for`'s `Record::Conversation` arm returning
/// `Vec::new()`, which is what the arm did for every record of this kind
/// before the arc, and which the first arm below catches.
///
/// **The accepting sibling** is the second half: a transcript holding a turn
/// and no conversation paints neither voice, so this cannot pass against a
/// pane that prints a `user:` line for anything at all.
///
/// [ADR-0010]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0010-session-and-transcript
#[test]
fn adr_0010_d2s_conversation_replays_in_order_above_the_new_turn() {
    use crate::session::{Utterance, Voice};

    let spoken = |n: u32, voice: Voice, text: &str| {
        Record::Conversation(Utterance {
            n,
            voice,
            text: text.to_owned(),
        })
    };
    let turn =
        |n: u32| Record::TurnLoop(zaru_core::tool_call::Event::TurnStarted { n, of: Some(8) });

    let records = vec![
        spoken(1, Voice::User, "count to three"),
        turn(1),
        spoken(1, Voice::Zaru, "one, two, three"),
        spoken(2, Voice::User, "now backwards"),
        turn(2),
        spoken(2, Voice::Zaru, "three, two, one"),
    ];

    let mut resumed = shell();
    resumed.refresh(&Pane::of(&records));
    let painted = painted_at(&resumed, 100, 24).join("\n");

    let mut from = 0_usize;
    for expected in [
        "user: count to three",
        "zaru: one, two, three",
        "user: now backwards",
        "zaru: three, two, one",
    ] {
        let at = painted[from..].find(expected).unwrap_or_else(|| {
            panic!(
                "the resumed pane does not show {expected:?} after the line before it, so the \
                 conversation is either absent or out of order:\n{painted}"
            )
        });
        from += at + expected.len();
    }

    // The accepting sibling: a session with turns and no conversation paints
    // neither voice.
    let mut bare = shell();
    bare.refresh(&Pane::of(&[turn(1), turn(2)]));
    let bare_painted = painted_at(&bare, 100, 24).join("\n");
    for voice in [Voice::User, Voice::Zaru] {
        let marker = format!("{}: ", voice.spoken_as());
        assert!(
            !bare_painted.contains(&marker),
            "a transcript holding no conversation painted a {marker:?} line, so the pane is \
             composing one rather than reading one:\n{bare_painted}"
        );
    }
}

// ------------- ADR-0028 D2 and ADR-0016 D1, read off the cells a person sees

/// The palette reaches the pane through the product's own surface, and
/// `NO_COLOR` takes it away again.
///
/// # Why this is not the same claim as the checks below
///
/// Everything else in this file that reads a colour paints a shell into a
/// `TestBackend` directly. This one goes through `terminal::driver::run` and
/// `Surface::draw` — the path a session takes — with `Recording` holding its
/// palette exactly as `Crossterm` holds the one `palette_of`
/// gave it. A palette that never reached the surface would satisfy every
/// other check here and fail this one.
///
/// Both arms, over the frames the pump actually recorded: coloured, at least
/// one cell carries a register's colour; monochrome, not one does.
#[test]
fn the_pump_paints_a_registers_colour_and_a_monochrome_palette_takes_it_away() {
    use ratatui::style::Color;

    let of_a_register = |colour: &Color| {
        *colour != Color::Reset && Register::ALL.iter().any(|r| r.colour() == *colour)
    };
    // A task the pump refuses paints `CANNOT` in `Register::Failed`, which is
    // a real product line in a register with a colour -- rather than a line
    // this check planted. `/exit` then leaves.
    let painted = |palette| {
        let mut keys = typed("do something");
        keys.extend(typed("/exit"));
        let (_, surface, _) = pump_painting(keys, &NotesTrie::nothing_cached(WORKSPACE), palette);
        surface
            .colours
            .iter()
            .flatten()
            .flatten()
            .filter(|colour| of_a_register(colour))
            .count()
    };

    let lit = painted(Palette::Coloured);
    let dark = painted(Palette::Monochrome);

    assert!(
        lit > 0,
        "no frame the pump recorded carries a register's colour, so the zero below is a fact \
         about a pane that paints none rather than about the palette"
    );
    assert_eq!(
        dark, 0,
        "the pump recorded {dark} cell(s) carrying a register's colour under a monochrome \
         palette, against {lit} in colour"
    );
}

/// **Security corpus.** [ADR-0016] D1's crash colour exists, and [ADR-0028]
/// D2's own subject provably does not carry it.
///
/// # The sentence this holds was vacuous until a colour existed
///
/// D1: "**Expected failures never render as errors.** An iteration that fails
/// is the mechanism operating, and **colouring it like a crash** teaches users
/// to fear the thing that makes the product work." Before 2026-09-14 no colour
/// existed anywhere in this workspace, so nothing could be coloured like a
/// crash and the sentence forbade nothing. A crash colour exists now, and this
/// is the check that says the setback does not wear it.
///
/// D1's trigger clause 2 — "An iteration failure is asserted not to render in
/// the error register" — has stood as "half satisfied … **two halves are
/// missing: there is no renderer**, and nothing in any product tree turns
/// `zaru-core`'s `Event::IterationFailed` into a classified failure". **This
/// is the renderer half**: the line is composed by the product's own
/// `loop_line` and the assertion is read out of the painted cell. The second
/// half does not move and is not claimed.
///
/// # Three arms, and one of them is the control
///
/// The setback's glyph carries `SETBACK`; it does not carry `FAILED`; and a
/// real `Register::Failed` line in the **same frame** does. Without the third
/// arm this passes on a renderer that colours nothing at all, which is the
/// shape [Verification lessons] §8 is written against.
///
/// [ADR-0016]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0016-error-taxonomy
/// [ADR-0028]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0028-execution-narrative
/// [Verification lessons]: https://100monkeys-ai.cortex.page/project-management/p/lessons/verification-lessons
#[test]
fn corpus_an_iteration_failure_never_carries_the_error_registers_colour() {
    use zaru_tui::shell::port::{FAILED, SETBACK};

    let setback = painted_loop_line(&zaru_core::iteration::Event::IterationFailed {
        n: 1,
        reason: "greets: failed".to_owned(),
        elapsed: core::time::Duration::from_millis(2_570),
    });
    let defect = zaru_tui::shell::port::Line::new(
        Register::Failed,
        "provider: no credential for alias `default`",
    );

    let mut shell = shell();
    shell.notice(setback.clone());
    shell.notice(defect);
    let frame = cells_at(&shell, 100, 24, Palette::Coloured);

    let marker = |needle: &str| {
        frame
            .iter()
            .find(|row| {
                row.iter()
                    .map(|(s, _)| s.as_str())
                    .collect::<String>()
                    .contains(needle)
            })
            .map(|row| (row[0].0.clone(), row[0].1))
            .unwrap_or_else(|| panic!("no painted row carries {needle:?}"))
    };

    let (glyph, colour) = marker("iteration 1 failed");
    assert_eq!(
        glyph,
        Register::Setback.glyph(),
        "the iteration's failure does not open with the setback's glyph"
    );
    assert_eq!(
        colour, SETBACK,
        "ADR-0028 D2's own subject is painted {colour:?} rather than the setback's colour"
    );
    assert_ne!(
        colour, FAILED,
        "ADR-0016 D1 forbids colouring an expected failure like a crash, and the iteration's \
         failure is painted the error register's own colour"
    );

    let (_, crash) = marker("no credential for alias");
    assert_eq!(
        crash, FAILED,
        "the control line is painted {crash:?} rather than the error register's colour, so \
         the assertions above pass on a renderer that colours nothing"
    );
}

/// **Security corpus.** [ADR-0011] D4's out-of-tree marking is still text, and
/// a colour is still not the distinction.
///
/// # What this pins, and against what
///
/// `an_out_of_tree_call_renders_distinctly_on_the_frame_at_yolo` says in its
/// own documentation that "**no register and no colour is claimed as the
/// distinction** … and a colour is not something this check could read
/// anyway". The last clause stopped being true on 2026-09-14, and the first
/// two must not: giving an out-of-tree call a colour of its own would make the
/// marking invisible to a reader with `NO_COLOR` set, to a monochrome
/// terminal, and to every check that reads the transcript file.
///
/// So: both calls' glyphs carry the **same** colour, `CALL`; the marking is in
/// the out-of-tree frame's symbols and not in the in-tree one's. The width is
/// 72, which is where that clause's own corpus check already measures.
///
/// [ADR-0011]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0011-local-tool-surface
#[test]
fn corpus_an_out_of_tree_call_carries_its_registers_colour_and_the_marking_is_still_text() {
    use crate::tools::fixtures::ScratchTree;
    use crate::tools::tree::{Placement, WorkingDirectory};
    use zaru_tui::shell::port::{CALL, Line};

    let tree = ScratchTree::new();
    let working = WorkingDirectory::at(tree.project()).expect("the project directory resolves");
    let escaping = crate::session::fixtures::entry_for(&working, "../elsewhere/secret", true);
    let ordinary = crate::session::fixtures::entry_for(&working, "notes.txt", false);
    let marking = Placement::OutOfTree.as_str();

    assert!(
        escaping.render().contains(marking),
        "the staged entry is not marked at all, so nothing below is about the frame"
    );

    // **Every** row's marker cell, not the first. A call carrying a resolved
    // absolute path wraps at 72 columns and `Placement::as_str` is appended
    // last, so the marking is on a *continuation* row -- and a renderer that
    // coloured an out-of-tree line differently would colour that row and leave
    // the first one alone. Reading only `frame[1]` let exactly that mutant
    // through on 2026-09-14; the escape bought this reach rather than another
    // assertion.
    let painted = |entry: &crate::tools::TranscriptEntry| {
        let mut shell = shell();
        shell.notice(Line::new(Register::Call, entry.render()));
        let frame = cells_at(&shell, 72, 24, Palette::Coloured);
        let pane = &frame[1..usize::from(24 - COMPOSER_ROWS)];
        let text: String = pane
            .iter()
            .map(|row| row.iter().map(|(s, _)| s.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        let leads: Vec<ratatui::style::Color> = pane
            .iter()
            .filter(|row| {
                !row.iter()
                    .map(|(s, _)| s.as_str())
                    .collect::<String>()
                    .trim()
                    .is_empty()
            })
            .map(|row| row[0].1)
            .collect();
        assert!(
            !leads.is_empty(),
            "the staged call painted no row at all, so the assertions below are about an \
             empty pane"
        );
        (leads, text)
    };

    let (escaped_leads, escaped_text) = painted(&escaping);
    let (inside_leads, inside_text) = painted(&ordinary);

    for (n, colour) in escaped_leads.iter().enumerate() {
        assert_eq!(
            *colour, CALL,
            "row {n} of an out-of-tree call carries {colour:?} rather than the call \
             register's colour, so the call is marked by a colour somewhere:\n{escaped_text}"
        );
    }
    for (n, colour) in inside_leads.iter().enumerate() {
        assert_eq!(
            *colour, CALL,
            "row {n} of an in-tree call carries {colour:?}, so the two calls differ by \
             colour and a monochrome terminal would lose ADR-0011 D4's distinction"
        );
    }
    assert!(
        escaped_text.contains(marking),
        "the out-of-tree marking is not on the frame:\n{escaped_text}"
    );
    assert!(
        !inside_text.contains(marking),
        "an ordinary in-tree call was marked as having left the tree:\n{inside_text}"
    );
}

/// A monochrome frame writes no colour sequence, and a coloured one does.
///
/// # The measurement a pseudo-terminal takes, taken offline
///
/// [operations/harness-look-and-feel] row 4 counted the SGR sequences in a
/// real capture and found no foreground colour anywhere. This is that count,
/// deterministic and in the suite: the bytes `ratatui`'s own crossterm backend
/// writes for one frame, scanned for the CSI foreground-colour sequences
/// crossterm emits.
///
/// **Both directions.** A check that only looked at the monochrome frame would
/// be satisfied by a renderer that never emits a colour at all, which is
/// exactly the state this arc changed.
///
/// [operations/harness-look-and-feel]: https://100monkeys-ai.cortex.page/zaru/p/operations/harness-look-and-feel
#[test]
fn a_monochrome_frame_writes_no_colour_sequence() {
    use zaru_tui::shell::port::Line;

    let mut shell = shell();
    for register in Register::ALL {
        shell.notice(Line::new(
            register,
            format!("{register:?} in its own register"),
        ));
    }

    // crossterm writes a foreground colour as `ESC [ 3 8 ; 5 ; n m` for an
    // indexed colour and `ESC [ 3 0-7 m` / `ESC [ 9 0-7 m` for the sixteen.
    // The scan is over the *set* sequence rather than over every escape,
    // because every frame ends with an unconditional reset that says nothing
    // about whether a colour was painted.
    let sets = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes).into_owned();
        (30..=37)
            .chain(90..=97)
            .map(|code| format!("\x1b[{code}m"))
            .chain(core::iter::once("\x1b[38;5;".to_owned()))
            .chain(core::iter::once("\x1b[38;2;".to_owned()))
            .map(|needle| text.matches(&needle).count())
            .sum::<usize>()
    };

    let lit = sets(&written_bytes(&shell, 80, 24, Palette::Coloured));
    let dark = sets(&written_bytes(&shell, 80, 24, Palette::Monochrome));

    assert!(
        lit > 0,
        "a coloured frame wrote no foreground-colour sequence at all, so the zero below is a \
         fact about a renderer that paints none rather than about NO_COLOR"
    );
    assert_eq!(
        dark, 0,
        "a frame painted under NO_COLOR wrote {dark} foreground-colour sequence(s), against \
         {lit} for the same frame in colour"
    );
}

/// The `NO_COLOR` convention, in both of its arms.
///
/// Present and non-empty disables; present and empty does not; absent does
/// not. The empty case is the one worth a check rather than a comment:
/// `NO_COLOR=` is what a shell leaves behind when a variable is cleared rather
/// than unset, and the convention is explicit that it does not count.
///
/// Read through `palette_for` rather than through the environment, because a
/// check that wrote to the environment would be changing state every other
/// check in this process shares.
#[test]
fn the_no_color_convention_holds_in_both_of_its_arms() {
    use crate::terminal::open::palette_for;
    use std::ffi::OsStr;
    use zaru_tui::shell::Palette;

    for (asked, expected) in [
        (None, Palette::Coloured),
        (Some(OsStr::new("")), Palette::Coloured),
        (Some(OsStr::new("1")), Palette::Monochrome),
        (Some(OsStr::new("0")), Palette::Monochrome),
        (Some(OsStr::new("anything at all")), Palette::Monochrome),
    ] {
        assert_eq!(
            palette_for(asked),
            expected,
            "NO_COLOR = {asked:?} resolved to the wrong palette"
        );
    }
}

/// Every cell a shell paints at a given size, as its symbol and its
/// foreground colour.
///
/// The colour half of [`painted_at`]. A colour is a property of a cell rather
/// than of a row, so a check about one reads the cell.
fn cells_at(
    shell: &Shell,
    width: u16,
    height: u16,
    palette: Palette,
) -> Vec<Vec<(String, ratatui::style::Color)>> {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| shell.render(frame, frame.area(), palette))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| {
                    let cell = &buffer[(x, y)];
                    (cell.symbol().to_owned(), cell.fg)
                })
                .collect()
        })
        .collect()
}

/// The bytes `ratatui`'s own crossterm backend would write for one frame.
///
/// **This is the measurement a pseudo-terminal capture takes, taken offline
/// and deterministically.** `ratatui`'s backend emits a colour sequence only
/// where a cell's colour differs from the previous cell's, starting from
/// `Reset`, so a frame of `Reset` cells writes none at all beyond the
/// unconditional reset it ends every frame with. `zaru-tui` cannot take this
/// reading — the crossterm backend is behind a feature that crate deliberately
/// does not carry — so it lives here, where `ratatui` is taken with it.
fn written_bytes(shell: &Shell, width: u16, height: u16, palette: Palette) -> Vec<u8> {
    use ratatui::Terminal;
    use ratatui::backend::Backend;
    use ratatui_crossterm::CrosstermBackend;

    /// A writer the check can read back, because `CrosstermBackend`'s own is
    /// private.
    #[derive(Clone, Default)]
    struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("the buffer").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // `Terminal::new` asks the backend for its size, and `CrosstermBackend`
    // answers by asking the **real terminal** -- so it fails wherever there is
    // not one, which is every continuous-integration runner. A fixed viewport
    // is the constructor that asks nothing: the size is the check's, the
    // writer is the check's, and nothing here reaches outside the process.
    //
    // Found by CI on 2026-09-14 and not reproducible on a development machine,
    // where a session reaches a terminal even with every stream redirected.
    // The repair is to remove the dependency rather than to detect it.
    let written = Shared::default();
    let mut terminal = Terminal::with_options(
        CrosstermBackend::new(written.clone()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, width, height)),
        },
    )
    .expect("a backend over a buffer needs no terminal");
    terminal
        .draw(|frame| shell.render(frame, frame.area(), palette))
        .expect("draw");
    terminal.backend_mut().flush().expect("flush");
    let written = written.0.lock().expect("the buffer");
    written.clone()
}

/// The bytes `ratatui`'s crossterm backend writes for a run of frames drawn
/// one after another on one terminal, with every escape spelled out.
///
/// The first frame is a whole paint over a blank screen; each later one is
/// the backend's diff against the frame before it, which is the path every
/// keystroke of a live session takes. `\u{1b}` is written `\e` and every
/// other control byte as `\xNN`, so the committed file is readable text.
fn wire_of(frames: &[Shell], width: u16, height: u16, palette: Palette) -> String {
    use ratatui::Terminal;
    use ratatui::backend::Backend;
    use ratatui_crossterm::CrosstermBackend;

    #[derive(Clone, Default)]
    struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("the buffer").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // A fixed viewport, for `written_bytes`' reason above: the size is the
    // check's and nothing reaches a real terminal.
    let written = Shared::default();
    let mut terminal = Terminal::with_options(
        CrosstermBackend::new(written.clone()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, width, height)),
        },
    )
    .expect("a backend over a buffer needs no terminal");
    let mut out = String::new();
    for (at, shell) in frames.iter().enumerate() {
        written.0.lock().expect("the buffer").clear();
        terminal
            .draw(|frame| shell.render(frame, frame.area(), palette))
            .expect("draw");
        terminal.backend_mut().flush().expect("flush");
        let bytes = written.0.lock().expect("the buffer").clone();
        let text = String::from_utf8(bytes).expect("the backend writes UTF-8");
        out.push_str(&format!("frame {at}\n"));
        for character in text.chars() {
            match character {
                '\u{1b}' => out.push_str("\\e"),
                '\\' => out.push_str("\\\\"),
                control if control.is_control() => {
                    out.push_str(&format!("\\x{:02x}", u32::from(control)));
                }
                other => out.push(other),
            }
        }
        out.push('\n');
    }
    out
}

/// What the terminal is sent, frame by frame, is what it was sent before the
/// rendering library moved.
///
/// `zaru-tui`'s `every_surface_paints_byte_for_byte_what_it_painted_before_the_library_moved`
/// holds the buffer; this holds the bytes the crossterm backend turns the
/// buffer into, which is where a changed default in the backend -- a colour
/// spelled differently, a reset added or dropped, a cursor move -- would land
/// without moving a single cell. Three runs: every register in colour, the
/// same under `NO_COLOR`, and a wrapped answer with its markup painted,
/// followed by the diff a queued task makes and a question standing. The committed
/// renderings under `captures/` were produced on `ratatui` 0.29.0 and
/// `crossterm` 0.28.1, before the move. Every run is compared and every
/// mismatch printed with both renderings.
#[test]
fn the_bytes_a_terminal_is_sent_are_the_bytes_it_was_sent_before_the_library_moved() {
    use zaru_tui::shell::port::{Answers, Confirmation, Line};

    let registers = || {
        let mut shell = shell();
        for register in Register::ALL {
            shell.notice(Line::new(
                register,
                format!("a line in {register:?} · 1.25s"),
            ));
        }
        shell
    };
    let answered = || {
        let mut shell = shell();
        shell.notice(Line::new(Register::Plain, "› explain the composer"));
        shell.notice(Line::answer(
            Register::Plain,
            "zaru: ",
            "The composer keeps **one input row** whatever the strip shows, and \
             `Shell::render` never clips a line; *nothing here* is a second paragraph.",
        ));
        shell
    };
    let typed_into = || {
        let mut shell = answered();
        shell.queue(zaru_tui::shell::Queued::of("and then run the suite"));
        shell
    };
    let asked = || {
        let mut shell = answered();
        shell.ask(Confirmation::new(
            "Allow cmd.run cargo test --workspace?",
            "[y/a/N]",
            Answers::ToolCall,
            true,
        ));
        shell
    };

    let runs: [(&str, &str, String); 3] = [
        (
            "wire-every-register-coloured",
            include_str!("captures/wire-every-register-coloured.txt"),
            wire_of(&[registers()], 60, 12, Palette::Coloured),
        ),
        (
            "wire-every-register-monochrome",
            include_str!("captures/wire-every-register-monochrome.txt"),
            wire_of(&[registers()], 60, 12, Palette::Monochrome),
        ),
        (
            "wire-answer-then-diffs",
            include_str!("captures/wire-answer-then-diffs.txt"),
            wire_of(
                &[answered(), typed_into(), asked()],
                40,
                16,
                Palette::Coloured,
            ),
        ),
    ];
    let differ: Vec<String> = runs
        .iter()
        .filter(|(_, committed, sent)| sent != committed)
        .map(|(name, committed, sent)| {
            format!(
                "=== capture {name}: committed ===\n{committed}=== capture {name}: painted ===\n\
                 {sent}=== end {name} ==="
            )
        })
        .collect();
    assert!(
        differ.is_empty(),
        "{} of {} wire captures differ from the committed bytes:\n{}",
        differ.len(),
        runs.len(),
        differ.join("\n")
    );
}

/// The buffer a shell paints at a given size, as rows.
///
/// `painted_row` above reads row zero at 200 columns for the status line; this
/// reads the whole frame at a size the caller gives, which is what a check
/// about wrapping needs.
fn painted_at(shell: &Shell, width: u16, height: u16) -> Vec<String> {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| shell.render(frame, frame.area(), Palette::Coloured))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// The escape sequences the terminal is armed and disarmed with.
///
/// `Crossterm` cannot be constructed here — it is three system calls against a
/// terminal a check does not have, which that type's own documentation says —
/// so the sequence is asserted over a writer instead of argued for in a
/// comment. The paste literal is the one the look-and-feel survey measured the
/// gap by: its row 13 reads "`ESC[?2004h` appears nowhere in any capture".
///
/// **The mouse is asked for two modes and no more**: `?1000`, which reports
/// buttons and therefore the wheel, and `?1006`, which spells the report in
/// SGR form so a column past 223 survives. `crossterm`'s `EnableMouseCapture`
/// asks for five, and two of the other three are the cost: `?1003` reports
/// every movement of the pointer, measured on the release binary at `2a7544b`
/// as 300 repaints and 8,100 bytes for 300 reports, and `?1002` every drag.
/// Nothing reads either.
///
/// **The mutant:** `EnableMouseCapture` back in `arm`.
#[test]
fn arming_and_disarming_write_the_paste_and_wheel_sequences_and_nothing_else() {
    let mut armed = Vec::new();
    crate::terminal::driver::arm(&mut armed, true).expect("a vector never fails to be written to");
    assert_eq!(
        String::from_utf8(armed.clone()).expect("the sequence is ASCII"),
        "\u{1b}[?2004h\u{1b}[?1000h\u{1b}[?1006h",
        "arming wrote {:?}, where the terminal is owed bracketed paste, button reports and \
         their SGR spelling and nothing else: motion and drag reports are input nothing reads",
        String::from_utf8_lossy(&armed)
    );

    let mut disarmed = Vec::new();
    crate::terminal::driver::disarm(&mut disarmed);
    assert_eq!(
        String::from_utf8(disarmed.clone()).expect("the sequence is ASCII"),
        "\u{1b}[?1006l\u{1b}[?1000l\u{1b}[?2004l",
        "disarming wrote {:?}, and a terminal left armed tells every later program that the \
         wheel is input",
        String::from_utf8_lossy(&disarmed)
    );
}

/// A three-line paste through the pump is one task, not three.
///
/// The survey's row 13, measured at the pump rather than at the composer:
/// "Pasting three lines ran two turns and left the third in the composer."
/// This stages the paste as the terminal now hands it over — one event — and
/// asserts that the `Enter` after it submits the block whole.
///
/// The mutants: route a paste to nothing; submit a paste without waiting for
/// `Enter`; keep only its first line.
#[test]
fn a_three_line_paste_is_submitted_as_one_task() {
    let (_, surface, exit) = pump_staged(vec![
        Struck::Pasted("réad src/main.rs\nthen tell me\nwhat it does".to_owned()),
        press(Key::Enter).into(),
        Struck::Key(press(Key::Char('e'))),
        Struck::Key(press(Key::Char('x'))),
        Struck::Key(press(Key::Char('i'))),
        Struck::Key(press(Key::Char('t'))),
        press(Key::Enter).into(),
    ]);

    assert_eq!(exit.code(), 0, "the pump should have left through the word");
    let spoken: Vec<&String> = surface
        .frames
        .last()
        .expect("no frame was painted")
        .iter()
        .filter(|row| row.contains("réad src/main.rs"))
        .collect();
    assert_eq!(
        spoken.len(),
        1,
        "the pasted block should be echoed as one task; the last frame holds {spoken:?}"
    );
    let last = surface.frames.last().expect("no frame was painted");
    assert!(
        last.iter().any(|row| row.contains("what it does")),
        "the block's third line never reached the pane, so it was not part of the task: {last:?}"
    );
}

/// A paste while a permission question stands is absorbed, exactly as a key is.
///
/// ADR-0011 D3's `ask` "prompts before any write or command", and a prompt a
/// user can paste past is no more a prompt than one they can type past. Two
/// arms, because absorbing everything would be a prompt nobody can answer: the
/// paste changes nothing, and the `y` after it still answers.
#[test]
fn a_paste_while_a_question_stands_is_absorbed_and_the_answer_after_it_is_read() {
    use crate::tools::port::Confirm as _;

    let source = Source::staged(vec![
        Struck::Pasted("y\ny\ny".to_owned()),
        Struck::Key(press(Key::Char('y'))),
    ]);
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let mut shell = shell();
    let pace = Held::default();
    let answered = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        PaneConfirm::over(&pane, &source, &pace)
            .confirm(&Question {
                statement: "Allow fs.write /tmp/note.txt?".to_owned(),
                detail: Vec::new(),
                prominent: false,
                answers: crate::tools::prompt::Answers::ToolCall,
                about: None,
            })
            .expect("the terminal answered")
    };
    assert_eq!(
        answered,
        crate::tools::port::Answer::Once,
        "the `y` after the paste was not read, so the paste consumed the answer"
    );
    assert_eq!(
        shell.composer().text(),
        "",
        "the paste reached the composer while a question stood; it holds {:?}",
        shell.composer().text()
    );
}

/// A task queued during a turn is submitted the moment the turn ends, without
/// a keystroke, through the one path a typed `Enter` takes.
///
/// # The staging, and why it can tell the two apart
///
/// The source carries **exactly** the keys for the first task and nothing
/// after it. A pump that waited for a keystroke before submitting what was
/// queued would fall out of its loop when the source ended and leave at
/// `Exit::Succeeded`; one that drains before reading the terminal runs
/// `/exit` and leaves through the word. The two exits are the same code, so
/// the discriminator is the **pane**: leaving through `/exit` never paints a
/// second refusal, where a second read would have painted nothing at all.
///
/// It also asserts the one-path property directly: `/exit` is a command
/// rather than a task, and it is honoured — so the queue reaches
/// `Shell::submit` rather than a second grammar that treats everything
/// queued as task words.
///
/// The mutants: never drain; drain only after the next keystroke; submit the
/// queued line as a task rather than through `Shell::submit`.
#[test]
fn a_queued_task_runs_when_the_turn_ends_with_no_keystroke() {
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let trie = NotesTrie::nothing_cached(WORKSPACE);
    // The first task's keys and nothing else. `typed` appends the `Enter`.
    let source = Source::scripted(typed("the first thing"));
    let pace = Held::default();
    let mut shell = shell();
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let runner = crate::cli::Run {
        version: VERSION,
        report_at: REPORT_AT,
        home: &home,
        variables: &crate::config::Variables::none(),
    };
    // Staged as though an `Enter` during the first turn had queued it. The
    // pump's own mid-turn path is asserted by
    // `a_keystroke_during_a_turn_is_painted_and_enter_queues_it_as_the_next_task`;
    // this check is about what the pump does with one that is already there,
    // which `Turnable::Cannot` cannot produce because it races no turn.
    shell.queue(zaru_tui::shell::Queued::of("/exit"));
    let mut turns = Turnable::Cannot(vec![zaru_tui::shell::port::Line::new(
        zaru_tui::shell::port::Register::Failed,
        CANNOT.to_owned(),
    )]);
    let pumped = futures_lite_block_on(run(
        &mut shell,
        &mut surface,
        &source,
        &pace,
        &runner,
        &trie,
        &Vocabulary,
        &crate::terminal::ProjectPaths::under(None),
        &mut turns,
        None,
        &mut no_commands(),
    ))
    .expect("the recording terminal never fails");

    assert!(
        matches!(
            pumped.outcome,
            crate::terminal::driver::Pumped::Left(Exit::Succeeded)
        ),
        "the pump did not leave"
    );
    assert_eq!(
        shell.queued(),
        None,
        "the queued task is still queued after the turn ended: {:?}",
        shell.queued()
    );
    // One refusal, from the one task the source carried. A queued `/exit`
    // that had been read as task words rather than as a command would have
    // produced a second.
    let refusals = shell
        .pane_lines()
        .iter()
        .filter(|line| line.text.contains(CANNOT))
        .count();
    assert_eq!(
        refusals, 1,
        "the queued `/exit` was submitted as a task rather than through the one path a typed \
         `Enter` takes, so the pane holds {refusals} refusals rather than one"
    );
    let last = surface.frames.last().expect("no frame was painted");
    assert!(
        !last.iter().any(|row| row.contains("queued")),
        "the pinned row outlived the task it was about: {last:?}"
    );
}

// ADR-0005 D3's corpus arriving after the shell opens, and D8's honest
// degradation while it does. The three states the strip can be in with a
// token, beside the no-token line the check above pins byte for byte.

/// A population in flight says it is looking, and the shell paints anyway.
///
/// **This is the evidence that the first frame is not blocked.** A corpus is
/// three requests against a real server, measured at one to two seconds on
/// 2026-09-14, and the shell deliberately does not wait for it — so there is
/// an interval in which a person types into a shell whose fast tier is empty
/// *and has a token*. A frame is painted here with the corpus still absent,
/// which is that interval reproduced.
///
/// The line must not be `NOTHING_CACHED`. That sentence tells a reader to run
/// `zaru notes tokens add`, and telling somebody to add the token they have
/// already added is ADR-0016 D2's "error message whose reader cannot act".
#[test]
fn a_population_in_flight_says_it_is_looking_and_the_shell_paints_without_waiting() {
    let trie = NotesTrie::awaiting(WORKSPACE);
    assert_eq!(trie.cached(), 0, "nothing has arrived yet");

    let (_, surface, _) = pump_over(keys("mém"), &trie);
    assert!(
        !surface.frames.is_empty(),
        "no frame was painted while the corpus was still being fetched, so the shell waited for \
         something it was built not to wait for"
    );
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert_eq!(
        strip,
        vec![LOOKING.to_owned()],
        "a session whose corpus is still on its way must say so; the composer rows were {strip:?}"
    );
    assert!(
        !strip.iter().any(|row| row == NOTHING_CACHED),
        "a session that HAS a token was told to add one, which is a remedy its reader cannot act \
         on: {strip:?}"
    );
}

/// The corpus lands mid-session and the strip stops saying anything.
///
/// The line is not cleared by anybody: `absence` answers `None` once the
/// attached workspace holds an entry, and the pump re-asks on every input. So
/// the same trie, pumped twice with a fill in between, paints two different
/// strips — which is the whole of what "the trie arrives after the shell
/// opens" means to a person.
#[test]
fn a_corpus_that_lands_mid_session_replaces_the_line_with_its_own_matches() {
    let trie = NotesTrie::awaiting(WORKSPACE);

    let (_, before, _) = pump_over(keys("mém"), &trie);
    assert_eq!(
        strip_rows(before.frames.last().expect("a frame")),
        vec![LOOKING.to_owned()],
        "the strip did not open in the in-flight state"
    );

    trie.reached(vec![
        entry("mémoire/one", "Mémoire ✦", CachedKind::Page),
        entry("other/two", "Other", CachedKind::Atom),
    ]);

    let (_, after, _) = pump_over(keys("mém"), &trie);
    let strip = strip_rows(after.frames.last().expect("a frame"));
    assert_eq!(
        strip,
        vec!["Mémoire ✦".to_owned()],
        "the corpus landed and the strip still is not serving it; the composer rows were {strip:?}"
    );
    assert_eq!(
        trie.cached(),
        2,
        "both entities reached the attached workspace"
    );
}

/// A cortex that was reached and holds nothing says **nothing**.
///
/// The tempting alternative is a line, and it would be wrong: a workspace the
/// harness reached and which holds no entity is not a failure, and a sentence
/// there would be the harness reporting the user's own empty workspace as a
/// fault. The accepting sibling of the three lines above.
#[test]
fn a_workspace_that_was_reached_and_holds_nothing_says_nothing_at_all() {
    let trie = NotesTrie::awaiting(WORKSPACE);
    trie.reached(Vec::new());

    let (_, surface, _) = pump_over(keys("mém"), &trie);
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert!(
        strip.is_empty(),
        "a cortex that answered and holds nothing had its emptiness reported as a fault: {strip:?}"
    );
    assert_eq!(
        trie.absence(),
        None,
        "and there is no line to hand the composer"
    );
}

/// An instance that refuses says so, in the server's own words.
///
/// ADR-0005 D8 is "degrade honestly", and the dishonest option is the
/// tempting one: a strip that silently stayed empty would make an unreachable
/// cortex indistinguishable from an empty one — which is the failure
/// `zaru_notes::session::found` exists because of.
///
/// The sentence is the server's, carried through and never paraphrased. The
/// one used here is what the live substrate actually answered on 2026-09-14
/// when the `play` token was asked for a workspace it is not a member of, so
/// the check pins a real refusal rather than an invented one.
#[test]
fn an_instance_that_refuses_says_so_carrying_the_servers_own_sentence() {
    const REFUSAL: &str = "You are not a member of that workspace.";

    let trie = NotesTrie::awaiting(WORKSPACE);
    trie.unreachable(REFUSAL);

    let (_, surface, _) = pump_over(keys("mém"), &trie);
    let strip = strip_rows(surface.frames.last().expect("a frame"));
    assert_eq!(strip.len(), 1, "the strip should carry one line: {strip:?}");
    assert!(
        strip[0].starts_with(UNREACHABLE),
        "the line does not open with the state it describes: {strip:?}"
    );
    assert!(
        strip[0].contains(REFUSAL),
        "the server's own sentence did not reach the person who typed, so an unreachable cortex \
         is indistinguishable from an empty one: {strip:?}"
    );
    assert!(
        !strip[0].contains(NOTHING_CACHED),
        "a token that exists was reported as a token that does not: {strip:?}"
    );
}

/// The pump re-asks for the line; it does not keep the one set at session open.
///
/// **This exists because a mutation escaped the four checks above.** Deleting
/// the pump's `refresh_absence` call reddened none of them, and the reason is
/// that `pump_over` sets the line once before the run exactly as
/// `terminal::open` does — so every one of them was satisfied by the value set
/// at session open and said nothing about whether the pump ever asks again.
/// Recorded here rather than left, because a check that passes for a reason
/// other than the one it names is worse than no check.
///
/// What pins it is a fast tier whose answer **changes mid-pump**, which is the
/// real shape: the corpus lands while the person is typing. Two keystrokes,
/// two frames, and the second must not be the first.
#[test]
fn the_pump_asks_the_fast_tier_again_rather_than_keeping_the_line_it_opened_with() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fast tier that is "looking" until it has been consulted once, and
    /// has an answer afterwards. Stands in for a corpus landing mid-session.
    struct LandsMidPump {
        consulted: AtomicUsize,
    }

    // **It returns no match, ever, and that is the point.** A staged tier that
    // also started matching would hide the thing being asserted: the composer
    // paints the absence line only when it has nothing else to show, so a
    // match arriving would clear the line whether or not the pump ever asked
    // again. The only thing that moves here is the answer to `absence`.
    impl zaru_tui::composer::Entries for LandsMidPump {
        fn matches(&self, _prefix: &str, _limit: usize) -> Vec<zaru_tui::composer::Entry> {
            self.consulted.fetch_add(1, Ordering::SeqCst);
            Vec::new()
        }

        fn absence(&self) -> Option<String> {
            if self.consulted.load(Ordering::SeqCst) == 0 {
                Some(LOOKING.to_owned())
            } else {
                None
            }
        }
    }

    let staged = LandsMidPump {
        consulted: AtomicUsize::new(0),
    };
    let (_, surface, _) = pump_entries(keys("mé"), &staged);

    let frames: Vec<Vec<String>> = surface
        .frames
        .iter()
        .map(|frame| strip_rows(frame))
        .collect();
    assert!(
        frames
            .iter()
            .any(|strip| strip == &vec![LOOKING.to_owned()]),
        "no frame in this run showed the in-flight line, so the run says nothing about it: \
         {frames:?}"
    );
    assert!(
        frames.last().expect("a frame").is_empty(),
        "the fast tier stopped having anything to say during the pump and the strip still shows \
         the line it opened with, which means the pump never asked it again: {frames:?}"
    );
}

// ------------- ADR-0016 D2 in a session: the remedy reaches the pane, per site

/// Everything painted, as one whitespace-normalised string.
///
/// # Why the whole frame and not a row
///
/// Because the pane **wraps**, and an assertion that reads rows cannot tell a
/// wrapped headline from a headline with a remedy under it. An earlier version
/// of these checks asserted that the row under the headline was non-blank; two
/// of the four then passed against their own mutants, because the headline at
/// that site was long enough to wrap and its own continuation row supplied the
/// evidence. Normalising the whole frame and asking whether the remedy's text
/// is in it is immune to where the wrap lands.
fn painted_text(frame: &[Vec<(String, ratatui::style::Color)>]) -> String {
    let joined = frame
        .iter()
        .map(|row| {
            row.iter()
                .map(|(symbol, _)| symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ");
    joined.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A refusal reached the pane **whole**: its headline, and every line
/// [ADR-0016] D2 puts under it.
///
/// `classified` is obtained by the check from the **site's own callee**, never
/// from the site: what is asserted is that nothing was dropped between what
/// the callee classified and what the pane shows, which is exactly the defect.
///
/// [ADR-0016]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0016-error-taxonomy
fn a_whole_refusal_is_on_the_frame(
    what: &str,
    frame: &[Vec<(String, ratatui::style::Color)>],
    classified: &crate::failure::Classified,
) {
    let presentation = crate::failure::Presentation::of(classified);
    let painted = painted_text(frame);
    let normalised = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");

    assert!(
        painted.contains(&normalised(&presentation.headline)),
        "{what}: the refusal's own headline is not on the pane, so nothing below it can be \
         read either. The frame:\n{painted}",
    );
    assert!(
        !presentation.lines.is_empty(),
        "{what}: this refusal carries no line under its headline, so the assertion below \
         asserts nothing -- pick a refusal that has a remedy",
    );
    for line in &presentation.lines {
        let text = normalised(&crate::failure::Line::flattened(line));
        assert!(
            painted.contains(&text),
            "{what}: ADR-0016 D2's line {text:?} is not on the pane. The remedy reached \
             standard error and reached no reader inside a session. The frame:\n{painted}",
        );
    }
}

/// The accepting control, painted into a **frame of its own**.
///
/// # Why it is not in the frame it controls for
///
/// It was, once, and the pane is a shared surface: the control's lines were
/// pushed after the site's, so they sat under a mutant's lone headline and
/// satisfied the assertion themselves. A control has to show the assertion can
/// pass without supplying the evidence the assertion looks for.
///
/// What it controls for is a pane that paints nothing at all, which would make
/// every check below vacuous -- the shape [Verification lessons] §8 is written
/// against. It renders through `vocabulary::refusal_lines`, which is what
/// `driver::lines_of` -- the one of the five sites that always rendered whole
/// -- calls.
///
/// [Verification lessons]: https://100monkeys-ai.cortex.page/project-management/p/lessons/verification-lessons
fn the_control_passes_the_same_assertion() {
    let classified = crate::failure::fixtures::of_class(crate::failure::Class::UserCorrectable);
    let mut shell = shell();
    for line in crate::terminal::vocabulary::refusal_lines(&classified) {
        shell.notice(line);
    }
    let frame = cells_at(&shell, 100, 30, Palette::Coloured);
    a_whole_refusal_is_on_the_frame("the control", &frame, &classified);
}

/// **Site 3 -- `dispatch`.** A slash command the harness refuses puts its
/// remedy on the pane.
///
/// # The refusal, and why this one
///
/// `/config explain <a key no record declares>` is syntactically valid, so
/// `config::Key::new` accepts it and `request_for` produces a request; the
/// **compiled-in schema** is what refuses it, inside `Run::execute`. The
/// verdict is therefore the same on every machine whatever any configuration
/// layer holds. `execute` reads layer 2 under the home it is handed -- this
/// check's own, since 2026-09-27, where it was the person's `~/.zaru` -- a
/// read that tolerates absence and creates nothing. Nothing here writes or
/// mints.
///
/// **The mutant:** `dispatch`'s failed arm pushing the headline alone.
#[test]
fn a_dispatched_command_puts_its_whole_refusal_on_the_pane() {
    the_control_passes_the_same_assertion();

    // `dispatch`'s own callee, so the expectation is what the layer under the
    // site classified rather than what the site chose to render. One home,
    // this check's, for both sides.
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let runner = crate::cli::Run {
        version: VERSION,
        report_at: REPORT_AT,
        home: &home,
        variables: &crate::config::Variables::none(),
    };
    let key = crate::config::Key::new("zaru.no.such.key").expect("syntactically a key");
    let outcome = runner.execute(&crate::cli::invocation::CommandLine {
        request: Request::ConfigExplain { key },
        overrides: Overrides::default(),
    });
    let Exit::Failed(classified) = &outcome.exit else {
        panic!("the schema declares `zaru.no.such.key`, so this check refuses nothing")
    };

    let (shell, _, _) = pump_in(
        typed("/config explain zaru.no.such.key")
            .into_iter()
            .map(Into::into)
            .collect(),
        &NotesTrie::nothing_cached(WORKSPACE),
        Palette::Coloured,
        &home,
    );
    let frame = cells_at(&shell, 100, 30, Palette::Coloured);
    a_whole_refusal_is_on_the_frame("a dispatched command", &frame, classified);
}

/// **Site 1 -- a provider key the store would not take.**
///
/// ADR-0015 D2's in-session `/providers keys add <kind>` asks for the key with
/// [ADR-0011] D3's masked question and hands what it gets to the same storing
/// function the out-of-session spelling reaches. A key with a **leading** space
/// is refused by `Secret::provider` before any store is opened, so this site is
/// exercised with no filesystem access at all -- and the trailing-space trim
/// the pump applies does not reach a leading one.
///
/// **The mutant:** the `Exit::Failed` arm inside the `Asked::Given` branch
/// pushing the headline alone.
///
/// [ADR-0011]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0011-local-tool-surface
#[test]
fn a_refused_provider_key_puts_its_whole_refusal_on_the_pane() {
    the_control_passes_the_same_assertion();

    const OFFERED: &str = " a-key-with-a-leading-space";
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let runner = crate::cli::Run {
        version: VERSION,
        report_at: REPORT_AT,
        home: &home,
        variables: &crate::config::Variables::none(),
    };
    let outcome = runner.store_a_provider_key(crate::providers::ProviderKind::Gemini, OFFERED);
    let Exit::Failed(classified) = &outcome.exit else {
        panic!("a key with a leading space is refused, so this check refuses nothing")
    };

    let mut keys = typed("/providers keys add gemini");
    keys.extend(typed(OFFERED));
    let (shell, _, _) = pump_in(
        keys.into_iter().map(Into::into).collect(),
        &NotesTrie::nothing_cached(WORKSPACE),
        Palette::Coloured,
        &home,
    );
    let frame = cells_at(&shell, 100, 30, Palette::Coloured);
    a_whole_refusal_is_on_the_frame("a refused provider key", &frame, classified);
}

/// **Site 2 -- a switch that will not resolve.**
///
/// ADR-0010 D4's in-session half. `Opening::Existing` **reads** the session
/// store and never mints -- minting is `Opening::New`, which no slash verb
/// reaches -- and the id comes from `session::fixtures`, so no machine holds a
/// directory for it and the verdict is machine-independent.
///
/// **The mutant:** the `Err(exit)` arm of `terminal::open::resolve` pushing the
/// headline alone.
#[test]
fn a_switch_that_will_not_resolve_puts_its_whole_refusal_on_the_pane() {
    the_control_passes_the_same_assertion();

    let id = crate::session::fixtures::id_at(1_700_000_000_000, 199);
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let refused = crate::terminal::open::resolve(
        &Opening::Existing(id.clone()),
        &home,
        &crate::config::Variables::none(),
        VERSION,
        REPORT_AT,
        &Overrides::default(),
    )
    .expect_err("no store holds a fixture's id");
    let Exit::Failed(classified) = &*refused else {
        panic!("resolving an absent session is a failure, so this check refuses nothing")
    };

    let (shell, _, _) = pump_in(
        typed(&format!("/session resume {id}"))
            .into_iter()
            .map(Into::into)
            .collect(),
        &NotesTrie::nothing_cached(WORKSPACE),
        Palette::Coloured,
        &home,
    );
    let frame = cells_at(&shell, 100, 30, Palette::Coloured);
    a_whole_refusal_is_on_the_frame("a switch that will not resolve", &frame, classified);
}

/// **Site 4 -- the refusal a transcript replays on `--resume`.**
///
/// [ADR-0010] D2's eighth producer writes a refused turn's classified failure,
/// and `FailureLine` has carried its lines since it was written. The pane's
/// adapter read the headline and dropped them, so a refusal lost its remedy a
/// second time -- on the file that clause calls replayable, where the reader is
/// a person who came back to find out what went wrong.
///
/// **The mutant:** `lines_for`'s `Record::Failure` arm returning the headline
/// alone.
///
/// [ADR-0010]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0010-session-and-transcript
#[test]
fn a_replayed_failure_puts_its_whole_refusal_on_the_pane() {
    the_control_passes_the_same_assertion();

    let classified = crate::failure::fixtures::of_class(crate::failure::Class::UserCorrectable);
    let stored = crate::session::FailureLine::of(&classified);
    assert!(
        !stored.lines.is_empty(),
        "the staged record carries no line under its headline, so nothing below is asserted",
    );

    let replayed = Pane::of(&[Record::Failure(stored)]);
    let mut shell = shell();
    shell.refresh(&replayed);
    let frame = cells_at(&shell, 100, 30, Palette::Coloured);
    a_whole_refusal_is_on_the_frame("a replayed failure", &frame, &classified);
}

/// **One failure of each of the five classes renders on a frame, whole and in
/// its own register.** [ADR-0016] clause 1's terminal half.
///
/// The four checks above cover four *sites* with one class between them. This
/// one covers the five *classes* at one site, which is the other axis and the
/// one clause 1 names: "one failure of each class renders in its class's
/// presentation, asserted". `fixtures::one_of_each_class` is exhaustive with no
/// wildcard arm, so a sixth class cannot arrive without a fixture, and this
/// check then covers it without being edited.
///
/// # The register arm, and why it is not decoration
///
/// [ADR-0016] D1 puts `Expected` outside the error register: a run that found
/// nothing is not an error, and painting it `✗` tells the reader a lie about
/// their own command. Every other class is in it. `Presentation` carries the
/// class for exactly this, and `Class::is_the_error_register` is the product's
/// own answer -- so the check reads that rather than restating the table, and a
/// class moved between the two columns changes this check's expectation with
/// it.
///
/// [ADR-0016]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0016-error-taxonomy
#[test]
fn one_failure_of_each_class_renders_whole_and_in_its_own_register() {
    let classes = crate::failure::fixtures::one_of_each_class();
    assert_eq!(
        classes.len(),
        5,
        "ADR-0016 D1 has five classes and this check walked {}",
        classes.len(),
    );

    for (class, classified) in classes {
        let presentation = crate::failure::Presentation::of(&classified);

        // Both routes a failure of this class reaches a pane by: raised live in
        // this session, and replayed from the transcript on `--resume`. They
        // are asserted together because the second is the one that can drift
        // -- it rebuilds the register from the class the transcript *stored*,
        // and a reader on `--resume` is looking at the same failure and must
        // not be shown a different verdict about it.
        for (route, lines) in [
            (
                "raised in this session",
                crate::terminal::vocabulary::refusal_lines(&classified),
            ),
            ("replayed from the transcript", {
                let replayed = Pane::of(&[Record::Failure(crate::session::FailureLine::of(
                    &classified,
                ))]);
                replayed.lines()
            }),
        ] {
            let is_the_error_register = class.is_the_error_register();
            let class = format!("{class} ({route})");
            let mut shell = shell();
            for line in lines {
                shell.notice(line);
            }
            let frame = cells_at(&shell, 100, 30, Palette::Coloured);
            let painted = painted_text(&frame);
            let normalised = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");

            assert!(
                painted.contains(&normalised(&presentation.headline)),
                "{class}: the headline is not on the pane. The frame:\n{painted}",
            );
            for line in &presentation.lines {
                let text = normalised(&crate::failure::Line::flattened(line));
                assert!(
                    painted.contains(&text),
                    "{class}: ADR-0016 D2's line {text:?} is not on the pane. The frame:\n{painted}",
                );
            }

            // The row the headline landed on, found by its text rather than by
            // position, because the pane wraps and the headline is not always the
            // first row.
            let headline_row = frame
                .iter()
                .find(|row| {
                    let text: String = row.iter().map(|(symbol, _)| symbol.as_str()).collect();
                    normalised(&text).contains(&normalised(
                        presentation
                            .headline
                            .split_whitespace()
                            .take(4)
                            .collect::<Vec<_>>()
                            .join(" ")
                            .as_str(),
                    ))
                })
                .expect("the headline is on the frame, asserted above");
            let opens_with = headline_row
                .first()
                .map(|(symbol, _)| symbol.clone())
                .unwrap_or_default();

            assert_eq!(
                opens_with == Register::Failed.glyph(),
                is_the_error_register,
                "{class}: ADR-0016 D1 puts this class {} the error register, and its headline opens \
             with {opens_with:?}. A class outside the register painted `✗` tells the reader their \
             command failed when it did not. The frame:\n{painted}",
                if is_the_error_register {
                    "in"
                } else {
                    "outside"
                },
            );
        }
    }
}

/// **A typed newline is escaped once, on both surfaces.**
///
/// [ADR-0007] D7 renders an alias and a description into a terminal listing,
/// so a control character in either is refused. Both refusals *pre-escaped*
/// the value at construction and then rendered it through `{:?}`, which
/// escapes a second time -- so a typed newline came back as `\\n` and [ADR-0016]
/// D2's remedy asked the reader to "remove the control character from
/// `"one line\\nand a second"`", naming a backslash they never typed. A remedy
/// that misquotes the reader's own input is worse than no remedy: it sends
/// them looking for a character that is not there.
///
/// # Why both surfaces, and why the sentence rather than the field
///
/// The value is one field read by two renderers -- `Presentation`'s `Display`
/// through a pipe, and the pane through `vocabulary::refusal_lines` -- and
/// [ADR-0015] D2 says the two spellings of a command show the same remedy. A
/// check on the field alone would pass against a pane that escaped a third
/// time. So this reads the sentence each surface actually produces.
///
/// The accepting sibling is an ordinary alias and an ordinary description,
/// which must reach both surfaces verbatim. Without it the check passes
/// against a renderer that escapes nothing at all, or prints nothing at all.
///
/// [ADR-0007]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0007-credential-store
/// [ADR-0015]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0015-command-surface
/// [ADR-0016]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0016-error-taxonomy
#[test]
fn a_typed_newline_is_escaped_once_on_both_surfaces() {
    const TYPED: &str = "one line\nand a second";
    /// What `{:?}` makes of TYPED: one backslash, then `n`.
    const ONCE: &str = r"one line\nand a second";
    /// What escaping it twice made of it, and the sentence the reader saw.
    const TWICE: &str = r"one line\\nand a second";

    let refusals: [(&str, crate::failure::Classified); 2] = [
        (
            "an alias",
            crate::credentials::Alias::new(TYPED)
                .expect_err("a newline is a control character")
                .into(),
        ),
        (
            "a description",
            crate::credentials::Description::new(TYPED)
                .expect_err("a newline is a control character")
                .into(),
        ),
    ];

    for (what, classified) in refusals {
        // Surface one: the pipe, which is what `zaru notes tokens add` reaches.
        let piped = crate::failure::Presentation::of(&classified).to_string();
        // Surface two: the pane, which is what `/notes tokens add` reaches.
        let mut shell = shell();
        for line in crate::terminal::vocabulary::refusal_lines(&classified) {
            shell.notice(line);
        }
        let painted = painted_text(&cells_at(&shell, 100, 30, Palette::Coloured));

        for (surface, shown) in [("out of session", &piped), ("in a session", &painted)] {
            assert!(
                !shown.contains(TWICE),
                "{what}, {surface}: the value is escaped twice, so the remedy asks the reader to \
                 remove a backslash they did not type:\n{shown}",
            );
            assert!(
                shown.contains(ONCE),
                "{what}, {surface}: the typed newline is not shown as {ONCE:?} at all, so the \
                 reader cannot tell which character was refused:\n{shown}",
            );
        }
    }

    // The accepting sibling: nothing above holds against a renderer that
    // escapes nothing, or one that prints nothing.
    let ordinary = crate::credentials::Alias::new("work: not a name")
        .expect_err("a colon is the namespace separator");
    let classified: crate::failure::Classified = ordinary.into();
    let shown = crate::failure::Presentation::of(&classified).to_string();
    assert!(
        shown.contains("work: not a name"),
        "an alias carrying no control character must reach the reader verbatim, and this one \
         did not:\n{shown}",
    );
}

/// **A control character in a refused value reaches no line the pane is given.**
///
/// The security corpus case that goes with deleting the pre-escape. [ADR-0007]
/// D7 refuses a control character in an alias because the alias is "rendered
/// into a terminal listing, where one can erase or overwrite a neighbouring
/// row" -- so the refusal must not itself carry the raw character to a
/// terminal. The escaping still happens; it happens **once**, at the render,
/// where `{:?}` and `Statement::sanitised` both do it.
///
/// # Why the lines and not the painted cells
///
/// This was written first as an assertion over the cells of a frame, and it
/// **could not fail**: it passed against a render emitting the raw value with
/// `{}` instead of `{:?}`, and it passed again against `Statement::sanitised`
/// stripped of its escaping. A `ratatui` cell holds one grapheme and the
/// buffer never stores a control character, so a frame-level assertion here
/// restates what the terminal library guarantees and says nothing about any
/// decision in this tree. The decision is made in the text handed to the pane,
/// which is where a raw character could actually appear, so that is what is
/// read.
///
/// # What actually holds it: two mechanisms, measured
///
/// Neither mutant reddens this **alone**, and that is a finding rather than a
/// weakness. `{:?}` at the render escapes the value, and `Statement::sanitised`
/// escapes whatever reaches it afterwards, so each covers for the other: the
/// case goes red only when both are removed, and it does go red then, naming
/// the raw character and the whole line. A check that passed with one of the
/// two disabled would be worth suspecting; one that survives the loss of
/// either and fails on the loss of both is measuring a property with a
/// deliberate backstop, which is what ADR-0007 D7 asks for.
///
/// Its accepting sibling is the ordinary alias below: without it the case is
/// satisfied by a refusal that produces no lines at all.
///
/// [ADR-0007]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0007-credential-store
#[test]
fn corpus_a_control_character_in_a_refused_alias_reaches_no_line_the_pane_is_given() {
    for raw in ['\n', '\r', '\u{1b}', '\0'] {
        let offered = format!("work{raw}listing");
        let classified: crate::failure::Classified = crate::credentials::Alias::new(&offered)
            .expect_err("a control character is refused")
            .into();

        let lines = crate::terminal::vocabulary::refusal_lines(&classified);
        assert!(
            !lines.is_empty(),
            "the refusal for {offered:?} produced no line at all",
        );
        for line in &lines {
            assert!(
                !line.text.contains(raw),
                "the refusal for {offered:?} hands the pane a line carrying the raw {raw:?}: \
                 {:?}. ADR-0007 D7 refuses that character precisely because a terminal acts on \
                 it.",
                line.text,
            );
        }
    }

    // The accepting sibling: an alias refused for a reason that is *not* a
    // control character still reaches the pane verbatim, so nothing above is
    // satisfied by a refusal that renders nothing.
    let classified: crate::failure::Classified = crate::credentials::Alias::new("work: not a name")
        .expect_err("a colon is the namespace separator")
        .into();
    let shown = crate::terminal::vocabulary::refusal_lines(&classified)
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        shown.contains("work: not a name"),
        "an alias carrying no control character must reach the pane verbatim, and this one did \
         not:\n{shown}",
    );
}

/// [ADR-0011] D4's marking is on the **question** at 72 columns, and it is
/// there before the path.
///
/// # The half `narrative-rendering` left open, measured
///
/// That arc recorded on 2026-09-05 that "a deep enough path hides D4's marking
/// from a narrow terminal", and
/// [`corpus_an_out_of_tree_marking_survives_a_pane_too_narrow_for_the_line`]
/// closed it **for the transcript row** once `pane-text` made the pane wrap.
/// It was never closed for the question. From the release binary at `a8eedf7`
/// over a pseudo-terminal at 40 columns, the standing question read `Allow
/// fs.read /etc/hostname  [OUTSIDE th` while, two beats later in the same
/// session, the transcript row for that same call wrapped whole across two
/// rows. The question is the surface the clause is actually about: a person
/// answering it is deciding, and a class cut mid-word is a class they did not
/// read.
///
/// **Two properties, because the wrap alone is not the whole ruling.** The
/// marking must be on the frame, and it must come *before* the resolved path
/// rather than after it — so that a reader meets the class before three rows
/// of absolute path rather than after them. The needle is `Placement::as_str`
/// itself, so renaming the marking moves this check with it.
///
/// **The accepting sibling** is an ordinary in-tree call, whose question must
/// carry no marking at all: an assertion that only looked for the marking
/// would be satisfied by a renderer that marked everything.
///
/// [ADR-0011]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0011-local-tool-surface
#[test]
fn corpus_the_out_of_tree_marking_is_on_the_question_at_72_columns_and_before_the_path() {
    use crate::tools::decision::{Assessment, Decision, Invocation};
    use crate::tools::fixtures::ScratchTree;
    use crate::tools::mode::Mode;
    use crate::tools::name::ToolName;
    use crate::tools::tree::{Placement, WorkingDirectory};

    let tree = ScratchTree::new();
    let working = WorkingDirectory::at(tree.project()).expect("the project directory resolves");
    let marking = Placement::OutOfTree.as_str();

    let question_for = |candidate: &str| {
        let target = working.classify(candidate);
        let decision = Decision::reach(
            Mode::Ask,
            &Invocation::on_path(ToolName::FsRead, &target).expect("addresses a path"),
            Assessment::default(),
        );
        let question = decision
            .question()
            .expect("an out-of-tree read prompts in `ask`, and so does nothing else here");
        (target.resolved().display().to_string(), question)
    };

    // The out-of-tree arm, at the 72 columns the finding was measured at.
    let (resolved, question) = question_for("../elsewhere/secret");
    assert!(
        question.statement.contains(marking),
        "the staged question is not marked at all, so nothing below is about the frame"
    );
    let at = question
        .statement
        .find(marking)
        .expect("the marking is in the statement");
    let path_at = question
        .statement
        .find(&resolved)
        .expect("the resolved path is in the statement");
    assert!(
        at < path_at,
        "D4's marking comes after the resolved path, so a reader meets the class only once they \
         have read the whole of a path that may take three rows: {:?}",
        question.statement
    );

    let mut asking = shell();
    asking.ask(crate::terminal::driver::question_for_the_shell(&question));
    let painted = painted_at(&asking, 72, 24).join("\n");
    assert!(
        painted.contains(marking),
        "at 72 columns D4's marking is not on the frame of the standing question, so a person is \
         answering without having been shown that the target left the working directory:\n{painted}"
    );

    // The accepting sibling: an in-tree write prompts too, and carries none.
    let target = working.classify("notes.txt");
    let decision = Decision::reach(
        Mode::Ask,
        &Invocation::writing(&target, "alpha\n"),
        Assessment::default(),
    );
    let ordinary = decision
        .question()
        .expect("an in-tree write prompts in `ask`");
    let mut asking = shell();
    asking.ask(crate::terminal::driver::question_for_the_shell(&ordinary));
    let painted = painted_at(&asking, 72, 24).join("\n");
    assert!(
        !painted.contains(marking),
        "an ordinary in-tree call's question was marked as having left the tree, so the marking \
         says nothing:\n{painted}"
    );
}

// --------------------------------- ADR-0015 D1, D4 and D6, through the pump

/// A pump over a real home and a real project, so a command check drives the
/// paths the product writes to rather than a seam ([Testing]'s "each test owns
/// its own state").
///
/// [Testing]: https://100monkeys-ai.cortex.page/zaru/p/operations/testing
fn pump_with_commands(
    scratch: &crate::commands::fixtures::Scratch,
    keys: Vec<zaru_tui::shell::Input>,
) -> (
    Shell,
    Recording,
    crate::commands::Admissions,
    Vec<crate::session::Record>,
) {
    let admissions = crate::commands::Admissions::under(&scratch.home());
    let ceiling = crate::cli::layers::file_ceiling();
    let project = scratch.project();
    let home = scratch.home();
    let mut extensions = crate::terminal::driver::Extensions {
        loaded: crate::commands::load_from(Some(&home), Some(&project), &admissions, ceiling),
        admissions: &admissions,
        home: Some(&home),
        directory: Some(&project),
        ceiling,
    };

    // ADR-0010 D1's transcript, which the pump writes to at the door and
    // nowhere else. A real file under the scratch home rather than a seam, so
    // what these checks read back is what a `--resume` would read.
    let history = crate::session::History::under(&home);
    let transcript = home.join("door-transcript.jsonl");

    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::painting(Arc::clone(&restores), 72, Palette::Monochrome);
    let source = Source::staged(keys.into_iter().map(Into::into).collect());
    let pace = Held::default();
    let mut shell = shell();
    let handed = crate::config::Home::at(home.clone());
    let runner = crate::cli::Run {
        version: VERSION,
        report_at: REPORT_AT,
        home: &handed,
        variables: &crate::config::Variables::none(),
    };
    let trie = NotesTrie::nothing_cached(WORKSPACE);
    let mut turns = Turnable::Cannot(vec![zaru_tui::shell::port::Line::new(
        zaru_tui::shell::port::Register::Failed,
        CANNOT.to_owned(),
    )]);
    futures_lite_block_on(run(
        &mut shell,
        &mut surface,
        &source,
        &pace,
        &runner,
        &trie,
        &Vocabulary,
        &crate::terminal::ProjectPaths::under(None),
        &mut turns,
        Some(crate::terminal::driver::Recording {
            history: &history,
            directory: &project,
            transcript: &transcript,
        }),
        &mut extensions,
    ))
    .expect("the recording terminal never fails");
    drop(extensions);
    (shell, surface, admissions, records_in(&transcript))
}

/// Every record the pump wrote, in the order it wrote them.
///
/// Read back off the file rather than out of a seam, because what this is
/// about is whether a person running `cat` on their own transcript finds the
/// answer they gave.
fn records_in(transcript: &std::path::Path) -> Vec<crate::session::Record> {
    match std::fs::read_to_string(transcript) {
        Ok(lines) => lines
            .lines()
            .map(|line| serde_json::from_str(line).expect("the pump writes records"))
            .collect(),
        // A session where nothing was written has no file, which is a real
        // state and not a failure: the door is the only thing the pump writes.
        Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(failure) => panic!("the transcript could not be read: {failure}"),
    }
}

/// Every frame this surface painted, as one string with its runs of
/// whitespace collapsed.
///
/// The pane **wraps**, so a sentence longer than the frame is two rows and a
/// check that searched the rows for it would be asserting about the width
/// rather than about the words. Collapsing is what makes the needle the
/// sentence a person read.
fn flattened(surface: &Recording) -> String {
    let joined = surface
        .frames
        .iter()
        .map(|frame| frame.join(" "))
        .collect::<Vec<_>>()
        .join(" ");
    joined.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Answer the door with `y`, then type these lines.
fn admitting_then(lines: &[&str]) -> Vec<zaru_tui::shell::Input> {
    let mut keys = vec![press(zaru_tui::shell::Key::Char('y'))];
    keys.extend(typing(lines));
    keys
}

/// Decline the door with `Esc`, then type these lines.
fn declining_then(lines: &[&str]) -> Vec<zaru_tui::shell::Input> {
    let mut keys = vec![press(zaru_tui::shell::Key::Esc)];
    keys.extend(typing(lines));
    keys
}

/// Type these lines, each followed by `Enter`.
fn typing(lines: &[&str]) -> Vec<zaru_tui::shell::Input> {
    lines.iter().flat_map(|line| typed(line)).collect()
}

/// ADR-0015 D4's gate, at the door: a project that offers commands is asked
/// about once, the question names them, and **nothing loads until it is
/// answered**.
///
/// **The mutant:** `run` skipping the question when `offer.pending()` is
/// non-empty reddens the first assertion, and a cloned repository's commands
/// would load on first run — which is the sentence D4 opens with.
#[test]
fn a_project_that_offers_commands_is_asked_about_once_at_the_door() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "deploy-check",
        &crate::commands::fixtures::file("", "Check $1.\n"),
    );
    let (_, surface, admissions, _) = pump_with_commands(&scratch, admitting_then(&["/exit"]));

    let painted = flattened(&surface);
    assert!(
        painted.contains(crate::commands::ADMISSION_STATEMENT),
        "the question is put at the door: {painted}"
    );
    assert!(
        painted.contains("/deploy-check"),
        "and it names what the project offers: {painted}"
    );
    assert!(
        painted.contains(crate::tools::prompt::ADMISSION_SUFFIX.trim()),
        "with the answers an admission takes, and never `a`: {painted}"
    );
    assert!(
        !painted.contains(" a allows "),
        "an admission never offers `a`: {painted}"
    );
    let entries = admissions.entries().expect("the file parses");
    assert_eq!(entries.len(), 1, "one admission, written once");
    assert_eq!(entries[0].name, "deploy-check");
    // The **whole file**, front matter and fences included, since 2026-09-15.
    // See `commands::admission::Admission::file` for why the body alone was
    // not enough once a skill's `run` line lived in the front matter.
    assert_eq!(
        entries[0].file,
        crate::commands::fixtures::file("", "Check $1.\n")
    );
}

/// The same door, declined: nothing is written and nothing loads, so the
/// question stands again next session.
///
/// The accepting sibling of the check above, and the one that makes the gate
/// a gate rather than a notice.
#[test]
fn a_declined_project_admits_nothing_and_records_nothing() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "deploy-check",
        &crate::commands::fixtures::file("", "Check $1.\n"),
    );
    let (_, surface, admissions, _) =
        pump_with_commands(&scratch, declining_then(&["/d", "/exit"]));

    assert!(
        admissions.entries().expect("the file parses").is_empty(),
        "a decline writes nothing, so a repository trusted later needs no row deleted"
    );
    let painted = flattened(&surface);
    assert!(
        painted.contains("there is no `/d` command"),
        "and the command is not loaded, so typing it is refused as it was before: {painted}"
    );
}

/// An admission paints one line and writes one record, and both say how much
/// of what was admitted.
///
/// # The defect this closes
///
/// Measured from the release binary at `c49e669` and again at `15d31f1`:
/// answering the door with `y` painted **nothing at all**, and the transcript
/// was zero bytes. The only later evidence was that the picker had gained a
/// row. An act that outlives the session and governs what a cloned repository
/// may put into a model's prompt left no trace at the moment it happened.
///
/// **Two mutants, because there are two halves**: deleting the `shell.notice`
/// leaves the pane empty again, and deleting the `Transcript::append_to` block
/// leaves the file empty. **The accepting sibling** is the decline below,
/// which must get both halves too.
#[test]
fn an_admission_paints_one_line_and_writes_one_record() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "deploy-check",
        &crate::commands::fixtures::file("", "Check $1.\n"),
    );
    let (_, surface, _, records) = pump_with_commands(&scratch, admitting_then(&["/exit"]));

    let painted = flattened(&surface);
    let said = crate::commands::admitted_statement(1, 0);
    assert_eq!(said, "admitted 1 command from this project");
    assert!(
        painted.contains(&said),
        "an admission painted nothing that says so: {painted}"
    );

    let doors: Vec<&crate::session::Admitted> = records
        .iter()
        .filter_map(|record| match record {
            crate::session::Record::Admitted(door) => Some(door),
            _ => None,
        })
        .collect();
    assert_eq!(doors.len(), 1, "one answer, one record: {records:?}");
    assert!(doors[0].admitted, "the record says the door was declined");
    assert_eq!(doors[0].offered, vec!["deploy-check".to_owned()]);
    assert_eq!(
        doors[0].text, said,
        "the record does not carry the line the reader was shown, so a replay would paint a \
         second spelling of it"
    );
}

/// The decline gets its own line and its own record, and it is the only trace
/// a decline leaves anywhere.
///
/// `admissions.jsonl` is deliberately not written on a decline — D4's gate is
/// a standing question rather than a standing verdict — so without this the
/// answer exists nowhere at all. **The mutant:** either half emitted only in
/// the `admitted` arm.
#[test]
fn a_decline_paints_its_own_line_and_records_that_nothing_was_admitted() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "deploy-check",
        &crate::commands::fixtures::file("", "Check $1.\n"),
    );
    let (_, surface, admissions, records) =
        pump_with_commands(&scratch, declining_then(&["/exit"]));

    assert!(
        admissions.entries().expect("the file parses").is_empty(),
        "a decline wrote an admission"
    );
    let painted = flattened(&surface);
    assert!(
        painted.contains(crate::commands::NOTHING_WAS_ADMITTED),
        "a decline painted nothing that says so: {painted}"
    );
    let doors: Vec<&crate::session::Admitted> = records
        .iter()
        .filter_map(|record| match record {
            crate::session::Record::Admitted(door) => Some(door),
            _ => None,
        })
        .collect();
    assert_eq!(doors.len(), 1, "one answer, one record: {records:?}");
    assert!(!doors[0].admitted, "the record says the door was admitted");
    assert_eq!(doors[0].text, crate::commands::NOTHING_WAS_ADMITTED);
}

/// A task typed at the door admits nothing, and the sentence is in the prompt
/// when the door is answered.
///
/// The audit's own sentence, through the real pump: `what does this project
/// do?` contains the `a` that admitted a cloned repository's commands on the
/// binary this closes, and contains no `y` and no `n`, so every one of its
/// characters must reach the prompt.
///
/// **The mutant:** the shell's composer arm deleted — the admission still does
/// not happen, but the sentence is gone, which is the half a person notices.
#[test]
fn a_task_typed_at_the_door_admits_nothing_and_stays_whole() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "deploy-check",
        &crate::commands::fixtures::file("", "Check $1.\n"),
    );
    let typed = "what does this project do?";
    let mut keys: Vec<zaru_tui::shell::Input> = typed
        .chars()
        .map(|ch| press(zaru_tui::shell::Key::Char(ch)))
        .collect();
    keys.push(press(zaru_tui::shell::Key::Esc));
    keys.extend(typing(&["/exit"]));
    let (_, surface, admissions, records) = pump_with_commands(&scratch, keys);

    assert!(
        admissions.entries().expect("the file parses").is_empty(),
        "a typed sentence admitted a project's commands"
    );
    assert!(
        records.iter().any(
            |record| matches!(record, crate::session::Record::Admitted(door) if !door.admitted)
        ),
        "the door the sentence was typed at was never answered: {records:?}"
    );
    let painted = flattened(&surface);
    assert!(
        painted.contains(typed),
        "the sentence did not survive the door: {painted}"
    );
}

/// D3's user location needs no admission, and an admitted command is a row in
/// the `/` picker beside the namespaces.
///
/// **The mutant:** `WithCommands::extensions` returning nothing reddens the
/// picker row, and a person who admitted a command would type `/` and not see
/// it.
#[test]
fn a_user_command_is_a_picker_row_with_no_admission_at_all() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.user_command(
        "deploy-check",
        &crate::commands::fixtures::file(
            "description = \"run the deploy checklist\"\n",
            "Check $1.\n",
        ),
    );
    let (_, surface, admissions, _) = pump_with_commands(&scratch, typing(&["/de", "/exit"]));

    assert!(
        admissions.entries().expect("the file parses").is_empty(),
        "the user's own directory is not a supply chain and is not gated"
    );
    let painted = flattened(&surface);
    assert!(
        painted.contains("/deploy-check") && painted.contains("run the deploy checklist"),
        "the picker shows the command and the file's own description: {painted}"
    );
}

/// D1's expansion, D6's attribution, and what the pane shows: the line the
/// person typed, under the attribution, and never the template.
///
/// **The mutants:** the `Action::Extension` conversion echoing `task` instead
/// of `expanded.typed` reddens the last assertion; dropping the attribution
/// row reddens the first.
#[test]
fn an_expanded_command_is_attributed_and_echoes_what_was_typed() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "deploy-check",
        &crate::commands::fixtures::file("", "Read the workflow for $1 and say yes or no.\n"),
    );
    let (_, surface, _, _) =
        pump_with_commands(&scratch, admitting_then(&["/deploy-check main", "/exit"]));

    let painted = flattened(&surface);
    assert!(
        painted.contains("◈ /deploy-check (project · admitted"),
        "D6's attribution line, in the register whose marker is its own glyph: {painted}"
    );
    assert!(
        painted.contains("/deploy-check main"),
        "the pane echoes the line the person typed: {painted}"
    );
    assert!(
        !painted.contains("Read the workflow for main"),
        "and not the template it became, which belongs on the transcript: {painted}"
    );
}

/// A file this harness will not load says so once, at the door, in ADR-0016
/// D1's error register — and its neighbour still loads.
///
/// **The mutant:** dropping the refusal loop in `run` reddens the first
/// assertion, and a person whose command does not run would have nothing to
/// read.
#[test]
fn a_shadowing_file_is_refused_at_the_door_naming_the_collision() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.user_command("help", &crate::commands::fixtures::file("", "A body.\n"));
    scratch.user_command(
        "deploy-check",
        &crate::commands::fixtures::file("", "Check $1.\n"),
    );
    let (_, surface, _, _) = pump_with_commands(&scratch, typing(&["/d", "/exit"]));

    let painted = flattened(&surface);
    assert!(
        painted.contains("`/help` is already this harness's"),
        "the refusal names the built-in spelling it collided with: {painted}"
    );
    assert!(
        painted.contains("/deploy-check"),
        "and the neighbour still loads: {painted}"
    );
}

/// [ADR-0015] D2: "A namespace has two entry points, and they are one
/// operation."
///
/// # What discriminates
///
/// The two spellings are asserted to reach the **same `Request`**, and the
/// lines that request produces are asserted to be the product's own constants
/// — so a second sentence written for the in-session reader would fail here
/// rather than at a reading. `in-session-remedy` found four of five places in
/// this terminal rendering a headline and discarding the projection beside it;
/// the way that class of defect is prevented for a new command is to have one
/// request and one answer from the start.
///
/// The accepting sibling is the out-of-session half, driven through
/// `cli::parse` in the same check, so this cannot pass against a binary where
/// only one of the two works.
///
/// The mutant: `request_for`'s `/inbox` arm removed, which sends the slash
/// spelling to `unavailable` and leaves the subcommand answering.
///
/// [ADR-0015]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0015-commands-and-extensibility
#[test]
fn adr_0002_d6s_two_commands_answer_the_same_thing_at_both_entry_points() {
    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let runner = crate::cli::Run {
        version: "0.0.0",
        report_at: "https://example.invalid",
        home: &home,
        variables: &crate::config::Variables::none(),
    };

    for (namespace, expected) in [
        (Namespace::Inbox, crate::compose::tips::NO_DEPOSITS),
        (Namespace::Learned, crate::compose::tips::NOTHING_LEARNED),
    ] {
        let inside = request_for(&zaru_tui::shell::Command {
            slash: namespace.slash(),
            verb: None,
            words: Vec::new(),
        })
        .unwrap_or_else(|| panic!("{} reaches no request inside a session", namespace.slash()));

        let outside = crate::cli::parse([std::ffi::OsString::from(namespace.subcommand())])
            .unwrap_or_else(|refusal| {
                panic!("`zaru {namespace}` was refused outside a session: {refusal}")
            })
            .request;

        assert_eq!(
            inside,
            outside,
            "`{}` and `zaru {namespace}` reach two different requests",
            namespace.slash()
        );

        let lines = runner
            .execute(&crate::cli::invocation::CommandLine {
                request: inside,
                overrides: Overrides::default(),
            })
            .lines;
        assert_eq!(
            lines,
            vec![expected.to_owned()],
            "`{}` answered something other than its one line",
            namespace.slash()
        );
    }
}

/// ADR-0015 D6, for a skill: the attribution says **which kind** contributed,
/// and the door's rows say it too, with the `run` line under them.
///
/// The words are the records' own — `project` is D6's example's and `skill` is
/// D1's table's — so nothing is authored to say either.
///
/// **The mutants:** `origin_words` ignoring the kind reddens the first
/// assertion with `(project · admitted`, which is a command's line on a
/// skill; `Command::offered_rows` returning the slash alone reddens the third.
#[test]
fn an_expanded_skill_is_attributed_as_a_skill_and_the_door_showed_its_run_line() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "triage.skill",
        &crate::commands::fixtures::file(
            "[[validator]]\nname = \"v\"\nrun = \"printf triaged\"\nexpect = { matches = \
             \"triaged\" }\n",
            "Triage issue $1.\n",
        ),
    );
    let (_, surface, _, _) = pump_with_commands(&scratch, admitting_then(&["/triage 7", "/exit"]));

    let painted = flattened(&surface);
    assert!(
        painted.contains("◈ /triage (project skill · admitted"),
        "D6's line says which kind contributed: {painted}"
    );
    assert!(
        painted.contains("/triage (skill)"),
        "the door's row names the kind: {painted}"
    );
    assert!(
        painted.contains("printf triaged"),
        "and carries the command that would run, verbatim: {painted}"
    );
    assert!(
        painted.contains("/triage 7"),
        "the pane echoes the line the person typed: {painted}"
    );
}

/// A skill is a row in the `/` picker beside the commands and the namespaces,
/// with its own `description` in the second column.
///
/// **The mutants:** `WithCommands::over` filtering to `Kind::Command` reddens
/// the first assertion, and a project's skills would be unfindable from
/// inside a session; the fallback column reading `command.source().word()`
/// reddens the second, and an undescribed skill would be labelled with a
/// command's word.
#[test]
fn an_admitted_skill_is_a_row_in_the_picker() {
    let scratch = crate::commands::fixtures::Scratch::new();
    scratch.project_command(
        "triage.skill",
        &crate::commands::fixtures::file(
            "description = \"triage one issue\"\n",
            "Triage issue $1.\n",
        ),
    );
    scratch.project_command(
        "tidy.skill",
        &crate::commands::fixtures::file("", "Tidy $1.\n"),
    );
    let (_, surface, _, _) = pump_with_commands(&scratch, admitting_then(&["/ti", "/exit"]));

    let painted = flattened(&surface);
    assert!(
        painted.contains("/triage triage one issue"),
        "the skill narrows to one row carrying its own description: {painted}"
    );
    assert!(
        painted.contains("/tidy project skill"),
        "and an undescribed one says where it came from and which kind it is: {painted}"
    );
}

/// A pointer event that is not the wheel is nothing: no keystroke, so no
/// repaint and no move of the composer's debounce clock.
///
/// Until 2026-09-27 every such event reached the shell as
/// `Struck::Key(Input::default())`. That went through `Composer::key` to
/// `refreshed`, which sets `last_edit = now`, so a moving mouse kept ADR-0005
/// D3's 250 ms debounce from ever elapsing and repainted the frame once per
/// report: 300 repaints and 8,100 bytes for 300 reports, measured on the
/// release binary at `2a7544b`.
///
/// **The mutant:** the old arm, `_ => Struck::Key(Input::default())`, which
/// prints the event and what it became.
#[test]
fn a_pointer_event_that_is_not_the_wheel_is_nothing() {
    use ratatui_crossterm::crossterm::event::{
        Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    let at = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: 12,
            row: 7,
            modifiers: KeyModifiers::NONE,
        })
    };
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Drag(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Right),
        MouseEventKind::Moved,
        MouseEventKind::ScrollLeft,
        MouseEventKind::ScrollRight,
    ] {
        let became = crate::terminal::source::struck_for(at(kind));
        assert_eq!(
            became, None,
            "the pointer event {kind:?} became {became:?}, and anything it becomes repaints the \
             frame and restarts the composer's debounce"
        );
    }
}

/// The wheel is its own input, and a key is still a key.
///
/// **The accepting sibling** of the check above: an implementation that
/// dropped every pointer event would satisfy that one and lose the wheel.
///
/// **The mutant:** the pre-2026-09-27 spelling, `Shift+PageUp`, which prints
/// what a notch became.
#[test]
fn the_wheel_is_its_own_input_and_a_key_is_still_a_key() {
    use ratatui_crossterm::crossterm::event::{
        Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind,
    };
    use zaru_tui::shell::{Struck, Wheel};
    let at = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: 12,
            row: 7,
            modifiers: KeyModifiers::NONE,
        })
    };
    for (kind, wheel) in [
        (MouseEventKind::ScrollUp, Wheel::Up),
        (MouseEventKind::ScrollDown, Wheel::Down),
    ] {
        let became = crate::terminal::source::struck_for(at(kind));
        assert_eq!(
            became,
            Some(Struck::Wheel(wheel)),
            "a wheel notch {kind:?} became {became:?} rather than an input of its own"
        );
    }
    let page_up = crate::terminal::source::struck_for(Event::Key(KeyEvent::new(
        KeyCode::PageUp,
        KeyModifiers::SHIFT,
    )));
    assert!(
        matches!(&page_up, Some(Struck::Key(input)) if input.key == zaru_tui::shell::Key::PageUp && input.shift),
        "a physical Shift+PageUp became {page_up:?}"
    );
}

/// With `terminal.mouse = false`, arming asks for bracketed paste and no mouse
/// mode, and disarming still resets both, so a terminal something else left
/// holding the mouse is given back clean too.
///
/// **The accepting sibling** of the check above, which an `arm` that ignored
/// its argument would satisfy.
///
/// **The mutant:** `arm` writing the wheel's modes whatever it is told.
#[test]
fn arming_with_the_mouse_left_to_the_terminal_asks_for_paste_alone() {
    let mut armed = Vec::new();
    crate::terminal::driver::arm(&mut armed, false).expect("a vector never fails to be written to");
    assert_eq!(
        String::from_utf8(armed.clone()).expect("the sequence is ASCII"),
        "\u{1b}[?2004h",
        "with the mouse left to the terminal, arming wrote {:?}",
        String::from_utf8_lossy(&armed)
    );
}

// ------------------------------- ADR-0016 D3: a part of the harness that dies

/// How long a check waits for a session to end after a part of it has died,
/// before calling it one that did not.
///
/// A deadline on a condition rather than an interval anything waits out: the
/// fixed pump ends within one poll of the panic, and the budget is for a
/// loaded machine.
const A_PART_DIES_WITHIN: core::time::Duration = core::time::Duration::from_secs(5);

/// **A task on the session's runtime that panics ends the session at once, as
/// a defect**, rather than leaving a person typing into a harness with a part
/// gone until they leave.
///
/// # The defect this holds shut
///
/// The session's runtime is current-thread, so the three tasks
/// `terminal::open` spawns on it — the notes corpus's refresh, the persona's
/// refresh and the signal listener — and the tasks `rmcp` and `hyper` spawn on
/// it are polled on the thread the boundary's body runs on. A panic in one
/// reaches the boundary's hook as the harness's own, and tokio then swallows
/// it: the task's handle is dropped, so nothing ever joins it. The pump never
/// noticed, the session ran on, and the report appeared only when the person
/// left — measured here as a session still open five seconds after the panic.
///
/// The session is the product's own pump over a source that never ends, as a
/// person who has not left is; the task is spawned on the runtime the way
/// `terminal::open` spawns its three.
///
/// **The mutant is the pump not racing `failure::a_part_of_the_harness_has_died`**,
/// after which the session is still open at the deadline.
#[test]
fn a_task_on_the_sessions_runtime_that_panics_ends_the_session_as_a_defect() {
    let mut ended_by_itself: Option<bool> = None;
    let guarded = crate::failure::fixtures::serialised(|| {
        crate::failure::guard(VERSION, REPORT_AT, || {
            let runtime =
                crate::compose::turn::runtime().expect("a current-thread runtime for the session");
            let restores: Restores = Arc::new(AtomicUsize::new(0));
            let mut surface = Recording::wide(Arc::clone(&restores), 72);
            // A person who has not left: the reader waits for its stop flag
            // and sends nothing, so the source never ends.
            let source = Source::over(|_sender, stop| {
                while !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(crate::terminal::source::POLL);
                }
            });
            let home = crate::config::Home::none();
            let runner = crate::cli::Run {
                version: VERSION,
                report_at: REPORT_AT,
                home: &home,
                variables: &crate::config::Variables::none(),
            };
            let mut shell = shell();
            let mut turns = Turnable::Cannot(vec![zaru_tui::shell::port::Line::new(
                Register::Failed,
                CANNOT.to_owned(),
            )]);
            let trie = NotesTrie::nothing_cached(WORKSPACE);
            let mut extensions = no_commands();
            runtime.spawn(async {
                panic!("a task on the session's runtime failed");
            });
            // Built inside the runtime, because a timer is the runtime's.
            let pumped = runtime.block_on(async {
                tokio::time::timeout(
                    A_PART_DIES_WITHIN,
                    run(
                        &mut shell,
                        &mut surface,
                        &source,
                        &Held::default(),
                        &runner,
                        &trie,
                        &Vocabulary,
                        &crate::terminal::ProjectPaths::under(None),
                        &mut turns,
                        None,
                        &mut extensions,
                    ),
                )
                .await
            });
            ended_by_itself = Some(pumped.is_ok());
        })
    });

    let mut complaints: Vec<String> = Vec::new();
    if ended_by_itself != Some(true) {
        complaints.push(format!(
            "the session was still open {A_PART_DIES_WITHIN:?} after a task on its runtime \
             panicked, so a person goes on typing into a harness with a part gone and the \
             defect waits for them to leave (the pump ended by itself: {ended_by_itself:?})"
        ));
    }
    match guarded {
        crate::failure::Guarded::Defected(caught) => {
            if caught.own_words().as_str() != "a task on the session's runtime failed" {
                complaints.push(format!(
                    "the report is of a panic at {} that said {:?}, not of the task's",
                    caught.report().location(),
                    caught.own_words().as_str()
                ));
            }
        }
        crate::failure::Guarded::Ran(()) => complaints.push(
            "a panic in a task on the session's runtime was handed back as Ran, so the session \
             it broke would exit 0"
                .to_owned(),
        ),
    }
    assert!(complaints.is_empty(), "{}", complaints.join("\n"));
}

// ------------------------------------------ a signal ends the terminal's source

/// A signal ends the source before any key still waiting in it is read, says
/// which signal it was, and keeps the first of two.
///
/// A key typed before the terminal went away is not a task to start after it,
/// so the ending is read first. The second signal of a session winding down
/// does not change what it exits with.
#[test]
fn a_signal_ends_the_source_before_the_keys_waiting_in_it() {
    let source = Source::scripted(typed("a task typed just before"));
    let ender = source.ender();
    assert_eq!(
        source.ended_by(),
        None,
        "a source nothing ended says it was ended"
    );

    ender.end(1);
    ender.end(15);

    assert_eq!(
        source.ended_by(),
        Some(1),
        "the first signal is not the one kept"
    );
    assert_eq!(
        source.try_next(),
        Taken::Ended,
        "a key still waiting was handed over after a signal ended the source"
    );
    assert_eq!(
        futures_lite_block_on(source.next()),
        None,
        "the waiting reader was handed a key after a signal ended the source"
    );
    assert_eq!(
        source.delivered(),
        0,
        "a key left the source after it ended"
    );
}

/// A session its source was ended for by a signal exits with that signal's
/// status, `128 + n`, and has no class: a signal is not a failure of the run.
#[test]
fn a_session_a_signal_ended_exits_with_its_status_and_no_class() {
    for (number, status) in [(1_u8, 129_u8), (2, 130), (15, 143)] {
        let exit = Exit::Signalled(number);
        assert_eq!(
            exit.code(),
            status,
            "signal {number} does not exit {status}"
        );
        assert_eq!(
            exit.class(),
            None,
            "signal {number} was given a failure class"
        );
    }
}

// ------------------------------------------ a question shows what it is about

/// A deep path of the kind a scratch or a monorepo gives, ending in a file
/// whose name must be on the screen.
const DEEP_PATH: &str = "/home/person/projects/monorepo/services/billing/src/level00_directory_name/\
                         level01_directory_name/level02_directory_name/level03_directory_name/\
                         the_file_being_written.txt";

/// A write question as the executor composes one: the product's own heading
/// and indentation for a new file, and the tool call's own answers line.
fn a_write_question(path: &str, lines: usize) -> Question {
    let mut detail = vec![crate::tools::preview::CREATES.to_owned()];
    detail.extend((0..lines).map(|at| format!("  content line {at:03}")));
    Question {
        statement: format!("Allow fs.write {path}?"),
        detail,
        prominent: false,
        answers: crate::tools::prompt::Answers::ToolCall,
        about: Some(crate::tools::About {
            lead: "Allow fs.write".to_owned(),
            subject: crate::tools::Shown::Path(path.to_owned()),
        }),
    }
}

/// The rows a shell paints at `width` by `height`, with a question standing.
fn painted_question(question: &Question, width: u16, height: u16) -> String {
    let mut shell = shell();
    shell.notice(zaru_tui::shell::port::Line::new(
        Register::Plain,
        "user: write the file",
    ));
    shell.notice(zaru_tui::shell::port::Line::new(
        Register::Call,
        "exchange 1, call 1: fs.write",
    ));
    shell.ask(question_for_the_shell(question));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("a test terminal");
    let Ok(_) = terminal.draw(|frame| shell.render(frame, frame.area(), Palette::Monochrome));
    let buffer = terminal.backend().buffer();
    let mut painted = String::new();
    for y in 0..buffer.area.height {
        let row: String = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        painted.push_str(row.trim_end());
        painted.push('\n');
    }
    painted
}

/// **A question shows what it is about first, at every size, whatever follows
/// it.** Nine renderings, committed: a long path, long content, and both, at
/// 80 by 24, 60 by 20 and 120 by 40.
///
/// Measured on `e5b9240` from the binary, before this: a write of 200 lines to
/// a deep path showed the content's last lines and the answers at all three
/// sizes, and the line naming the file was not on the screen.
///
/// Each rendering is held three ways: it matches the committed file; the
/// question's lead and the file's name are on the screen; and where the
/// content did not fit, a row says how many of its lines are not shown. A
/// change that alters what a person sees reddens the first by design:
/// regenerate the named file from the "painted" block the failure prints, and
/// say in the commit what changed and why a person should see it.
///
/// **The mutant:** the rows cut from the top when they do not fit, which is
/// the layout this replaced; it prints that the file's name is not on the
/// screen.
#[test]
fn a_question_shows_what_it_is_about_at_every_size() {
    let cases: [(&str, &str, usize); 3] = [
        ("long-path", DEEP_PATH, 3),
        ("long-content", "/home/person/project/notes.txt", 200),
        ("both", DEEP_PATH, 200),
    ];
    let sizes: [(u16, u16); 3] = [(80, 24), (60, 20), (120, 40)];
    let committed: [(&str, &str); 9] = [
        (
            "long-path-80x24",
            include_str!("captures/question-long-path-80x24.txt"),
        ),
        (
            "long-path-60x20",
            include_str!("captures/question-long-path-60x20.txt"),
        ),
        (
            "long-path-120x40",
            include_str!("captures/question-long-path-120x40.txt"),
        ),
        (
            "long-content-80x24",
            include_str!("captures/question-long-content-80x24.txt"),
        ),
        (
            "long-content-60x20",
            include_str!("captures/question-long-content-60x20.txt"),
        ),
        (
            "long-content-120x40",
            include_str!("captures/question-long-content-120x40.txt"),
        ),
        (
            "both-80x24",
            include_str!("captures/question-both-80x24.txt"),
        ),
        (
            "both-60x20",
            include_str!("captures/question-both-60x20.txt"),
        ),
        (
            "both-120x40",
            include_str!("captures/question-both-120x40.txt"),
        ),
    ];
    let mut differ = Vec::new();
    let mut lost = Vec::new();
    for (case, path, lines) in cases {
        let name = path.rsplit('/').next().expect("a file name");
        for (width, height) in sizes {
            let label = format!("{case}-{width}x{height}");
            let painted = painted_question(&a_write_question(path, lines), width, height);
            let read = painted.lines().collect::<Vec<_>>().join(" ");
            if !painted.contains("Allow fs.write") || !painted.contains(name) {
                lost.push(format!("{label}: the question's lead or the file's name is not on the screen:\n{painted}"));
            }
            if !read.contains("ctrl-c stops the turn") {
                lost.push(format!(
                    "{label}: the answers are not on the screen:\n{painted}"
                ));
            }
            if lines > 10 && !painted.contains("more lines not shown") {
                lost.push(format!(
                    "{label}: nothing says how many lines are not shown:\n{painted}"
                ));
            }
            let held = committed
                .iter()
                .find(|(named, _)| *named == label)
                .map_or("", |(_, text)| *text);
            if held != painted {
                differ.push(format!(
                    "=== capture question-{label}: committed ===\n{held}=== capture \
                     question-{label}: painted ===\n{painted}=== end question-{label} ==="
                ));
            }
        }
    }
    assert!(lost.is_empty(), "{}", lost.join("\n"));
    assert!(
        differ.is_empty(),
        "{} of 9 question captures differ from the committed renderings:\n{}",
        differ.len(),
        differ.join("\n")
    );
}

/// A command and a URL are fitted too: the program and as many arguments as
/// fit, with the count of those not shown; the host and the path's end.
#[test]
fn a_command_and_a_url_keep_their_program_and_their_host() {
    let command = Question {
        statement: "Allow cmd.run python3 -m pytest …?".to_owned(),
        detail: Vec::new(),
        prominent: false,
        answers: crate::tools::prompt::Answers::ToolCall,
        about: Some(crate::tools::About {
            lead: "Allow cmd.run".to_owned(),
            subject: crate::tools::Shown::Command(
                ["python3", "-m", "pytest"]
                    .into_iter()
                    .map(str::to_owned)
                    .chain((0..30).map(|at| format!("tests/test_module_{at:02}.py")))
                    .collect(),
            ),
        }),
    };
    let painted = painted_question(&command, 60, 20);
    assert!(
        painted.contains("python3 -m pytest") && painted.contains("more arguments"),
        "the command's program, its first arguments and the count not shown are not all on \
         the screen:\n{painted}"
    );

    let url = Question {
        statement: "Allow web.fetch https://docs.example.com/…?".to_owned(),
        detail: Vec::new(),
        prominent: false,
        answers: crate::tools::prompt::Answers::Fetch,
        about: Some(crate::tools::About {
            lead: "Allow web.fetch".to_owned(),
            subject: crate::tools::Shown::Url {
                origin: "https://docs.example.com".to_owned(),
                rest: format!(
                    "/{}/the-page-you-asked-for.html",
                    (0..12)
                        .map(|at| format!("section{at:02}"))
                        .collect::<Vec<_>>()
                        .join("/")
                ),
            },
        }),
    };
    let painted = painted_question(&url, 60, 20);
    assert!(
        painted.contains("https://docs.example.com…") && painted.contains("asked-for.html?"),
        "the URL's host and its path's end are not both on the screen:\n{painted}"
    );
}

/// The question a decision composes carries its statement in two parts that
/// read, word for word, as the statement.
#[test]
fn a_decisions_question_says_the_same_thing_in_two_parts() {
    use crate::tools::decision::{Assessment, Decision, Invocation};

    let line = crate::process::CommandLine::split("cargo test --workspace").expect("splits");
    let decision = Decision::reach(
        crate::tools::Mode::Ask,
        &Invocation::running(&line),
        Assessment::default(),
    );
    let question = decision
        .question()
        .expect("a command is asked about in ask mode");
    let about = question.about.expect("a call's question carries its parts");
    assert_eq!(
        about.subject,
        crate::tools::Shown::Command(vec![
            "cargo".to_owned(),
            "test".to_owned(),
            "--workspace".to_owned()
        ])
    );
    let crate::tools::Shown::Command(words) = &about.subject else {
        unreachable!("asserted above")
    };
    assert_eq!(
        format!("{} {}?", about.lead, words.join(" ")),
        question.statement,
        "the two parts do not read as the statement"
    );
}

// ----------------------------------- what a call did, under the call

/// Where a capture's view says the whole is kept: a session directory of the
/// shape a person's machine has.
const KEPT_AT: &str = "/home/person/.zaru/sessions/01JQZX8N3K4M5P6R7S8T9V0W1X/shown-0001.txt";

/// The five calls a person most needs to see the result of, each as the
/// lines the pane paints above it and the view the executor composes.
fn result_cases() -> Vec<(
    &'static str,
    Vec<zaru_tui::shell::port::Line>,
    zaru_core::tool_call::ResultView,
)> {
    use crate::tools::result_view::{Before, change, command};
    use std::path::Path;
    use zaru_tui::shell::port::Line;

    let call = |lines: [&str; 3]| -> Vec<Line> {
        lines
            .into_iter()
            .map(|text| Line::new(Register::Call, text))
            .collect()
    };
    let kept = Some(Path::new(KEPT_AT));

    let long_output: String = (1..=120)
        .map(|n| format!("test tools::reading::tests::case_{n:03} ... ok\n"))
        .chain(core::iter::once(String::from(
            "test result: ok. 120 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.41s\n",
        )))
        .collect();
    let failing_stderr = "   Compiling zaru-cli v0.0.0 (/home/person/zaru-cli/crates/zaru-cli)\n\
error[E0308]: mismatched types\n\
  --> crates/zaru-cli/src/tools/files.rs:218:5\n\
    |\n\
217 | fn line_count(text: &str) -> usize {\n\
    |                              ----- expected `usize` because of return type\n\
218 |     text.matches('\\n').count() as u32\n\
    |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ expected `usize`, found `u32`\n\
\n\
error: could not compile `zaru-cli` (lib) due to 1 previous error\n";
    let before: String = (1..=200)
        .map(|n| format!("    let value_{n:03} = {n};\n"))
        .collect();
    let after: String = (1..=200)
        .map(|n| match n {
            100 => String::from("    let value_100 = compute(100)?;\n    log::debug!(\"value_100 = {value_100}\");\n"),
            101 => String::new(),
            n => format!("    let value_{n:03} = {n};\n"),
        })
        .collect();
    let new_file: String = (1..=40)
        .map(|n| format!("- note {n}: what the model wrote\n"))
        .collect();
    let hostile = "before\n\u{1b}[2J\u{1b}[H\u{1b}]0;PWNED\u{7}\u{1b}[31mred\u{1b}[0m\n\
                   \u{1b}[10;10Hmoved\nvisible\rOVERWRITE\nback\u{8}\u{8}XX\n\u{9b}31m one byte\n\
                   \u{202e}reversed\u{202c}\nafter\n";

    vec![
        (
            "long-output",
            call([
                "exchange 3, call 1: cmd.run",
                "cmd.run cargo test -p zaru-cli — permitted",
                "cmd.run returned · 6204 bytes · 41.20s",
            ]),
            command(0, &long_output, "").finished(kept),
        ),
        (
            "stderr-failing",
            call([
                "exchange 2, call 1: cmd.run",
                "cmd.run cargo build — permitted",
                "cmd.run reported a failure · 612 bytes · 3.05s",
            ]),
            command(101, "", failing_stderr).finished(kept),
        ),
        (
            "edit-middle",
            call([
                "exchange 4, call 1: fs.edit",
                "fs.edit /home/person/project/src/values.rs — permitted",
                "fs.edit returned · 188 bytes · 0.01s",
            ]),
            change(
                "src/values.rs",
                "changed",
                &Before::Text(before),
                &Before::Text(after),
            )
            .finished(kept),
        ),
        (
            "new-file",
            call([
                "exchange 5, call 1: fs.write",
                "fs.write /home/person/project/notes/plan.md — permitted",
                "fs.write returned · 140 bytes · 0.01s",
            ]),
            change(
                "notes/plan.md",
                "replaced",
                &Before::Absent,
                &Before::Text(new_file),
            )
            .finished(kept),
        ),
        (
            "hostile",
            call([
                "exchange 6, call 1: cmd.run",
                "cmd.run python3 hostile.py — permitted",
                "cmd.run returned · 195 bytes · 0.02s",
            ]),
            command(0, hostile, "\u{1b}[?1049h on standard error\n").finished(kept),
        ),
    ]
}

/// The rows a shell paints at `width` by `height` after a call and its view.
fn painted_result(
    call: &[zaru_tui::shell::port::Line],
    view: &zaru_core::tool_call::ResultView,
    width: u16,
    height: u16,
) -> (String, Vec<String>) {
    let mut shell = shell();
    for line in call {
        shell.notice(line.clone());
    }
    for line in crate::terminal::vocabulary::shown_lines(view) {
        shell.notice(line);
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("a test terminal");
    let Ok(_) = terminal.draw(|frame| shell.render(frame, frame.area(), Palette::Monochrome));
    let buffer = terminal.backend().buffer();
    let mut painted = String::new();
    let mut cells = Vec::new();
    for y in 0..buffer.area.height {
        let row: String = (0..buffer.area.width)
            .map(|x| {
                cells.push(buffer[(x, y)].symbol().to_owned());
                buffer[(x, y)].symbol()
            })
            .collect();
        painted.push_str(row.trim_end());
        painted.push('\n');
    }
    (painted, cells)
}

/// **After a call, the pane shows what it did, under the call, at every
/// size.** Fifteen renderings, committed: a command with long output, a
/// command that failed on standard error, an edit in the middle of a file, a
/// new file and hostile output, at 80 by 24, 60 by 20 and 120 by 40.
///
/// Measured on `c1769f6` from the binary, before this: every call painted its
/// byte count and nothing of what it printed or changed.
///
/// Each rendering is held four ways: it matches the committed file; the
/// view's summary is on the screen; the whole view fits the pane with the
/// call's last line above it; and no cell holds a control character. A
/// change that alters what a person sees reddens the first by design:
/// regenerate the named file from the "painted" block the failure prints, and
/// say in the commit what changed and why a person should see it.
///
/// **The mutant:** painting the view's rows as wrapped lines rather than one
/// row each, which prints that the view does not fit the pane at 60 by 20.
#[test]
fn a_calls_view_is_painted_under_it_at_every_size() {
    let sizes: [(u16, u16); 3] = [(80, 24), (60, 20), (120, 40)];
    let committed: [(&str, &str); 15] = [
        (
            "long-output-80x24",
            include_str!("captures/result-long-output-80x24.txt"),
        ),
        (
            "long-output-60x20",
            include_str!("captures/result-long-output-60x20.txt"),
        ),
        (
            "long-output-120x40",
            include_str!("captures/result-long-output-120x40.txt"),
        ),
        (
            "stderr-failing-80x24",
            include_str!("captures/result-stderr-failing-80x24.txt"),
        ),
        (
            "stderr-failing-60x20",
            include_str!("captures/result-stderr-failing-60x20.txt"),
        ),
        (
            "stderr-failing-120x40",
            include_str!("captures/result-stderr-failing-120x40.txt"),
        ),
        (
            "edit-middle-80x24",
            include_str!("captures/result-edit-middle-80x24.txt"),
        ),
        (
            "edit-middle-60x20",
            include_str!("captures/result-edit-middle-60x20.txt"),
        ),
        (
            "edit-middle-120x40",
            include_str!("captures/result-edit-middle-120x40.txt"),
        ),
        (
            "new-file-80x24",
            include_str!("captures/result-new-file-80x24.txt"),
        ),
        (
            "new-file-60x20",
            include_str!("captures/result-new-file-60x20.txt"),
        ),
        (
            "new-file-120x40",
            include_str!("captures/result-new-file-120x40.txt"),
        ),
        (
            "hostile-80x24",
            include_str!("captures/result-hostile-80x24.txt"),
        ),
        (
            "hostile-60x20",
            include_str!("captures/result-hostile-60x20.txt"),
        ),
        (
            "hostile-120x40",
            include_str!("captures/result-hostile-120x40.txt"),
        ),
    ];
    let mut differ = Vec::new();
    let mut lost = Vec::new();
    for (case, call, view) in result_cases() {
        for (width, height) in sizes {
            let label = format!("{case}-{width}x{height}");
            let (painted, cells) = painted_result(&call, &view, width, height);
            if !painted.contains(view.summary.as_str()) {
                lost.push(format!(
                    "{label}: the view's summary is not on the screen:\n{painted}"
                ));
            }
            let call_line = call
                .last()
                .map(|line| line.text.as_str())
                .unwrap_or_default();
            if !painted.contains(call_line) {
                lost.push(format!(
                    "{label}: the view does not fit the pane with the call's line above it:\n{painted}"
                ));
            }
            let controls: Vec<&String> = cells
                .iter()
                .filter(|cell| cell.chars().any(char::is_control))
                .collect();
            if !controls.is_empty() {
                lost.push(format!(
                    "{label}: cells hold control characters: {controls:?}"
                ));
            }
            let held = committed
                .iter()
                .find(|(named, _)| *named == label)
                .map_or("", |(_, text)| *text);
            if held != painted {
                differ.push(format!(
                    "=== capture result-{label}: committed ===\n{held}=== capture \
                     result-{label}: painted ===\n{painted}=== end result-{label} ==="
                ));
            }
        }
    }
    assert!(lost.is_empty(), "{}", lost.join("\n"));
    assert!(
        differ.is_empty(),
        "{} of 15 result captures differ from the committed renderings:\n{}",
        differ.len(),
        differ.join("\n")
    );
}

/// **What a person watched and what they read back are the same rows.** A
/// view recorded on the transcript replays as the lines the live pane
/// painted for it, and nothing of it is a message, so the conversation
/// rebuilt from the same records does not hold it.
///
/// The mutant: replaying `Record::TurnLoop` through `turn_line` alone, which
/// paints nothing for a view on `--resume`.
#[test]
fn a_recorded_view_replays_as_the_live_pane_painted_it_and_is_not_conversation() {
    let view = crate::tools::result_view::command(1, "", "one\ntwo\n").finished(None);
    let event = zaru_core::tool_call::Event::ToolShown {
        round: 1,
        call: 1,
        name: String::from("cmd.run"),
        view: view.clone(),
    };
    let live = crate::terminal::vocabulary::turn_lines(&event);
    let replayed = Pane::of(&[Record::TurnLoop(event.clone())]).lines();
    assert_eq!(
        replayed, live,
        "a view replays differently from how the live pane painted it"
    );
    assert_eq!(live.len(), 3, "the summary and two rows: {live:?}");

    let rebuilt = crate::compose::conversation_of(&[Record::TurnLoop(event)]);
    assert!(
        rebuilt.exchanges().is_empty(),
        "a view was rebuilt into the conversation the model is sent: {:?}",
        rebuilt.exchanges()
    );
}

/// A provider's retry is one line on the painted frame, as it is decided.
///
/// A retry waits, up to thirty seconds, and a pane that says nothing while it
/// does is the harness hiding its work. The line is the one
/// `providers::resilience::Retrying` composes, and it reaches the frame the
/// moment the narrator is told, before the wait begins.
#[test]
fn a_provider_retry_is_painted_on_the_frame_as_it_is_decided() {
    use crate::compose::Narrator;
    use crate::providers::resilience::{Cause, Retrying};
    use crate::terminal::driver::PaneNarrator;

    let line = Retrying {
        cause: Cause::Status(429),
        retry: 1,
        of: 3,
        wait: core::time::Duration::from_secs(2),
    }
    .to_string();
    let mut shell = shell();
    let restores: Restores = Arc::new(AtomicUsize::new(0));
    let mut surface = Recording::of(Arc::clone(&restores));
    let contended = {
        let pane = std::sync::Mutex::new(TurnPane::during(&mut shell, &mut surface, &STOPPED));
        let narrator = PaneNarrator::over(&pane);
        narrator.announce_retry(&line);
        narrator.contended()
    };
    assert_eq!(contended, 0, "the retry was dropped on a contended lock");
    assert_eq!(
        surface.frames.len(),
        1,
        "a retry paints when it is decided, not with the turn's end"
    );
    let frame = surface.frames[0].join("\n");
    assert!(
        frame.contains(&as_far_as_the_frame_shows(
            "retry 1 of 3 in 2 s after HTTP 429"
        )),
        "the frame does not carry the retry's line:\n{frame}"
    );
}

/// [ADR-0001] D2: a session's tier is "immutable for the life of a session.
/// Changing it starts a new session."
///
/// **Security (zaru ITEM-1485).** Until 2026-12-22 opening an existing session
/// re-resolved the tier from configuration and never read back the tier
/// `meta.toml` recorded, so a session started at `contained` and resumed with
/// `--runtime bare` ran its next turn at `bare`. Here the session records
/// `contained` and is opened through [`crate::terminal::open::resolve`], which
/// every entry point and every in-session switch goes through.
///
/// The **accepting sibling** opens the same session at `contained`, so the
/// refusal is about the tier and not about the session.
///
/// [ADR-0001]: https://100monkeys-ai.cortex.page/zaru/p/adrs/0001-runtime-tiers
#[test]
fn a_session_started_at_contained_is_refused_at_bare_and_opens_at_contained() {
    use crate::config::Layer;
    use crate::runtime::{ResolvedTier, Tier};
    use crate::session::{Meta, MetaFile, MetaStore as _, SessionStore};

    let scratch = crate::credentials::fixtures::ScratchRoot::new();
    let home = crate::config::Home::at(scratch.store_root());
    let root = SessionStore::root_in(&home).expect("a scratch home has a session root");
    let id = crate::session::fixtures::id_at(1_700_000_000_000, 201);
    let session = SessionStore::open(root)
        .expect("the scratch session store opens")
        .start(id.clone())
        .expect("staging: a session directory");
    let mut meta = MetaFile::at(session.meta_path());
    meta.write(&Meta::new(
        ResolvedTier::supplied(Tier::Contained, Layer::Flag),
        None,
        None,
        std::path::PathBuf::new(),
        crate::session::id::Millis::new(1_700_000_000_000),
    ))
    .expect("staging: the session records `contained`");

    let opened_at = |tier: &str| {
        crate::terminal::open::resolve(
            &Opening::Existing(id.clone()),
            &home,
            &crate::config::Variables::none(),
            VERSION,
            REPORT_AT,
            &Overrides {
                tier: Some(tier.to_owned()),
                ..Overrides::default()
            },
        )
    };

    let refused = opened_at("bare").expect_err(
        "a session that recorded `contained` was opened at `bare`, so its tier changed for the \
         rest of its life (ADR-0001 D2)",
    );
    let Exit::Failed(classified) = &*refused else {
        panic!("opening at another tier must be a failure, and this one was not")
    };
    assert_eq!(
        classified.exit_code(),
        2,
        "a tier change is the person's to make by starting a new session: {classified:?}"
    );
    let said = format!("{classified:?}");
    for needle in ["contained", "bare", "new session"] {
        assert!(
            said.contains(needle),
            "the refusal does not say {needle:?}, so a person is not told which tier the session \
             holds, which one they asked for, or how to get it: {said}"
        );
    }

    assert_eq!(
        opened_at("contained").expect("the session opens at the tier it recorded"),
        id,
        "the accepting sibling opened some other session"
    );
}
