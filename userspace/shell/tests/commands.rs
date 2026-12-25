//! Host tests of the shell's command interpreter.

#[cfg(test)]
mod tests {
    use {
        shell::{
            Board, Command, Console, Edit, Failure, FileError, Found, HELP, LINE_BYTES, LineEditor,
            Listed, MAX_OUTPUTS, Outcome, Output, execute, parse, print_number,
        },
        vesper_input_event::{
            record::{Event, KEY_DOWN, KEY_REPEAT, KEY_UP, Kind},
            usage::{code, keyboard, page},
        },
    };

    #[derive(Default)]
    struct Screen(String);

    impl Console for Screen {
        fn print(&mut self, text: &str) {
            self.0.push_str(text);
        }

        fn write(&mut self, bytes: &[u8]) {
            self.0.push_str(&String::from_utf8_lossy(bytes));
        }
    }

    /// The card's files: node `index + 1` is the entry at `index`, in the
    /// directory of node `parent` (0 is the root), with its bytes or none for
    /// a directory.
    const CARD: &[(u64, &str, Option<&[u8]>)] = &[
        (0, "hello.txt", Some(b"vesper fs hello\n")),
        (0, "A Long File Name.txt", Some(b"long name\n")),
        (0, "docs", None),
        (3, "nested.txt", Some(b"nested\n")),
        (3, "two lines.txt", Some(b"first line\nsecond, unended")),
    ];

    /// Bytes one fake read gives at most, and entries one fake listing: few,
    /// so the commands must ask again.
    const READ_BYTES: usize = 5;
    const LIST_ENTRIES: usize = 2;

    #[derive(Default)]
    struct FakeBoard {
        led: Option<bool>,
        fail: Option<Failure>,
        outputs: Vec<Output>,
        /// What every file operation answers instead.
        file_error: Option<FileError>,
        /// Reads from this position on fail.
        reads_fail_from: Option<u64>,
    }

    /// `value` as an index; the fakes only see small ones.
    fn index(value: u64) -> usize {
        usize::try_from(value).expect("a small index")
    }

    fn found(node: u64) -> Found {
        match node.checked_sub(1).map(|at| CARD[index(at)]) {
            None => Found {
                node: 0,
                size: 0,
                directory: true,
            },
            Some((_, _, bytes)) => Found {
                node,
                size: bytes.map_or(0, |bytes| bytes.len() as u64),
                directory: bytes.is_none(),
            },
        }
    }

    impl FakeBoard {
        /// The board's pair: HDMI, and the panel to its right.
        fn with_outputs() -> Self {
            Self {
                outputs: vec![
                    Output {
                        id: 1,
                        x: 0,
                        y: 0,
                        width: 1024,
                        height: 600,
                        turns: 0,
                        width_mm: 180,
                        height_mm: 130,
                    },
                    Output {
                        id: 0,
                        x: 1024,
                        y: 0,
                        width: 240,
                        height: 320,
                        turns: 0,
                        width_mm: 34,
                        height_mm: 45,
                    },
                ],
                ..Self::default()
            }
        }

        fn output(&mut self, id: u32) -> Result<&mut Output, Failure> {
            self.outputs
                .iter_mut()
                .find(|output| output.id == id)
                .ok_or(Failure {
                    status: 9,
                    detail: u64::from(id),
                })
        }
    }

    impl Board for FakeBoard {
        fn set_led(&mut self, on: bool) -> Result<(), Failure> {
            match self.fail {
                Some(failure) => Err(failure),
                None => {
                    self.led = Some(on);
                    Ok(())
                }
            }
        }

        fn outputs(&mut self, into: &mut [Output; MAX_OUTPUTS]) -> Result<usize, Failure> {
            if let Some(failure) = self.fail {
                return Err(failure);
            }
            for (slot, output) in into.iter_mut().zip(&self.outputs) {
                *slot = *output;
            }
            Ok(self.outputs.len().min(MAX_OUTPUTS))
        }

        fn turn_output(&mut self, id: u32, turns: u8) -> Result<(), Failure> {
            let output = self.output(id)?;
            if (output.turns + turns) % 2 == 1 {
                core::mem::swap(&mut output.width, &mut output.height);
            }
            output.turns = turns;
            Ok(())
        }

        fn move_output(&mut self, id: u32, x: i32, y: i32) -> Result<(), Failure> {
            let output = self.output(id)?;
            output.x = x;
            output.y = y;
            Ok(())
        }

        fn find(&mut self, path: &[u8]) -> Result<Found, FileError> {
            if let Some(error) = self.file_error {
                return Err(error);
            }
            let path = std::str::from_utf8(path).expect("a text path");
            let mut at = found(0);
            for name in path.split('/').filter(|name| !name.is_empty()) {
                if !at.directory {
                    return Err(FileError::NotADirectory);
                }
                let index = CARD
                    .iter()
                    .position(|&(parent, entry, _)| {
                        parent == at.node && entry.eq_ignore_ascii_case(name)
                    })
                    .ok_or(FileError::NotFound)?;
                at = found(index as u64 + 1);
            }
            Ok(at)
        }

        fn read(&mut self, node: u64, position: u64, into: &mut [u8]) -> Result<usize, FileError> {
            if self.reads_fail_from.is_some_and(|from| position >= from) {
                return Err(FileError::Failed(Failure {
                    status: 8,
                    detail: position,
                }));
            }
            let bytes = CARD[index(node) - 1].2.expect("a file");
            let rest = bytes.get(index(position)..).unwrap_or_default();
            let count = rest.len().min(READ_BYTES).min(into.len());
            into[..count].copy_from_slice(&rest[..count]);
            Ok(count)
        }

        fn list(
            &mut self,
            node: u64,
            from: u64,
            each: &mut dyn FnMut(Listed<'_>),
        ) -> Result<u64, FileError> {
            let mut count = 0;
            for (index, (_, name, _)) in CARD
                .iter()
                .enumerate()
                .filter(|(_, (parent, ..))| *parent == node)
                .skip(index(from))
                .take(LIST_ENTRIES)
            {
                let entry = found(index as u64 + 1);
                each(Listed {
                    name: name.as_bytes(),
                    size: entry.size,
                    directory: entry.directory,
                });
                count += 1;
            }
            Ok(count)
        }
    }

    fn run(line: &str, board: &mut FakeBoard) -> (Outcome, String) {
        let mut screen = Screen::default();
        let outcome = execute(parse(line.as_bytes()), &mut screen, board);
        (outcome, screen.0)
    }

    #[test]
    fn commands_parse_from_words() {
        assert_eq!(parse(b""), Command::Empty);
        assert_eq!(parse(b"   \t "), Command::Empty);
        assert_eq!(parse(b"help"), Command::Help);
        assert_eq!(parse(b"  help  "), Command::Help);
        assert_eq!(parse(b"led on"), Command::LedOn);
        assert_eq!(parse(b"led   off"), Command::LedOff);
        assert_eq!(parse(b"\tled\ton "), Command::LedOn);
        assert_eq!(parse(b"end"), Command::End);
        assert_eq!(parse(b"layout"), Command::Layout);
        assert_eq!(
            parse(b"layout turn 0 90"),
            Command::LayoutTurn { id: 0, turns: 1 }
        );
        assert_eq!(
            parse(b"layout turn 1 270"),
            Command::LayoutTurn { id: 1, turns: 3 }
        );
        assert_eq!(
            parse(b"layout move 0 -240 16"),
            Command::LayoutMove {
                id: 0,
                x: -240,
                y: 16
            }
        );
    }

    #[test]
    fn layout_commands_with_bad_numbers_are_unknown() {
        for text in [
            &b"layout turn 0 45"[..],
            b"layout turn 0",
            b"layout turn x 90",
            b"layout turn -1 90",
            b"layout move 0 1",
            b"layout move 0 a 1",
            b"layout move 0 1 2 3",
            b"layout spin",
        ] {
            assert_eq!(parse(text), Command::Unknown(text), "{text:?}");
        }
    }

    #[test]
    fn layout_lists_turns_and_moves_the_displays() {
        let mut board = FakeBoard::with_outputs();
        let (outcome, output) = run("layout", &mut board);
        assert_eq!(outcome, Outcome::Continue);
        assert_eq!(
            output,
            "display 1: 1024x600 at 0,0, turned 0, 180x130 mm\r\n\
             display 0: 240x320 at 1024,0, turned 0, 34x45 mm\r\n"
        );
        // A turn or a move lists the displays as they are afterwards.
        let (_, output) = run("layout turn 0 90", &mut board);
        assert!(
            output.contains("display 0: 320x240 at 1024,0, turned 90"),
            "{output}"
        );
        let (_, output) = run("layout move 0 -320 0", &mut board);
        assert!(output.contains("display 0: 320x240 at -320,0"), "{output}");
        // A refused one says so, and lists them still.
        let (_, output) = run("layout turn 5 180", &mut board);
        assert!(
            output.starts_with("[!] layout turn failed: status 9, detail 5\r\ndisplay 1"),
            "{output}"
        );
    }

    #[test]
    fn everything_else_is_unknown_and_trimmed() {
        for text in [
            &b"feats"[..],
            b"mmu",
            b"map",
            b"trap",
            b"led",
            b"led on now",
            b"led blink",
            b"help me",
            b"draw",
            b"end it",
            b"HELP",
        ] {
            assert_eq!(parse(text), Command::Unknown(text), "{text:?}");
        }
        assert_eq!(parse(b"  feats  "), Command::Unknown(b"feats"));
        assert_eq!(parse(b" led\x01 on"), Command::Unknown(b"led\x01 on"));
    }

    fn text(character: char) -> Event {
        Event::new(0, 0, Kind::Text, 0, character as i32)
    }

    fn key(usage: u16, value: i32) -> Event {
        Event::new(0, 0, Kind::Key, code(page::KEYBOARD, usage), value)
    }

    /// Feed `records`; what the editor did with each.
    fn feed(editor: &mut LineEditor, records: &[Event]) -> Vec<Edit> {
        records.iter().map(|record| editor.push(record)).collect()
    }

    #[test]
    fn the_line_editor_collects_text_until_enter() {
        let mut editor = LineEditor::new();
        for character in "led on".chars() {
            assert_eq!(editor.push(&text(character)), Edit::Echo(character));
        }
        assert_eq!(editor.line(), b"led on");
        assert_eq!(
            feed(
                &mut editor,
                &[key(keyboard::ENTER, KEY_DOWN), key(keyboard::ENTER, KEY_UP)]
            ),
            [Edit::Line, Edit::Nothing],
            "the down ends the line, the up does nothing"
        );
        assert_eq!(editor.line(), b"led on", "the line stays until cleared");
        editor.clear();
        assert_eq!(editor.line(), b"");
    }

    #[test]
    fn backspace_erases_a_whole_character_and_stops_at_the_start() {
        let mut editor = LineEditor::new();
        assert_eq!(
            editor.push(&key(keyboard::BACKSPACE, KEY_DOWN)),
            Edit::Nothing
        );
        feed(&mut editor, &[text('h'), text('é'), text('x')]);
        assert_eq!(
            editor.push(&key(keyboard::BACKSPACE, KEY_DOWN)),
            Edit::Erase
        );
        assert_eq!(
            editor.push(&key(keyboard::BACKSPACE, KEY_UP)),
            Edit::Nothing
        );
        assert_eq!(
            editor.push(&key(keyboard::BACKSPACE, KEY_REPEAT)),
            Edit::Erase,
            "a repeat erases too: é goes, both of its bytes"
        );
        editor.push(&text('i'));
        assert_eq!(editor.line(), b"hi");
        assert_eq!(LineEditor::ERASE, "\x08 \x08");
    }

    #[test]
    fn the_line_editor_ignores_other_records_and_stops_at_its_limit() {
        let mut editor = LineEditor::new();
        let others = [
            key(keyboard::LEFT_CTRL, KEY_DOWN),
            key(keyboard::A + 2, KEY_DOWN),
            key(keyboard::ESCAPE, KEY_DOWN),
            Event::sync(0, 0),
            Event::new(0, 0, Kind::Dropped, 0, 0),
            // Not a character, as a malformed record could say.
            Event::new(0, 0, Kind::Text, 0, 0x0d),
        ];
        assert!(
            feed(&mut editor, &others)
                .iter()
                .all(|edit| *edit == Edit::Nothing)
        );
        assert_eq!(editor.line(), b"");
        for _ in 0..LINE_BYTES - 1 {
            assert_eq!(editor.push(&text('a')), Edit::Echo('a'));
        }
        assert_eq!(
            editor.push(&text('é')),
            Edit::Nothing,
            "two bytes, one left"
        );
        assert_eq!(editor.push(&text('b')), Edit::Echo('b'));
        assert_eq!(editor.push(&text('c')), Edit::Nothing, "the line is full");
        assert_eq!(editor.line().len(), LINE_BYTES);
        assert_eq!(
            editor.push(&key(keyboard::BACKSPACE, KEY_DOWN)),
            Edit::Erase
        );
        assert_eq!(editor.push(&text('c')), Edit::Echo('c'));
        assert_eq!(editor.line().last(), Some(&b'c'));
    }

    #[test]
    fn help_lists_the_commands() {
        let mut board = FakeBoard::default();
        let (outcome, output) = run("help", &mut board);
        assert_eq!(outcome, Outcome::Continue);
        for line in HELP {
            assert!(output.contains(line), "{line}");
        }
        for command in ["help", "led", "layout", "ls", "cat", "end"] {
            assert!(output.contains(command));
        }
        for dropped in ["mmu", "feats", "trap", "map", "draw"] {
            assert!(!output.contains(dropped), "{dropped} is not a command");
        }
        assert!(output.ends_with("\r\n"));
    }

    #[test]
    fn led_commands_switch_the_led() {
        let mut board = FakeBoard::default();
        assert_eq!(
            run("led on", &mut board),
            (Outcome::Continue, String::new())
        );
        assert_eq!(board.led, Some(true));
        assert_eq!(
            run("led off", &mut board),
            (Outcome::Continue, String::new())
        );
        assert_eq!(board.led, Some(false));
    }

    #[test]
    fn empty_lines_and_end() {
        let mut board = FakeBoard::default();
        assert_eq!(run("", &mut board), (Outcome::Continue, String::new()));
        assert_eq!(run("end", &mut board), (Outcome::End, String::new()));
    }

    #[test]
    fn unknown_commands_are_reported_and_the_shell_goes_on() {
        let mut board = FakeBoard::default();
        let (outcome, output) = run("feats", &mut board);
        assert_eq!(outcome, Outcome::Continue);
        assert_eq!(output, "[!] Unknown command feats, try 'help'\r\n");
        let mut screen = Screen::default();
        execute(Command::Unknown(b"\xff\xfe"), &mut screen, &mut board);
        assert_eq!(screen.0, "[!] Unknown command (not text), try 'help'\r\n");
    }

    #[test]
    fn a_failing_board_is_reported_with_its_status() {
        let mut board = FakeBoard {
            fail: Some(Failure {
                status: 5,
                detail: 18_446_744_073_709_551_615,
            }),
            ..FakeBoard::default()
        };
        let (outcome, output) = run("led on", &mut board);
        assert_eq!(outcome, Outcome::Continue);
        assert_eq!(
            output,
            "[!] led on failed: status 5, detail 18446744073709551615\r\n"
        );
        assert_eq!(board.led, None);
        assert!(run("layout", &mut board).1.starts_with("[!] layout failed"));
    }

    #[test]
    fn numbers_print_in_decimal() {
        for (value, text) in [
            (0, "0"),
            (7, "7"),
            (10, "10"),
            (u64::MAX, "18446744073709551615"),
        ] {
            let mut screen = Screen::default();
            print_number(&mut screen, value);
            assert_eq!(screen.0, text);
        }
    }

    #[test]
    fn ls_and_cat_take_the_rest_of_the_line_as_the_path() {
        assert_eq!(parse(b"ls"), Command::List { path: b"/" });
        assert_eq!(parse(b"  ls  "), Command::List { path: b"/" });
        assert_eq!(parse(b"ls docs"), Command::List { path: b"docs" });
        assert_eq!(
            parse(b" cat  A Long File Name.txt "),
            Command::Cat {
                path: b"A Long File Name.txt"
            }
        );
        assert_eq!(
            parse(b"cat\tdocs/nested.txt"),
            Command::Cat {
                path: b"docs/nested.txt"
            }
        );
        for text in [&b"cat"[..], b"lsx", b"catalog", b"LS"] {
            assert_eq!(parse(text), Command::Unknown(text), "{text:?}");
        }
    }

    #[test]
    fn ls_lists_a_directory_over_several_requests() {
        let mut board = FakeBoard::default();
        let (outcome, output) = run("ls", &mut board);
        assert_eq!(outcome, Outcome::Continue);
        assert_eq!(
            output,
            "hello.txt 16 bytes\r\nA Long File Name.txt 10 bytes\r\ndocs/\r\n"
        );
        let (_, output) = run("ls DOCS", &mut board);
        assert_eq!(output, "nested.txt 7 bytes\r\ntwo lines.txt 26 bytes\r\n");
        // A file lists as itself, by the path typed.
        let (_, output) = run("ls docs/Nested.txt", &mut board);
        assert_eq!(output, "docs/Nested.txt 7 bytes\r\n");
    }

    #[test]
    fn cat_prints_a_file_with_terminal_line_breaks() {
        let mut board = FakeBoard::default();
        let (outcome, output) = run("cat hello.txt", &mut board);
        assert_eq!(outcome, Outcome::Continue);
        assert_eq!(output, "vesper fs hello\r\n");
        assert_eq!(
            run("cat a long file name.txt", &mut board).1,
            "long name\r\n"
        );
        // Line feeds split across reads, and a last line without one still
        // ends the output on a line break.
        assert_eq!(
            run("cat docs/two lines.txt", &mut board).1,
            "first line\r\nsecond, unended\r\n"
        );
    }

    #[test]
    fn file_failures_are_reported_by_path() {
        let mut board = FakeBoard::default();
        for (line, report) in [
            (
                "cat missing.txt",
                "[!] cat missing.txt: no such file or directory\r\n",
            ),
            (
                "ls missing",
                "[!] ls missing: no such file or directory\r\n",
            ),
            ("cat docs", "[!] cat docs: is a directory\r\n"),
            (
                "cat hello.txt/inside",
                "[!] cat hello.txt/inside: not a directory\r\n",
            ),
        ] {
            assert_eq!(run(line, &mut board).1, report, "{line}");
        }
        board.file_error = Some(FileError::NoVolume);
        assert_eq!(
            run("ls", &mut board).1,
            "[!] ls /: no FAT32 volume on the card\r\n"
        );
        board.file_error = Some(FileError::Failed(Failure {
            status: 12288,
            detail: 0,
        }));
        assert_eq!(
            run("cat hello.txt", &mut board).1,
            "[!] cat hello.txt: failed, status 12288, detail 0\r\n"
        );
        // A read failing midway ends the line printed so far first.
        board.file_error = None;
        board.reads_fail_from = Some(10);
        assert_eq!(
            run("cat hello.txt", &mut board).1,
            "vesper fs \r\n[!] cat hello.txt: failed, status 8, detail 10\r\n"
        );
    }
}
