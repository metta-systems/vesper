//
// SPDX-License-Identifier: BlueOak-1.0.0
// Copyright (c) Berkus Decker <berkus+vesper@metta.systems>
//

//! The console decoder of a byte source (the PL011's front, LOGGING-17): the
//! bytes a serial terminal sends, as the `Text` and `Key` records a console's
//! consumer reads (INPUT-8, INPUT-10).
//!
//! - UTF-8 becomes one `Text` record per character; a malformed sequence
//!   becomes U+FFFD.
//! - Enter (CR, or LF not right after CR), Backspace (BS or DEL), Tab, and
//!   Control with a letter or `@ \ ] ^ _` (the other C0 bytes) become `Key`
//!   records of the Keyboard page.
//! - ANSI escape sequences become `Key` records: `CSI A` to `D`, `H`, `F` and
//!   `Z`, `CSI n ~` (Insert, Delete, Home, End, Page Up and Down, F5 to F12),
//!   and `SS3 P` to `S` (F1 to F4), with a `; m` modifier parameter where the
//!   terminal sends one. A sequence it does not know is dropped.
//! - ESC followed by any other byte is Escape, then that byte.
//!
//! A serial line has no physical keys, so each key is a down and an up
//! together, modifiers around it (INPUT-10): Control-C is Left Control down,
//! C down, C up, Left Control up.
//!
//! A lone ESC may be the start of a sequence whose rest is still on the wire:
//! the decoder holds it ([`ConsoleDecoder::waiting`]) until the next byte, or
//! until its owner calls [`ConsoleDecoder::flush`] when nothing more has come
//! for a short while.

use crate::{
    record::{EVENT_SIZE, Event, KEY_DOWN, KEY_UP, Kind},
    usage::{code, keyboard, page},
};

/// Most records of one console frame before its `Sync`: a console closes a
/// frame at this count and starts another.
pub const FRAME_RECORDS: usize = 16;

/// Bytes of the longest console frame, a `Dropped`, [`FRAME_RECORDS`] records
/// and the `Sync`: a client buffer this long holds any frame.
pub const FRAME_BYTES: usize = (FRAME_RECORDS + 2) * EVENT_SIZE;

/// Most parameter bytes of a control sequence kept; a longer sequence is
/// dropped.
const MAX_PARAMETER_BYTES: usize = 16;

/// The modifier bits of a sequence's `; m` parameter (`m - 1`).
const SHIFT: u8 = 1;
const ALT: u8 = 2;
const CONTROL: u8 = 4;
const GUI: u8 = 8;

/// The key each modifier bit holds down.
const MODIFIER_KEYS: [(u8, u16); 4] = [
    (SHIFT, keyboard::LEFT_SHIFT),
    (ALT, keyboard::LEFT_ALT),
    (CONTROL, keyboard::LEFT_CTRL),
    (GUI, keyboard::LEFT_GUI),
];

/// Where the decoder is in an escape sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Escape {
    /// Not in one.
    None,
    /// After ESC.
    Started,
    /// After `ESC [`, gathering parameter bytes.
    ControlSequence,
    /// After `ESC O`.
    SingleShift,
}

/// Decodes one byte source's input into console records.
#[derive(Clone, Debug)]
pub struct ConsoleDecoder {
    /// The `subject` of every record.
    subject: u32,
    escape: Escape,
    parameters: [u8; MAX_PARAMETER_BYTES],
    /// Parameter bytes gathered; past [`MAX_PARAMETER_BYTES`] the sequence
    /// is dropped at its final byte.
    parameter_count: usize,
    /// The bytes of a UTF-8 sequence gathered so far, and its length.
    character: [u8; 4],
    character_count: usize,
    character_length: usize,
    /// Whether the last byte was CR, so that an LF after it is not a second
    /// Enter.
    after_carriage_return: bool,
}

impl ConsoleDecoder {
    /// A decoder whose records carry `subject`.
    #[must_use]
    pub const fn new(subject: u32) -> Self {
        Self {
            subject,
            escape: Escape::None,
            parameters: [0; MAX_PARAMETER_BYTES],
            parameter_count: 0,
            character: [0; 4],
            character_count: 0,
            character_length: 0,
            after_carriage_return: false,
        }
    }

    /// Whether the decoder holds the start of an escape sequence or of a
    /// character: its owner calls [`Self::flush`] if no byte comes soon.
    #[must_use]
    pub const fn waiting(&self) -> bool {
        !matches!(self.escape, Escape::None) || self.character_count != 0
    }

    /// Decode `bytes`, received at `timestamp`, passing each record to `emit`.
    pub fn feed(&mut self, bytes: &[u8], timestamp: u64, mut emit: impl FnMut(Event)) {
        for &byte in bytes {
            self.step(byte, timestamp, &mut emit);
        }
    }

    /// End what the decoder holds, as no more of it came: a lone ESC is
    /// Escape, an unfinished character U+FFFD, an unfinished control sequence
    /// is dropped.
    pub fn flush(&mut self, timestamp: u64, mut emit: impl FnMut(Event)) {
        if self.escape == Escape::Started {
            self.tap(keyboard::ESCAPE, 0, timestamp, &mut emit);
        }
        self.escape = Escape::None;
        if self.character_count != 0 {
            self.character_count = 0;
            self.text(char::REPLACEMENT_CHARACTER, timestamp, &mut emit);
        }
    }

    fn step(&mut self, byte: u8, timestamp: u64, emit: &mut impl FnMut(Event)) {
        let follows_carriage_return =
            core::mem::replace(&mut self.after_carriage_return, byte == b'\r');
        if self.character_count != 0 {
            if (0x80..=0xBF).contains(&byte) {
                self.character[self.character_count] = byte;
                self.character_count += 1;
                if self.character_count == self.character_length {
                    let length = self.character_count;
                    self.character_count = 0;
                    let character = core::str::from_utf8(&self.character[..length])
                        .ok()
                        .and_then(|text| text.chars().next())
                        .unwrap_or(char::REPLACEMENT_CHARACTER);
                    self.text(character, timestamp, emit);
                }
                return;
            }
            // Cut short: what came is malformed, and this byte starts anew.
            self.character_count = 0;
            self.text(char::REPLACEMENT_CHARACTER, timestamp, emit);
        }
        match self.escape {
            Escape::None => {}
            Escape::Started => match byte {
                b'[' => {
                    self.escape = Escape::ControlSequence;
                    self.parameter_count = 0;
                    return;
                }
                b'O' => {
                    self.escape = Escape::SingleShift;
                    return;
                }
                0x1B => {
                    self.tap(keyboard::ESCAPE, 0, timestamp, emit);
                    return;
                }
                _ => {
                    self.escape = Escape::None;
                    self.tap(keyboard::ESCAPE, 0, timestamp, emit);
                }
            },
            Escape::ControlSequence => match byte {
                0x20..=0x3F => {
                    if let Some(slot) = self.parameters.get_mut(self.parameter_count) {
                        *slot = byte;
                    }
                    self.parameter_count = self.parameter_count.saturating_add(1);
                    return;
                }
                0x40..=0x7E => {
                    self.escape = Escape::None;
                    if let Some((key, modifiers)) = self.control_sequence_key(byte) {
                        self.tap(key, modifiers, timestamp, emit);
                    }
                    return;
                }
                // A control byte or another ESC ends the sequence unfinished.
                _ => self.escape = Escape::None,
            },
            Escape::SingleShift => {
                self.escape = Escape::None;
                if (0x40..=0x7E).contains(&byte) {
                    if let Some(key) = single_shift_key(byte) {
                        self.tap(key, 0, timestamp, emit);
                    }
                    return;
                }
            }
        }
        self.plain(byte, follows_carriage_return, timestamp, emit);
    }

    /// A byte outside any sequence.
    fn plain(
        &mut self,
        byte: u8,
        follows_carriage_return: bool,
        timestamp: u64,
        emit: &mut impl FnMut(Event),
    ) {
        match byte {
            0x1B => self.escape = Escape::Started,
            b'\n' if follows_carriage_return => {}
            b'\r' | b'\n' => self.tap(keyboard::ENTER, 0, timestamp, emit),
            0x08 | 0x7F => self.tap(keyboard::BACKSPACE, 0, timestamp, emit),
            b'\t' => self.tap(keyboard::TAB, 0, timestamp, emit),
            0x00 => self.tap(keyboard::SPACE, CONTROL, timestamp, emit),
            0x01..=0x1A => self.tap(keyboard::A + u16::from(byte - 1), CONTROL, timestamp, emit),
            0x1C => self.tap(keyboard::BACKSLASH, CONTROL, timestamp, emit),
            0x1D => self.tap(keyboard::RIGHT_BRACKET, CONTROL, timestamp, emit),
            // Control-^ is Control with 6 on a US layout.
            0x1E => self.tap(keyboard::DIGIT_1 + 5, CONTROL, timestamp, emit),
            0x1F => self.tap(keyboard::MINUS, CONTROL, timestamp, emit),
            0x20..=0x7E => self.text(char::from(byte), timestamp, emit),
            0xC2..=0xDF => self.start_character(byte, 2),
            0xE0..=0xEF => self.start_character(byte, 3),
            0xF0..=0xF4 => self.start_character(byte, 4),
            // A continuation byte with no lead, or a byte UTF-8 never uses.
            0x80..=0xC1 | 0xF5..=0xFF => {
                self.text(char::REPLACEMENT_CHARACTER, timestamp, emit);
            }
        }
    }

    fn start_character(&mut self, lead: u8, length: usize) {
        self.character[0] = lead;
        self.character_count = 1;
        self.character_length = length;
    }

    /// The key and modifier bits of the control sequence ending in `last`,
    /// if it names one.
    fn control_sequence_key(&self, last: u8) -> Option<(u16, u8)> {
        let gathered = self.parameters.get(..self.parameter_count)?;
        let mut numbers = [0_u32; 2];
        for (index, part) in gathered.split(|&byte| byte == b';').enumerate() {
            let number = numbers.get_mut(index)?;
            for &digit in part {
                if !digit.is_ascii_digit() {
                    return None;
                }
                *number = number
                    .checked_mul(10)?
                    .checked_add(u32::from(digit - b'0'))?;
            }
        }
        let modifiers = match numbers[1] {
            0 | 1 => 0,
            parameter => u8::try_from(parameter - 1).ok().filter(|bits| *bits < 16)?,
        };
        let key = match last {
            b'A' => keyboard::UP_ARROW,
            b'B' => keyboard::DOWN_ARROW,
            b'C' => keyboard::RIGHT_ARROW,
            b'D' => keyboard::LEFT_ARROW,
            b'H' => keyboard::HOME,
            b'F' => keyboard::END,
            // Back tab: Shift with Tab.
            b'Z' => return Some((keyboard::TAB, modifiers | SHIFT)),
            b'~' => match numbers[0] {
                1 | 7 => keyboard::HOME,
                2 => keyboard::INSERT,
                3 => keyboard::DELETE,
                4 | 8 => keyboard::END,
                5 => keyboard::PAGE_UP,
                6 => keyboard::PAGE_DOWN,
                // F5 to F12; the gaps (16, 22) are as terminals number them.
                15 => keyboard::F1 + 4,
                17..=21 => keyboard::F1 + 5 + u16::try_from(numbers[0] - 17).ok()?,
                23 | 24 => keyboard::F1 + 10 + u16::try_from(numbers[0] - 23).ok()?,
                _ => return None,
            },
            _ => return None,
        };
        Some((key, modifiers))
    }

    /// A down and an up of `key` on the Keyboard page, with the `modifiers`
    /// bits' keys down around it.
    fn tap(&self, key: u16, modifiers: u8, timestamp: u64, emit: &mut impl FnMut(Event)) {
        let record = |usage: u16, value: i32| {
            Event::new(
                timestamp,
                self.subject,
                Kind::Key,
                code(page::KEYBOARD, usage),
                value,
            )
        };
        let held = MODIFIER_KEYS
            .iter()
            .filter(|(bit, _)| modifiers & bit != 0)
            .map(|&(_, usage)| usage);
        for usage in held.clone() {
            emit(record(usage, KEY_DOWN));
        }
        emit(record(key, KEY_DOWN));
        emit(record(key, KEY_UP));
        for usage in held.rev() {
            emit(record(usage, KEY_UP));
        }
    }

    fn text(&self, character: char, timestamp: u64, emit: &mut impl FnMut(Event)) {
        emit(Event::new(
            timestamp,
            self.subject,
            Kind::Text,
            0,
            i32::try_from(u32::from(character)).unwrap_or(0xFFFD),
        ));
    }
}

/// The key `ESC O <last>` names.
const fn single_shift_key(last: u8) -> Option<u16> {
    Some(match last {
        b'P' => keyboard::F1,
        b'Q' => keyboard::F1 + 1,
        b'R' => keyboard::F1 + 2,
        b'S' => keyboard::F1 + 3,
        b'A' => keyboard::UP_ARROW,
        b'B' => keyboard::DOWN_ARROW,
        b'C' => keyboard::RIGHT_ARROW,
        b'D' => keyboard::LEFT_ARROW,
        b'H' => keyboard::HOME,
        b'F' => keyboard::END,
        _ => return None,
    })
}
