use vesper_input_event::{
    console::ConsoleDecoder,
    record::{Event, KEY_DOWN, KEY_UP, Kind},
    usage::{code, keyboard, page},
};

const SUBJECT: u32 = 3;
const TIME: u64 = 77;

fn text(character: char) -> Vec<Event> {
    vec![Event::new(TIME, SUBJECT, Kind::Text, 0, character as i32)]
}

fn key(usage: u16, value: i32) -> Event {
    Event::new(TIME, SUBJECT, Kind::Key, code(page::KEYBOARD, usage), value)
}

/// `usage` down and up, with the `held` modifiers down around it.
fn tap(usage: u16, held: &[u16]) -> Vec<Event> {
    let mut records: Vec<Event> = held.iter().map(|&usage| key(usage, KEY_DOWN)).collect();
    records.push(key(usage, KEY_DOWN));
    records.push(key(usage, KEY_UP));
    records.extend(held.iter().rev().map(|&usage| key(usage, KEY_UP)));
    records
}

fn letter(index: u8) -> u16 {
    keyboard::A + u16::from(index)
}

/// The records of `bytes` fed in two parts split at every point, the same for
/// every split; each record is one a consumer accepts.
fn decode(bytes: &[u8]) -> Vec<Event> {
    let mut whole = Vec::new();
    ConsoleDecoder::new(SUBJECT).feed(bytes, TIME, |event| whole.push(event));
    for split in 0..=bytes.len() {
        let mut decoder = ConsoleDecoder::new(SUBJECT);
        let mut parts = Vec::new();
        decoder.feed(&bytes[..split], TIME, |event| parts.push(event));
        decoder.feed(&bytes[split..], TIME, |event| parts.push(event));
        assert_eq!(parts, whole, "{bytes:x?} split at {split}");
    }
    for event in &whole {
        assert_eq!(Event::from_bytes(&event.to_bytes()), Ok(*event));
    }
    whole
}

fn concat(groups: &[Vec<Event>]) -> Vec<Event> {
    groups.concat()
}

#[test]
fn printable_bytes_are_text_and_enter_is_a_key() {
    assert_eq!(
        decode(b"ls -l\r"),
        concat(&[
            text('l'),
            text('s'),
            text(' '),
            text('-'),
            text('l'),
            tap(keyboard::ENTER, &[]),
        ])
    );
}

#[test]
fn a_line_feed_after_a_carriage_return_is_no_second_enter() {
    let enter = tap(keyboard::ENTER, &[]);
    assert_eq!(
        decode(b"a\r\nb"),
        concat(&[text('a'), enter.clone(), text('b')])
    );
    assert_eq!(
        decode(b"a\n\n"),
        concat(&[text('a'), enter.clone(), enter.clone()])
    );
    assert_eq!(decode(b"\r\r"), concat(&[enter.clone(), enter]));
}

#[test]
fn utf8_is_one_text_record_per_character() {
    assert_eq!(
        decode("é文😀".as_bytes()),
        concat(&[text('é'), text('文'), text('😀')])
    );
}

#[test]
fn malformed_utf8_becomes_the_replacement_character() {
    let replacement = text(char::REPLACEMENT_CHARACTER);
    // Cut short by an ASCII byte, which still counts.
    assert_eq!(
        decode(&[0xE6, b'A']),
        concat(&[replacement.clone(), text('A')])
    );
    // A continuation with no lead, and an overlong lead.
    assert_eq!(decode(&[0x80]), replacement);
    assert_eq!(
        decode(&[0xC0, 0x80]),
        concat(&[replacement.clone(), replacement.clone()])
    );
    // A surrogate is no scalar.
    assert_eq!(decode(&[0xED, 0xA0, 0x80]), replacement);
}

#[test]
fn control_bytes_are_control_with_a_key() {
    // Ctrl-C is Left Control down, C down, C up, Left Control up (INPUT-10).
    assert_eq!(
        decode(&[0x03]),
        [
            key(keyboard::LEFT_CTRL, KEY_DOWN),
            key(letter(2), KEY_DOWN),
            key(letter(2), KEY_UP),
            key(keyboard::LEFT_CTRL, KEY_UP),
        ]
    );
    let control = [keyboard::LEFT_CTRL];
    assert_eq!(decode(&[0x01]), tap(letter(0), &control));
    assert_eq!(decode(&[0x1A]), tap(letter(25), &control));
    assert_eq!(decode(&[0x00]), tap(keyboard::SPACE, &control));
    assert_eq!(decode(&[0x1C]), tap(keyboard::BACKSLASH, &control));
    assert_eq!(decode(&[0x1F]), tap(keyboard::MINUS, &control));
    // The bytes a terminal sends for these keys are theirs, not Control's.
    assert_eq!(decode(&[0x7F]), tap(keyboard::BACKSPACE, &[]));
    assert_eq!(decode(&[0x08]), tap(keyboard::BACKSPACE, &[]));
    assert_eq!(decode(b"\t"), tap(keyboard::TAB, &[]));
}

#[test]
fn escape_sequences_are_keys() {
    let cases: [(&[u8], Vec<Event>); 12] = [
        (b"\x1b[A", tap(keyboard::UP_ARROW, &[])),
        (b"\x1b[B", tap(keyboard::DOWN_ARROW, &[])),
        (b"\x1b[C", tap(keyboard::RIGHT_ARROW, &[])),
        (b"\x1b[D", tap(keyboard::LEFT_ARROW, &[])),
        (b"\x1bOH", tap(keyboard::HOME, &[])),
        (b"\x1b[4~", tap(keyboard::END, &[])),
        (b"\x1b[3~", tap(keyboard::DELETE, &[])),
        (b"\x1b[6~", tap(keyboard::PAGE_DOWN, &[])),
        (b"\x1bOP", tap(keyboard::F1, &[])),
        (b"\x1b[15~", tap(keyboard::F1 + 4, &[])),
        (b"\x1b[24~", tap(keyboard::F1 + 11, &[])),
        (b"\x1b[Z", tap(keyboard::TAB, &[keyboard::LEFT_SHIFT])),
    ];
    for (bytes, expected) in cases {
        assert_eq!(decode(bytes), expected, "{bytes:x?}");
    }
}

#[test]
fn a_modifier_parameter_holds_its_keys_around_the_key() {
    // `; 5` is Control, `; 4` Shift and Alt.
    assert_eq!(
        decode(b"\x1b[1;5C"),
        tap(keyboard::RIGHT_ARROW, &[keyboard::LEFT_CTRL])
    );
    assert_eq!(
        decode(b"\x1b[3;4~"),
        tap(
            keyboard::DELETE,
            &[keyboard::LEFT_SHIFT, keyboard::LEFT_ALT]
        )
    );
}

#[test]
fn an_unknown_sequence_is_dropped_whole() {
    let after = text('x');
    assert_eq!(decode(b"\x1b[99~x"), after);
    // Private parameters, a final byte not used for keys, and parameters too
    // long to keep.
    assert_eq!(decode(b"\x1b[?25hx"), after);
    assert_eq!(decode(b"\x1b[2Jx"), after);
    let mut long = b"\x1b[".to_vec();
    long.extend_from_slice(&[b'1'; 20]);
    long.extend_from_slice(b"~x");
    assert_eq!(decode(&long), after);
    assert_eq!(decode(b"\x1bOzx"), after);
}

#[test]
fn escape_before_any_other_byte_is_the_escape_key() {
    let escape = tap(keyboard::ESCAPE, &[]);
    assert_eq!(decode(b"\x1bx"), concat(&[escape.clone(), text('x')]));
    assert_eq!(
        decode(b"\x1b\x1b[A"),
        concat(&[escape.clone(), tap(keyboard::UP_ARROW, &[])])
    );
    // A control byte ends an unfinished sequence and counts.
    assert_eq!(decode(b"\x1b[1\r"), tap(keyboard::ENTER, &[]));
}

#[test]
fn a_lone_escape_waits_for_its_flush() {
    let mut decoder = ConsoleDecoder::new(SUBJECT);
    let mut records = Vec::new();
    decoder.feed(b"\x1b", TIME, |event| records.push(event));
    assert!(records.is_empty() && decoder.waiting());
    decoder.flush(TIME, |event| records.push(event));
    assert_eq!(records, tap(keyboard::ESCAPE, &[]));
    assert!(!decoder.waiting());

    // An unfinished character becomes U+FFFD, an unfinished sequence nothing.
    let mut records = Vec::new();
    decoder.feed(&[0xE6, 0x96], TIME, |event| records.push(event));
    assert!(decoder.waiting());
    decoder.flush(TIME, |event| records.push(event));
    assert_eq!(records, text(char::REPLACEMENT_CHARACTER));
    let mut records = Vec::new();
    decoder.feed(b"\x1b[1;", TIME, |event| records.push(event));
    decoder.flush(TIME, |event| records.push(event));
    assert!(records.is_empty() && !decoder.waiting());
    // Nothing held: a flush sends nothing.
    decoder.flush(TIME, |event| records.push(event));
    assert!(records.is_empty());
}
