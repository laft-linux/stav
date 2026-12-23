//! Runs `stav repl` on a pseudoterminal and types into it.

#![cfg(unix)]

mod support;
#[path = "support/terminal.rs"]
mod terminal;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::thread;
use std::time::Instant;

use nix::sys::signal::Signal;

use support::{fixture, stav};
use terminal::{LIMIT, Terminal};

const PROMPT: &str = "stav> ";
const UP: &str = "\x1b[A";
const RIGHT: &str = "\x1b[C";
const LEFT: &str = "\x1b[D";
const CTRL_C: &str = "\x03";
const CTRL_D: &str = "\x04";
const CTRL_R: &str = "\x12";

/// What the editor writes when it hands the terminal back.
const HANDED_BACK: &str = "\x1b[?2004l";

/// Starts a session in `dir` and waits for its first prompt.
fn session(dir: &Path, args: &[&str]) -> Terminal {
    session_with(dir, args, &[("TERM", "xterm")])
}

fn session_with(dir: &Path, args: &[&str], variables: &[(&str, &str)]) -> Terminal {
    let mut argv = vec!["repl"];
    argv.extend_from_slice(args);
    let mut terminal = Terminal::start(dir, &argv, |command| {
        command
            .env_remove("NO_COLOR")
            .env_remove("TERM_PROGRAM")
            .envs(variables.iter().copied());
    });
    terminal.wait_for(PROMPT);
    terminal
}

/// Types `text` and Enter, and waits until `answer` stands on lines of its
/// own and the next prompt follows.
fn answer(terminal: &mut Terminal, text: &str, answer: &str) {
    terminal.send(text);
    terminal.send("\r");
    terminal.wait_for(&format!("\n{answer}\n"));
    terminal.wait_for(PROMPT);
}

/// Ends the session, and returns its exit status.
fn quit(terminal: &mut Terminal) -> Option<i32> {
    terminal.send(CTRL_D);
    terminal.finish().0.code()
}

fn history(dir: &Path) -> String {
    fs::read_to_string(dir.join("state/stav/repl_history")).expect("the history is written")
}

#[test]
fn a_line_can_be_edited() {
    let dir = fixture("terminal_edit", &[]);
    let mut terminal = session(&dir, &[]);
    answer(&mut terminal, &format!("(1 + 3){LEFT}{LEFT}2 * "), "7");
    assert_eq!(quit(&mut terminal), Some(0));
}

#[test]
fn a_wide_character_takes_two_columns() {
    let dir = fixture("terminal_wide", &[]);
    let mut terminal = session(&dir, &[]);
    terminal.send("\"\u{65e5}\u{672c}\"");
    terminal.wait_for("\"\u{65e5}\u{672c}\"");
    terminal.send(LEFT);
    terminal.wait_for("\x1b[D");
    terminal.send(LEFT);
    terminal.wait_for("\x1b[2D");
    // The prompt takes 6 columns, the quote 1 and each character 2.
    terminal.send("x");
    terminal.wait_for("\x1b[10C");
    answer(&mut terminal, "", "\"\u{65e5}x\u{672c}\"");
}

#[test]
fn a_construct_of_several_lines_is_one_entry_of_the_history() {
    let dir = fixture("terminal_history", &[]);
    let mut first = session(&dir, &[]);
    first.send("fn sum(\r  a: Int, b: Int) -> Int =\r  a + b\r");
    first.wait_for("  a + b");
    first.wait_for(PROMPT);
    answer(&mut first, "  50 + 1", "51");
    answer(&mut first, "sum(1, 2)", "3");
    assert_eq!(quit(&mut first), Some(0));
    let entries = "#V2\nfn sum(\\n  a: Int, b: Int) -> Int =\\n  a + b\nsum(1, 2)\n";
    assert_eq!(history(&dir), entries);
    let mode = |path: &str| fs::metadata(dir.join(path)).unwrap().permissions().mode();
    assert_eq!(mode("state/stav/repl_history") & 0o777, 0o600);
    assert_eq!(mode("state/stav") & 0o777, 0o700);

    let mut second = session(&dir, &[]);
    second.send(UP);
    second.wait_for("sum(1, 2)");
    second.send(UP);
    second.wait_for("  a + b");
    second.send(" + 100\r");
    second.wait_for(HANDED_BACK);
    second.wait_for(PROMPT);
    second.send(CTRL_R);
    second.wait_for("reverse-i-search");
    answer(&mut second, "(1,", "103");
}

#[test]
fn an_old_construct_is_changed_in_any_line() {
    let dir = fixture("terminal_change", &[]);
    let mut terminal = session(&dir, &[]);
    terminal.send("[\r  1,\r  2,\r]\r");
    terminal.wait_for("[\n  1,\n  2\n]\n");
    terminal.wait_for(PROMPT);
    terminal.send(&format!("{UP}{UP}{UP}{RIGHT}{RIGHT}0"));
    terminal.send("\r");
    terminal.wait_for("[\n  10,\n  2\n]\n");
}

#[test]
fn several_lines_can_be_pasted() {
    let dir = fixture("terminal_paste", &[]);
    let mut terminal = session(&dir, &[]);
    terminal.send("\x1b[200~let a = 1\nlet b = [\n\ta,\n  2]\nlen(b) + 40\x1b[201~");
    terminal.send("\r");
    terminal.wait_for("\n1\n[\n  1,\n  2\n]\n42\n");
    terminal.wait_for(PROMPT);
    terminal.send("let c = 3\rc +\r4\rc + 50\r");
    terminal.wait_for("\n7\n");
    terminal.wait_for("\n53\n");
    terminal.wait_for(PROMPT);
    terminal.send(CTRL_D);
    terminal.finish();
    assert_eq!(
        history(&dir),
        "#V2\nlet a = 1\nlet b = [\\n\ta,\\n  2]\nlen(b) + 40\nlet c = 3\nc +\\n4\nc + 50\n"
    );
}

#[test]
fn an_unfinished_construct_ends_at_a_blank_line_or_an_interrupt() {
    let dir = fixture("terminal_unfinished", &[]);
    let mut terminal = session(&dir, &[]);
    answer(&mut terminal, "let kept = 1", "1");
    terminal.send("1 +\r");
    terminal.wait_for("1 +");
    terminal.send(CTRL_C);
    terminal.wait_for(HANDED_BACK);
    terminal.wait_for(PROMPT);
    answer(&mut terminal, "kept + 5", "6");
    terminal.send("1 +\r\r");
    terminal.wait_for("expected an expression, found the end of the input");
    terminal.wait_for(PROMPT);
    assert_eq!(quit(&mut terminal), Some(1));
}

#[test]
fn an_interrupt_ends_a_long_evaluation() {
    let dir = fixture("terminal_interrupt", &[]);
    let mut terminal = session(&dir, &["--fuel", "1000000000000"]);
    let mode = terminal.mode();
    let inner = "fold(range(0, 10000), n, fn(b: Int, m: Int) -> Int = b + m)";
    terminal.send(&format!(
        "fold(range(0, 100000), 0, fn(a: Int, n: Int) -> Int = a + {inner})\r"
    ));
    terminal.wait_for(HANDED_BACK);
    assert_ne!(terminal.mode(), mode);
    let deadline = Instant::now() + LIMIT;
    while !history(&dir).contains("fold(range") {
        assert!(Instant::now() < deadline, "the construct is not kept");
        thread::yield_now();
    }
    terminal.signal(Signal::SIGINT);
    let (status, _) = terminal.finish();
    assert_eq!(status.signal(), Some(Signal::SIGINT as i32));
}

#[test]
fn every_way_out_restores_the_terminal() {
    let dir = fixture("terminal_restored", &[]);
    let mut plain = session_with(&dir, &[], &[("TERM", "dumb")]);
    let cooked = plain.mode();
    plain.send(CTRL_D);
    plain.finish();
    for (keys, code) in [(CTRL_D, 0), (":quit\r", 0), ("1 / 0\r:quit\r", 1)] {
        let mut terminal = session(&dir, &[]);
        assert_ne!(terminal.mode(), cooked);
        terminal.send(keys);
        assert_eq!(terminal.finish().0.code(), Some(code));
        assert_eq!(terminal.mode(), cooked, "{keys:?}");
    }
    for signal in [Signal::SIGTERM, Signal::SIGHUP] {
        let mut terminal = session(&dir, &[]);
        terminal.signal(signal);
        let (status, rest) = terminal.finish();
        assert_eq!(status.signal(), Some(signal as i32));
        assert_eq!(terminal.mode(), cooked, "{signal}");
        assert!(rest.ends_with(HANDED_BACK), "{rest:?}");
    }
}

#[test]
fn the_tab_key_completes_names_fields_and_commands() {
    let dir = fixture(
        "terminal_completion",
        &[("lib.stav", "fn half_of(n: Int) -> Int = n - 1\n")],
    );
    let mut terminal = session(&dir, &[]);
    terminal.send("struct Point { left_edge: Int, left_side: Int }\r");
    terminal.wait_for(HANDED_BACK);
    terminal.wait_for(PROMPT);
    terminal.send("let point_a = Point { left_edge = 8, left_side = 9 }\r");
    terminal.wait_for("\n}\n");
    terminal.wait_for(PROMPT);
    terminal.send("import \"./lib.stav\" as lib\r");
    terminal.wait_for(HANDED_BACK);
    terminal.wait_for(PROMPT);
    answer(&mut terminal, "point_\t.left_e\t", "8");
    answer(&mut terminal, "lib.\t(\r  point_\t.left_s\t)", "8");
    answer(&mut terminal, ":ty\t point_\t", "Point");
    terminal.send("point_a.le\t");
    let list = terminal.wait_for("left_side");
    assert!(list.contains("left_edge"), "{list}");
    terminal.send(CTRL_C);
    terminal.wait_for(HANDED_BACK);
    terminal.wait_for(PROMPT);
    terminal.send("let first: Po\t = point_a, let second = fir\t.left_edge\r");
    terminal.wait_for("\"left_edge\": 8");
    terminal.wait_for(PROMPT);
    answer(&mut terminal, "second", "8");
}

#[test]
fn completion_offers_no_name_that_the_session_adds() {
    let dir = fixture("terminal_added", &[]);
    let mut terminal = session(&dir, &[]);
    terminal.send("let aaaa = 1\r");
    terminal.wait_for("\n1\n");
    terminal.wait_for(PROMPT);
    answer(&mut terminal, "aaa\t", "1");
}

#[test]
fn a_plain_terminal_gets_a_plain_session() {
    let dir = fixture("terminal_plain", &[]);
    let mut terminal = session_with(&dir, &[], &[("TERM", "dumb")]);
    terminal.send("1 +\n");
    terminal.wait_for("  ... ");
    terminal.send("2\n");
    terminal.wait_for("3\nstav> ");
    terminal.send("1 / \"\\n");
    terminal.send("\"\n");
    let error = terminal.wait_for(PROMPT);
    assert!(!error.contains('\x1b'), "{error:?}");
    terminal.send(CTRL_D);
    let (status, rest) = terminal.finish();
    assert_eq!((status.code(), rest.as_str()), (Some(1), "\n"));
    assert!(!dir.join("state").exists());
}

#[test]
fn a_session_without_colors_keeps_the_editor() {
    let dir = fixture("terminal_no_color", &[]);
    let mut terminal = session_with(&dir, &[], &[("TERM", "xterm"), ("NO_COLOR", "1")]);
    answer(&mut terminal, "40 + 2", "42");
    terminal.send("1 / \"\"\r");
    let error = terminal.wait_for(PROMPT);
    assert!(!error.contains("\x1b[3"), "{error:?}");
    assert_eq!(history(&dir), "#V2\n40 + 2\n1 / \"\"\n");
}

#[test]
fn two_sessions_keep_the_history_of_both() {
    let dir = fixture("terminal_two", &[]);
    let mut sessions = [session(&dir, &[]), session(&dir, &[])];
    for number in 10..14 {
        for (index, terminal) in sessions.iter_mut().enumerate() {
            answer(
                terminal,
                &format!("{number}{index} + 0"),
                &format!("{number}{index}"),
            );
        }
    }
    let entries: Vec<String> = (10..14)
        .flat_map(|number| [0, 1].map(|index| format!("{number}{index} + 0")))
        .collect();
    assert_eq!(history(&dir), format!("#V2\n{}\n", entries.join("\n")));
}

#[test]
fn the_history_keeps_a_thousand_constructs() {
    let dir = fixture("terminal_thousand", &[]);
    let old: String = (0..1_200).map(|number| format!("{number}\n")).collect();
    fs::create_dir_all(dir.join("state/stav")).unwrap();
    fs::write(dir.join("state/stav/repl_history"), format!("#V2\n{old}")).unwrap();
    let mut terminal = session(&dir, &[]);
    answer(&mut terminal, "7 + 7", "14");
    let history = history(&dir);
    assert_eq!(history.lines().count(), 1_001);
    assert!(history.starts_with("#V2\n201\n") && history.ends_with("1199\n7 + 7\n"));
}

#[test]
fn a_session_goes_on_without_its_history() {
    let dir = fixture("terminal_no_history", &[("state", "a file")]);
    let mut terminal = Terminal::start(&dir, &["repl"], |command| {
        command.env_remove("NO_COLOR").env("TERM", "xterm");
    });
    terminal.wait_for("warning: the history is kept in memory only");
    terminal.wait_for(PROMPT);
    answer(&mut terminal, "1 + 1", "2");
    terminal.send(UP);
    answer(&mut terminal, " + 1", "3");
    assert_eq!(quit(&mut terminal), Some(0));

    fs::remove_file(dir.join("state")).unwrap();
    let mut terminal = session(&dir, &["--no-history"]);
    answer(&mut terminal, "1 + 1", "2");
    terminal.send(UP);
    answer(&mut terminal, " + 1", "3");
    assert_eq!(quit(&mut terminal), Some(0));
    let script = stav(&dir, &["repl"], "1 + 1\n");
    assert_eq!(script, "status: 0\n--- stdout\n2\n--- stderr\n");
    assert!(!dir.join("state").exists());
}
