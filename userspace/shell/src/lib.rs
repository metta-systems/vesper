#![no_std]

//! The shell's command interpreter: line editing, command parsing and the
//! commands themselves, independent of the hardware so they run on the host
//! as well.
//!
//! The commands (see [`HELP`]) are `help`, `led on`, `led off`, `layout`
//! (list, turn and move the compositor's outputs), `ls` and `cat` (the card's
//! files) and `end`. They act through a [`Board`], which the EL0 program
//! implements with calls into the mailbox and power components, the
//! compositor and the filesystem server, and print through a [`Console`],
//! which it implements on its `console_v1`.

use vesper_input_event::{
    record::{Event, KEY_UP, Kind, text_of},
    usage::{code, keyboard, page},
};

/// Longest command line, in bytes; more are ignored until the line ends.
pub const LINE_BYTES: usize = 64;

/// Outputs `layout` lists at most.
pub const MAX_OUTPUTS: usize = 4;

/// One parsed command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'line> {
    /// A blank line
    Empty,
    Help,
    LedOn,
    LedOff,
    /// List the compositor's outputs
    Layout,
    /// Turn output `id` to `turns` clockwise quarter turns
    LayoutTurn {
        id: u32,
        turns: u8,
    },
    /// Put output `id`'s top left corner at (`x`, `y`) of the desktop
    LayoutMove {
        id: u32,
        x: i32,
        y: i32,
    },
    /// List the directory at `path` (`/` when none is typed), or show the
    /// file there
    List {
        path: &'line [u8],
    },
    /// Print the file at `path`
    Cat {
        path: &'line [u8],
    },
    /// Leave the shell and reset the board
    End,
    /// A line that is no command, as typed (trimmed)
    Unknown(&'line [u8]),
}

/// One of the compositor's outputs, as `layout` lists it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub id: u32,
    /// Its viewport: the desktop rectangle it shows.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Clockwise quarter turns.
    pub turns: u8,
    /// Its physical size upright, in millimetres (0 when unknown).
    pub width_mm: u32,
    pub height_mm: u32,
}

/// The decimal number `word`, if it is one.
fn number(word: &[u8]) -> Option<u32> {
    core::str::from_utf8(word).ok()?.parse().ok()
}

/// The decimal number `word`, perhaps negative, if it is one.
fn signed(word: &[u8]) -> Option<i32> {
    core::str::from_utf8(word).ok()?.parse().ok()
}

/// The quarter turns of a turn in degrees: 0, 90, 180 or 270.
fn quarter_turns(word: &[u8]) -> Option<u8> {
    match word {
        b"0" => Some(0),
        b"90" => Some(1),
        b"180" => Some(2),
        b"270" => Some(3),
        _ => None,
    }
}

fn is_space(byte: u8) -> bool {
    byte.is_ascii_whitespace()
}

/// The words of `line`: runs of bytes between whitespace.
fn words(line: &[u8]) -> impl Iterator<Item = &[u8]> {
    line.split(|&byte| is_space(byte))
        .filter(|word| !word.is_empty())
}

/// The rest of `line` after its first word, trimmed, if that word is `command`.
fn argument<'line>(line: &'line [u8], command: &[u8]) -> Option<&'line [u8]> {
    let rest = trim(line).strip_prefix(command)?;
    match rest.first() {
        None => Some(rest),
        Some(&byte) if is_space(byte) => Some(trim(rest)),
        Some(_) => None,
    }
}

/// The command `line` names. Words are separated by any whitespace; the path
/// of `ls` and `cat` is the rest of the line, so it may hold spaces.
pub fn parse(line: &[u8]) -> Command<'_> {
    if let Some(path) = argument(line, b"ls") {
        return Command::List {
            path: if path.is_empty() { b"/" } else { path },
        };
    }
    if let Some(path) = argument(line, b"cat").filter(|path| !path.is_empty()) {
        return Command::Cat { path };
    }
    let mut parts = words(line);
    let mut word = [&[][..]; 6];
    let mut count = 0;
    for (slot, part) in word.iter_mut().zip(&mut parts) {
        *slot = part;
        count += 1;
    }
    if count == 0 {
        return Command::Empty;
    }
    let unknown = Command::Unknown(trim(line));
    if parts.next().is_some() {
        return unknown;
    }
    let parsed = match &word[..count] {
        [b"help"] => Some(Command::Help),
        [b"led", b"on"] => Some(Command::LedOn),
        [b"led", b"off"] => Some(Command::LedOff),
        [b"layout"] => Some(Command::Layout),
        [b"layout", b"turn", id, degrees] => number(id)
            .zip(quarter_turns(degrees))
            .map(|(id, turns)| Command::LayoutTurn { id, turns }),
        [b"layout", b"move", id, x, y] => match (number(id), signed(x), signed(y)) {
            (Some(id), Some(x), Some(y)) => Some(Command::LayoutMove { id, x, y }),
            _ => None,
        },
        [b"end"] => Some(Command::End),
        _ => None,
    };
    parsed.unwrap_or(unknown)
}

/// `line` without leading and trailing whitespace.
fn trim(line: &[u8]) -> &[u8] {
    let start = line
        .iter()
        .position(|&byte| !is_space(byte))
        .unwrap_or(line.len());
    let end = line
        .iter()
        .rposition(|&byte| !is_space(byte))
        .map_or(start, |last| last + 1);
    &line[start..end]
}

/// What a line editor did with a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Nothing to show
    Nothing,
    /// Show the character just added to the line
    Echo(char),
    /// A character was erased: show the terminal sequence that erases it
    Erase,
    /// The line is complete: [`LineEditor::line`]
    Line,
}

/// Collects a console's records (`console_v1`, INPUT-10) into a line: `Text`
/// is added as UTF-8, a Backspace down erases the last character, an Enter
/// down ends the line. Every other record is ignored.
#[derive(Clone, Debug)]
pub struct LineEditor {
    buffer: [u8; LINE_BYTES],
    len: usize,
}

impl LineEditor {
    pub const fn new() -> Self {
        Self {
            buffer: [0; LINE_BYTES],
            len: 0,
        }
    }

    /// The terminal sequence that erases the character before the cursor.
    pub const ERASE: &'static str = "\x08 \x08";

    /// Feed one received record.
    pub fn push(&mut self, record: &Event) -> Edit {
        const ENTER: u32 = code(page::KEYBOARD, keyboard::ENTER);
        const BACKSPACE: u32 = code(page::KEYBOARD, keyboard::BACKSPACE);
        match record.kind {
            Kind::Text => {
                let Some(character) = text_of(record.value) else {
                    return Edit::Nothing;
                };
                let length = character.len_utf8();
                if self.len + length > LINE_BYTES {
                    return Edit::Nothing;
                }
                character.encode_utf8(&mut self.buffer[self.len..self.len + length]);
                self.len += length;
                Edit::Echo(character)
            }
            Kind::Key if record.value != KEY_UP => match record.code {
                ENTER => Edit::Line,
                BACKSPACE if self.len > 0 => {
                    // Back over the character's continuation bytes too.
                    self.len -= 1;
                    while self.len > 0 && self.buffer[self.len] & 0xc0 == 0x80 {
                        self.len -= 1;
                    }
                    Edit::Erase
                }
                _ => Edit::Nothing,
            },
            _ => Edit::Nothing,
        }
    }

    /// The line typed so far.
    pub fn line(&self) -> &[u8] {
        &self.buffer[..self.len]
    }

    /// Start a new line.
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl Default for LineEditor {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the shell prints.
pub trait Console {
    fn print(&mut self, text: &str);

    /// Send `bytes` as they are: a file's, which need not be text.
    fn write(&mut self, bytes: &[u8]);
}

/// Why a [`Board`] operation failed: its status and one detail word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub status: u64,
    pub detail: u64,
}

/// A file or directory of the card, as [`Board::find`] finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// What names it in [`Board::read`] and [`Board::list`].
    pub node: u64,
    /// Its bytes; 0 for a directory.
    pub size: u64,
    pub directory: bool,
}

/// One entry of a directory, as [`Board::list`] gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listed<'name> {
    pub name: &'name [u8],
    /// Its bytes; 0 for a directory.
    pub size: u64,
    pub directory: bool,
}

/// Why a file operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    /// No entry of the path's directory has the name
    NotFound,
    /// A name of the path before the last is a file
    NotADirectory,
    /// The path is a directory where a file was wanted
    IsADirectory,
    /// The card holds no FAT32 volume the server could open
    NoVolume,
    /// Anything else: the call, the card or the volume failed
    Failed(Failure),
}

/// What the commands act on.
pub trait Board {
    /// Switch the activity LED.
    fn set_led(&mut self, on: bool) -> Result<(), Failure>;

    /// The compositor's outputs, into `into`; how many there are.
    fn outputs(&mut self, into: &mut [Output; MAX_OUTPUTS]) -> Result<usize, Failure>;

    /// Turn output `id` to `turns` clockwise quarter turns.
    fn turn_output(&mut self, id: u32, turns: u8) -> Result<(), Failure>;

    /// Put output `id`'s top left corner at (`x`, `y`) of the desktop.
    fn move_output(&mut self, id: u32, x: i32, y: i32) -> Result<(), Failure>;

    /// Find `path` on the card, from its root.
    fn find(&mut self, path: &[u8]) -> Result<Found, FileError>;

    /// Read file `node` from byte `position` into `into`: how many bytes it
    /// read, 0 at the file's end.
    fn read(&mut self, node: u64, position: u64, into: &mut [u8]) -> Result<usize, FileError>;

    /// Give the entries of directory `node` from entry `from` on to `each`, as
    /// many as one request holds: how many it gave, 0 past the last.
    fn list(
        &mut self,
        node: u64,
        from: u64,
        each: &mut dyn FnMut(Listed<'_>),
    ) -> Result<u64, FileError>;
}

/// What a command asks of the shell loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    /// Leave the shell
    End,
}

/// The help text, one line per entry.
pub const HELP: &[&str] = &[
    "Supported console commands:",
    "  help          - print this help",
    "  led [on|off]  - change RPi LED status",
    "  layout        - list the displays: id, place on the desktop, turn, size",
    "  layout turn <id> <0|90|180|270> - turn display <id> clockwise",
    "  layout move <id> <x> <y>        - put display <id>'s corner at <x>,<y>",
    "  ls [path]     - list a directory of the card (the root without a path)",
    "  cat <path>    - print a file of the card",
    "  end           - leave console and reset board",
];

/// Bytes `cat` reads per request.
const CAT_BYTES: usize = 512;

/// The prompt printed before each line.
pub const PROMPT: &str = "> ";

/// Print `lines`, each followed by a line break.
fn print_lines(console: &mut dyn Console, lines: &[&str]) {
    for line in lines {
        console.print(line);
        console.print("\r\n");
    }
}

/// Run `command`, printing its output.
pub fn execute(command: Command<'_>, console: &mut dyn Console, board: &mut dyn Board) -> Outcome {
    match command {
        Command::Empty => {}
        Command::Help => print_lines(console, HELP),
        Command::LedOn => report(console, "led on", board.set_led(true)),
        Command::LedOff => report(console, "led off", board.set_led(false)),
        Command::Layout => list_outputs(console, board),
        Command::LayoutTurn { id, turns } => {
            report(console, "layout turn", board.turn_output(id, turns));
            list_outputs(console, board);
        }
        Command::LayoutMove { id, x, y } => {
            report(console, "layout move", board.move_output(id, x, y));
            list_outputs(console, board);
        }
        Command::List { path } => list_files(console, board, path),
        Command::Cat { path } => print_file(console, board, path),
        Command::End => return Outcome::End,
        Command::Unknown(text) => {
            console.print("[!] Unknown command ");
            print_text(console, text);
            console.print(", try 'help'\r\n");
        }
    }
    Outcome::Continue
}

/// Print `text`, or `(not text)` when it is not UTF-8.
fn print_text(console: &mut dyn Console, text: &[u8]) {
    match core::str::from_utf8(text) {
        Ok(text) => console.print(text),
        Err(_) => console.print("(not text)"),
    }
}

/// `ls`: the entries of the directory at `path`, a line each (`docs/`,
/// `hello.txt 16 bytes`), or the file's own line.
fn list_files(console: &mut dyn Console, board: &mut dyn Board, path: &[u8]) {
    let found = match board.find(path) {
        Ok(found) => found,
        Err(error) => return file_failure(console, "ls", path, error),
    };
    if !found.directory {
        return print_entry(
            console,
            Listed {
                name: path,
                size: found.size,
                directory: false,
            },
        );
    }
    let mut from = 0;
    loop {
        let listed = board.list(found.node, from, &mut |entry| print_entry(console, entry));
        match listed {
            Ok(0) => return,
            Ok(count) => from += count,
            Err(error) => return file_failure(console, "ls", path, error),
        }
    }
}

fn print_entry(console: &mut dyn Console, entry: Listed<'_>) {
    print_text(console, entry.name);
    if entry.directory {
        console.print("/\r\n");
    } else {
        console.print(" ");
        print_number(console, entry.size);
        console.print(" bytes\r\n");
    }
}

/// `cat`: the bytes of the file at `path`, each line feed sent as a carriage
/// return and line feed, ending on a line break.
fn print_file(console: &mut dyn Console, board: &mut dyn Board, path: &[u8]) {
    let found = match board.find(path) {
        Ok(found) if found.directory => Err(FileError::IsADirectory),
        found => found,
    };
    let found = match found {
        Ok(found) => found,
        Err(error) => return file_failure(console, "cat", path, error),
    };
    let mut buffer = [0_u8; CAT_BYTES];
    let mut position = 0;
    let mut line_open = false;
    loop {
        match board.read(found.node, position, &mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                let bytes = &buffer[..count.min(CAT_BYTES)];
                let mut lines = bytes.split(|&byte| byte == b'\n');
                if let Some(first) = lines.next() {
                    console.write(first);
                }
                for line in lines {
                    console.print("\r\n");
                    console.write(line);
                }
                line_open = bytes.last() != Some(&b'\n');
                position += bytes.len() as u64;
            }
            Err(error) => {
                if line_open {
                    console.print("\r\n");
                }
                return file_failure(console, "cat", path, error);
            }
        }
    }
    if line_open {
        console.print("\r\n");
    }
}

/// Print why `what` failed on `path`.
fn file_failure(console: &mut dyn Console, what: &str, path: &[u8], error: FileError) {
    console.print("[!] ");
    console.print(what);
    console.print(" ");
    print_text(console, path);
    console.print(": ");
    match error {
        FileError::NotFound => console.print("no such file or directory"),
        FileError::NotADirectory => console.print("not a directory"),
        FileError::IsADirectory => console.print("is a directory"),
        FileError::NoVolume => console.print("no FAT32 volume on the card"),
        FileError::Failed(failure) => {
            console.print("failed, status ");
            print_number(console, failure.status);
            console.print(", detail ");
            print_number(console, failure.detail);
        }
    }
    console.print("\r\n");
}

/// Print the compositor's outputs, a line each:
/// `display 1: 240x320 at 1024,0, turned 90, 34x45 mm`.
fn list_outputs(console: &mut dyn Console, board: &mut dyn Board) {
    let mut outputs = [Output::default(); MAX_OUTPUTS];
    let count = match board.outputs(&mut outputs) {
        Ok(count) => count,
        Err(failure) => {
            report(console, "layout", Err(failure));
            return;
        }
    };
    for output in outputs.iter().take(count) {
        console.print("display ");
        print_number(console, u64::from(output.id));
        console.print(": ");
        print_number(console, u64::from(output.width));
        console.print("x");
        print_number(console, u64::from(output.height));
        console.print(" at ");
        print_signed(console, output.x);
        console.print(",");
        print_signed(console, output.y);
        console.print(", turned ");
        print_number(console, u64::from(output.turns) * 90);
        console.print(", ");
        print_number(console, u64::from(output.width_mm));
        console.print("x");
        print_number(console, u64::from(output.height_mm));
        console.print(" mm\r\n");
    }
}

/// Print `value` in decimal, with a minus sign when it is negative.
fn print_signed(console: &mut dyn Console, value: i32) {
    if value < 0 {
        console.print("-");
    }
    print_number(console, u64::from(value.unsigned_abs()));
}

/// Print a failure of `what`; silent on success.
fn report(console: &mut dyn Console, what: &str, result: Result<(), Failure>) {
    if let Err(failure) = result {
        console.print("[!] ");
        console.print(what);
        console.print(" failed: status ");
        print_number(console, failure.status);
        console.print(", detail ");
        print_number(console, failure.detail);
        console.print("\r\n");
    }
}

// FIXME: use normal formatting fns
/// Print `value` in decimal.
pub fn print_number(console: &mut dyn Console, mut value: u64) {
    let mut digits = [0_u8; 20];
    let mut start = digits.len();
    loop {
        start -= 1;
        // The remainder of a division by ten is a single digit.
        digits[start] = b'0' + u8::try_from(value % 10).unwrap_or(0);
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if let Ok(text) = core::str::from_utf8(&digits[start..]) {
        console.print(text);
    }
}
