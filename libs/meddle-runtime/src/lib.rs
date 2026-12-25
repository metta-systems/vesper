#![no_std]

//! Support code shared by every Meddle-generated interface crate.
//!
//! `meddler` turns an interface file (`name_vN.if`) into two crates: the
//! *interface* crate, with the types, the trait a component implements and
//! the export macro, and the *client* crate, with typed wrappers that call
//! the component's functions through their Invocations. Both use this crate
//! for the parts that do not depend on the interface.
//!
//! # Call convention
//!
//! Every interface function is one PPC export, called with
//! `Invocation.Call`. Its arguments are flattened into words (see [`Words`])
//! and passed in `x2..x7`; words the function does not use must be zero.
//! The function answers through `Thread.Return` with an outcome word `r0` and
//! [`RESULT_WORDS`] more words `r1..r5`, unused ones zero:
//!
//! | `r0` | `r1..r5` |
//! |---|---|
//! | [`OUTCOME_OK`] | the results' words, in declaration order |
//! | `1..` | exception `r0 - 1` of the interface, in declaration order; its fields' words |
//! | [`OUTCOME_MALFORMED`] | zero: the arguments did not decode |

pub use {
    libio_channel::{Channel as IoChannel, IoRec},
    libobject::{
        CapError, FrameKey, KeyTableKey, RawKey,
        export::{PpcResult, init_return_key},
        invocation::InvocationKey,
        ppc_export,
        thread::ThreadReturnKey,
    },
};

/// Argument words of one call (`x2..x7`).
pub const ARGUMENT_WORDS: usize = 6;

/// Words a call answers with besides its outcome (`r1..r5`): the results, or
/// the fields of an exception.
pub const RESULT_WORDS: usize = 5;

/// `r0` of a call that succeeded.
pub const OUTCOME_OK: u64 = 0;

/// `r0` of a call whose arguments did not decode: a word out of its type's
/// range, or a nonzero unused word.
pub const OUTCOME_MALFORMED: u64 = u64::MAX;

/// A value that travels as a fixed number of call words.
///
/// Scalars take one word: unsigned values zero-extended, signed values
/// sign-extended, `bool` as 0 or 1, enumerations as their declaration index.
/// Records take their fields' words in declaration order. A reference to a
/// value in an xbuf data area takes two, its [`IoRec`] `base` and `len`.
pub trait Words: Sized {
    /// How many words the value takes.
    const COUNT: usize;

    /// Write the value into `words[..Self::COUNT]`.
    fn store(&self, words: &mut [u64]);

    /// Read a value from `words[..Self::COUNT]`; `None` when a word is out of
    /// range.
    fn load(words: &[u64]) -> Option<Self>;
}

macro_rules! unsigned_words {
    ($($unsigned:ty),*) => {$(
        impl Words for $unsigned {
            const COUNT: usize = 1;

            fn store(&self, words: &mut [u64]) {
                words[0] = u64::from(*self);
            }

            fn load(words: &[u64]) -> Option<Self> {
                Self::try_from(words[0]).ok()
            }
        }
    )*};
}

unsigned_words!(u8, u16, u32, u64);

macro_rules! signed_words {
    ($($signed:ty),*) => {$(
        impl Words for $signed {
            const COUNT: usize = 1;

            fn store(&self, words: &mut [u64]) {
                words[0] = i64::from(*self).cast_unsigned();
            }

            fn load(words: &[u64]) -> Option<Self> {
                Self::try_from(words[0].cast_signed()).ok()
            }
        }
    )*};
}

signed_words!(i8, i16, i32, i64);

impl Words for bool {
    const COUNT: usize = 1;

    fn store(&self, words: &mut [u64]) {
        words[0] = u64::from(*self);
    }

    fn load(words: &[u64]) -> Option<Self> {
        match words[0] {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Words for IoRec {
    const COUNT: usize = 2;

    fn store(&self, words: &mut [u64]) {
        words[..2].copy_from_slice(&[self.base, self.len]);
    }

    fn load(words: &[u64]) -> Option<Self> {
        match *words {
            [base, len, ..] => Some(Self { base, len }),
            _ => None,
        }
    }
}

/// The answer `outcome` followed by `words`.
const fn answer(outcome: u64, words: [u64; RESULT_WORDS]) -> PpcResult {
    let [r1, r2, r3, r4, r5] = words;
    PpcResult {
        words: [outcome, r1, r2, r3, r4, r5],
    }
}

/// The answer of a call that succeeded with the result words `results`.
pub const fn ok(results: [u64; RESULT_WORDS]) -> PpcResult {
    answer(OUTCOME_OK, results)
}

/// The answer of a call that raised exception `index` (declaration order in
/// its interface) carrying the field words `fields`.
pub const fn exception(index: u64, fields: [u64; RESULT_WORDS]) -> PpcResult {
    answer(index + 1, fields)
}

/// The answer of a call whose arguments did not decode.
pub const fn malformed() -> PpcResult {
    answer(OUTCOME_MALFORMED, [0; RESULT_WORDS])
}

/// Whether every word from `used` on is zero: unused argument words, or
/// answer words beyond the results or exception fields.
pub fn unused_words_are_zero(words: &[u64], used: usize) -> bool {
    words.iter().skip(used).all(|&word| word == 0)
}

/// One function a client may call: its Invocation. The kernel takes the
/// target stack of every call from the stack pool the Invocation names.
pub struct Binding {
    pub invocation: InvocationKey,
}

impl Binding {
    /// A binding of `invocation`.
    pub const fn new(invocation: InvocationKey) -> Self {
        Self { invocation }
    }

    /// Call the function with `arguments` and lend it `lent` for the duration
    /// of the call (`Invocation.CallWithKey`), returning the outcome `r0` and
    /// the words `r1..r5`. The function's interface declared the key it takes
    /// in its `lends` clause.
    pub fn call_with_key(
        &self,
        lent: RawKey,
        arguments: [u64; ARGUMENT_WORDS],
    ) -> Result<(u64, [u64; RESULT_WORDS]), CapError> {
        self.invocation
            .call_with_key(lent, arguments)
            .map(split_answer)
    }

    /// Call the function with `arguments`, returning the outcome `r0` and the
    /// words `r1..r5`.
    pub fn call(
        &self,
        arguments: [u64; ARGUMENT_WORDS],
    ) -> Result<(u64, [u64; RESULT_WORDS]), CapError> {
        self.invocation.call(arguments).map(split_answer)
    }
}

/// The outcome and the other words of an answer.
const fn split_answer([outcome, r1, r2, r3, r4, r5]: [u64; 6]) -> (u64, [u64; RESULT_WORDS]) {
    (outcome, [r1, r2, r3, r4, r5])
}

/// The data area one client shares with one exporter: bytes both map at the
/// same address, which functions of `local` interfaces point into with
/// references ([`IoRec`]s). A call runs to completion on the caller's Thread,
/// so the exporter touches the area only while the client is inside a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataArea {
    pub base: u64,
    pub len: u64,
}

impl DataArea {
    /// The reference to `len` bytes at `offset` in the area, if they lie
    /// inside it.
    pub fn reference(&self, offset: u64, len: u64) -> Option<IoRec> {
        let end = offset.checked_add(len)?;
        (end <= self.len).then(|| IoRec {
            base: self.base + offset,
            len,
        })
    }

    /// Whether `reference` lies entirely inside the area.
    pub fn contains(&self, reference: &IoRec) -> bool {
        let Some(end) = reference.base.checked_add(reference.len) else {
            return false;
        };
        reference.base >= self.base && end <= self.base.saturating_add(self.len)
    }

    /// Write `words` at byte `offset` (a multiple of 4 inside the area).
    pub fn write_words(&self, offset: u64, words: &[u32]) -> bool {
        let Some(span) = self.word_span(offset, words.len()) else {
            return false;
        };
        for (index, &word) in words.iter().enumerate() {
            // SAFETY: `word_span` checked that the words lie inside the area,
            // which Kickstart maps read/write for the component's lifetime.
            // The access is volatile because the exporter changes the area
            // during calls.
            unsafe {
                span.add(index).write_volatile(word);
            }
        }
        true
    }

    /// Read `words.len()` words from byte `offset` (a multiple of 4 inside
    /// the area).
    pub fn read_words(&self, offset: u64, words: &mut [u32]) -> bool {
        let Some(span) = self.word_span(offset, words.len()) else {
            return false;
        };
        for (index, word) in words.iter_mut().enumerate() {
            // SAFETY: as in `write_words`.
            *word = unsafe { span.add(index).read_volatile() };
        }
        true
    }

    /// Write `values` at byte `offset` (a multiple of 4 inside the area), each as
    /// two words, low half first.
    pub fn write_u64s(&self, offset: u64, values: &[u64]) -> bool {
        let mut at = offset;
        for &value in values {
            // Both halves fit in 32 bits by construction.
            let halves = [
                u32::try_from(value & u64::from(u32::MAX)).unwrap_or(0),
                u32::try_from(value >> 32).unwrap_or(0),
            ];
            if !self.write_words(at, &halves) {
                return false;
            }
            at += 8;
        }
        true
    }

    /// Read `values.len()` values from byte `offset` (a multiple of 4 inside
    /// the area), written by [`write_u64s`](Self::write_u64s).
    pub fn read_u64s(&self, offset: u64, values: &mut [u64]) -> bool {
        let mut at = offset;
        for value in values {
            let mut halves = [0; 2];
            if !self.read_words(at, &mut halves) {
                return false;
            }
            *value = u64::from(halves[0]) | u64::from(halves[1]) << 32;
            at += 8;
        }
        true
    }

    /// Write `bytes` at byte `offset` inside the area.
    pub fn write_bytes(&self, offset: u64, bytes: &[u8]) -> bool {
        let Some(span) = self.byte_span(offset, bytes.len()) else {
            return false;
        };
        for (index, &byte) in bytes.iter().enumerate() {
            // SAFETY: `byte_span` checked that the bytes lie inside the area;
            // see `write_words`.
            unsafe {
                span.add(index).write_volatile(byte);
            }
        }
        true
    }

    /// Read `bytes.len()` bytes from byte `offset` inside the area.
    pub fn read_bytes(&self, offset: u64, bytes: &mut [u8]) -> bool {
        let Some(span) = self.byte_span(offset, bytes.len()) else {
            return false;
        };
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: as in `write_bytes`.
            *byte = unsafe { span.add(index).read_volatile() };
        }
        true
    }

    /// Address of `count` bytes at `offset`, if inside the area.
    fn byte_span(&self, offset: u64, count: usize) -> Option<*mut u8> {
        let end = offset.checked_add(u64::try_from(count).ok()?)?;
        (end <= self.len).then(|| (self.base + offset) as *mut u8)
    }

    /// Address of `count` words at `offset`, if aligned and inside the area.
    fn word_span(&self, offset: u64, count: usize) -> Option<*mut u32> {
        let bytes = u64::try_from(count).ok()?.checked_mul(4)?;
        let end = offset.checked_add(bytes)?;
        (offset.is_multiple_of(4) && self.base.is_multiple_of(4) && end <= self.len)
            .then(|| (self.base + offset) as *mut u32)
    }
}

/// Bytes of a page: the unit of a channel's control pages and data area.
pub const PAGE_BYTES: u64 = 4096;

/// The io-channel one client shares with one exporter: its control pages,
/// which hold the queues (an interface's generated `ChannelQueues`), then the
/// data area its packets name, at the same addresses in both (see
/// `libio-channel`, COMPONENTS-55).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelArea {
    /// Base of the control pages
    pub control: u64,
    /// The data area that follows the control pages
    pub data: DataArea,
    /// Wire key, in this participant's table, of the `EventCount` the
    /// exporter advances after completing packets (the client waits on it, the
    /// exporter advances it); zero: none
    pub event: u64,
}

impl ChannelArea {
    /// The channel whose `control_pages` control pages are at `control`, with
    /// `pages` data pages after them and no `EventCount`.
    pub const fn at(control: u64, control_pages: u64, pages: u64) -> Self {
        Self {
            control,
            data: DataArea {
                base: control + control_pages * PAGE_BYTES,
                len: pages * PAGE_BYTES,
            },
            event: 0,
        }
    }
}

/// One function granted to a client: what Kickstart writes into the client's
/// init record for every function its `imports.if` uses.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportRecord {
    /// Type code of the interface version the function belongs to
    pub type_code: u64,
    /// The function's declaration index in the interface
    pub function: u64,
    /// Wire key of the function's Invocation in the client's table
    pub invocation: u64,
    /// Base of the data area shared with the exporter (zero: none)
    pub area_base: u64,
    /// Bytes of the data area
    pub area_len: u64,
    /// Base of the io-channel's control page (zero: none); its data area follows.
    /// The interface says how many pages the data area has (`CHANNEL_PAGES`)
    pub channel_base: u64,
    /// Wire key of the `EventCount` the exporter advances after completing
    /// packets of the channel, in the client's table (zero: none)
    pub channel_event: u64,
}

impl ImportRecord {
    /// The data area this record grants, if the interface has one.
    pub const fn data_area(&self) -> Option<DataArea> {
        if self.area_len == 0 {
            None
        } else {
            Some(DataArea {
                base: self.area_base,
                len: self.area_len,
            })
        }
    }

    /// The io-channel this record grants, if the interface has one;
    /// `control_pages` and `pages` are the interface's `CHANNEL_CONTROL_PAGES`
    /// and `CHANNEL_PAGES`.
    pub const fn channel(&self, control_pages: u64, pages: u64) -> Option<ChannelArea> {
        if self.channel_base == 0 {
            None
        } else {
            Some(ChannelArea {
                event: self.channel_event,
                ..ChannelArea::at(self.channel_base, control_pages, pages)
            })
        }
    }
    /// The binding this record grants.
    pub const fn binding(&self) -> Binding {
        Binding::new(InvocationKey::from_key(RawKey::from_wire(self.invocation)))
    }
}

/// Most function declaration indices [`nth_instance`] and [`instance_count`]
/// tell apart; records of functions past them are left out.
pub const MAX_COUNTED_FUNCTIONS: usize = 64;

/// The records of `imports` for the interface `type_code` that belong to
/// instance `n` of an import `via every`.
///
/// Kickstart links each function of such an import to every exporting
/// instance in the same (load) order, one record each, so a function's `n`-th
/// record is the `n`-th instance's. An import of one provider has one record
/// per function: instance 0.
pub fn nth_instance(
    imports: &[ImportRecord],
    type_code: u64,
    n: usize,
) -> impl Iterator<Item = &ImportRecord> {
    let mut seen = [0_usize; MAX_COUNTED_FUNCTIONS];
    imports.iter().filter(move |record| {
        if record.type_code != type_code {
            return false;
        }
        let Some(count) = usize::try_from(record.function)
            .ok()
            .and_then(|function| seen.get_mut(function))
        else {
            return false;
        };
        let instance = *count;
        *count += 1;
        instance == n
    })
}

/// How many instances `imports` link for the interface `type_code`: the most
/// records any one of its functions has (see [`nth_instance`]).
pub fn instance_count(imports: &[ImportRecord], type_code: u64) -> usize {
    let mut seen = [0_usize; MAX_COUNTED_FUNCTIONS];
    for record in imports
        .iter()
        .filter(|record| record.type_code == type_code)
    {
        if let Some(count) = usize::try_from(record.function)
            .ok()
            .and_then(|function| seen.get_mut(function))
        {
            *count += 1;
        }
    }
    seen.into_iter().max().unwrap_or(0)
}

/// Export one interface function as a PPC entry named `$entry`, whose decoder
/// is the function `$body` (both defined where the macro is used).
///
/// `$dispatch` is the interface's generic decoder instantiated for the
/// implementing type, an `fn(u64, [u64; ARGUMENT_WORDS]) -> PpcResult` taking
/// the badge of the invoked key (the kernel delivers it in `x1`, zero for an
/// unbadged key) and the six arguments. Generated export macros expand to one
/// of these per function.
#[macro_export]
macro_rules! export_function {
    ($entry:ident, $body:ident, $dispatch:expr) => {
        #[allow(dead_code)]
        extern "C" fn $body(
            _: u64,
            badge: u64,
            input0: u64,
            input1: u64,
            input2: u64,
            input3: u64,
            input4: u64,
            input5: u64,
        ) -> $crate::PpcResult {
            ($dispatch)(badge, [input0, input1, input2, input3, input4, input5])
        }
        $crate::ppc_export!(#[allow(dead_code)] fn $entry => $body);
    };
}

/// Export one interface function that takes a lent key as a PPC entry named
/// `$entry`.
///
/// As [`export_function!`], except the entry receives the borrowed key in
/// `x0` (`Invocation.CallWithKey` delivers it there), and `$dispatch` is an
/// `fn(u64, RawKey, [u64; ARGUMENT_WORDS]) -> PpcResult` taking the badge, then
/// the key.
#[macro_export]
macro_rules! export_function_with_key {
    ($entry:ident, $body:ident, $dispatch:expr) => {
        #[allow(dead_code)]
        extern "C" fn $body(
            lent: u64,
            badge: u64,
            input0: u64,
            input1: u64,
            input2: u64,
            input3: u64,
            input4: u64,
            input5: u64,
        ) -> $crate::PpcResult {
            ($dispatch)(
                badge,
                $crate::RawKey::from_wire(lent),
                [input0, input1, input2, input3, input4, input5],
            )
        }
        $crate::ppc_export!(#[allow(dead_code)] fn $entry => $body);
    };
}
