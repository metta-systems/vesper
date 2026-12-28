#![no_std]
#![forbid(unsafe_code)]

//! A minimal decoder of one raw LZ4 block (the LZ4 block format, without the
//! frame around it): [`decompress`] writes what the block decodes to into a
//! buffer the caller gives, and refuses a block that reads or writes out of
//! bounds. It allocates nothing and keeps no state but a few indices.
//!
//! A block is a run of sequences. Each starts with a token: its high four
//! bits are the count of literals that follow, its low four bits the length
//! of the match after them, less 4. A nibble of 15 continues in the bytes
//! after it, each added, until one below 255. A match is a little-endian
//! 16-bit offset back into the output, then its length extension; it may
//! overlap what it writes (an offset of 1 repeats one byte). The last
//! sequence has literals only, and ends the input.

/// Why a block does not decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The input ends inside a sequence.
    Truncated,
    /// A match has offset 0, or reaches back before the start of the output.
    BadOffset,
    /// The output buffer does not hold what the block decodes to.
    OutputTooSmall,
}

/// The shortest match a sequence encodes: its length nibble counts above it.
const MIN_MATCH: usize = 4;

/// A length nibble that continues in the bytes after it.
const EXTENDED: usize = 15;

/// Bytes a short literal run or match is copied in at once, where the input
/// and the output have them: one fixed-size copy in place of a `memcpy` call
/// of the exact length. What it copies past the run is written over by the
/// sequences after it.
const BATCH: usize = 16;

/// Decode the LZ4 block `input` into `output`; returns how many bytes of
/// `output` it wrote. The caller compares that with the size it expects.
/// Up to 16 bytes of `output` after that may be changed too.
///
/// # Errors
///
/// A block that ends inside a sequence, a match out of the output, or an
/// `output` too small.
pub fn decompress(input: &[u8], output: &mut [u8]) -> Result<usize, Error> {
    let mut read = 0;
    let mut written = 0;
    loop {
        let token = usize::from(*input.get(read).ok_or(Error::Truncated)?);
        read += 1;

        let literals = length(input, &mut read, token >> 4)?;
        let literals_end = read.checked_add(literals).ok_or(Error::Truncated)?;
        let written_end = written + literals;
        if literals <= BATCH
            && let (Some(source), Some(destination)) = (
                input.get(read..read + BATCH),
                output.get_mut(written..written + BATCH),
            )
        {
            destination.copy_from_slice(source);
        } else {
            let source = input.get(read..literals_end).ok_or(Error::Truncated)?;
            output
                .get_mut(written..written_end)
                .ok_or(Error::OutputTooSmall)?
                .copy_from_slice(source);
        }
        read = literals_end;
        written = written_end;
        if read == input.len() {
            return Ok(written);
        }

        let offset = match input.get(read..read + 2) {
            Some(&[low, high]) => usize::from(u16::from_le_bytes([low, high])),
            _ => return Err(Error::Truncated),
        };
        read += 2;
        if offset == 0 || offset > written {
            return Err(Error::BadOffset);
        }
        let match_end = written
            .checked_add(length(input, &mut read, token & 0xf)? + MIN_MATCH)
            .filter(|&end| end <= output.len())
            .ok_or(Error::OutputTooSmall)?;
        // The match repeats the `offset` bytes before it: copy from its start in chunks that
        // never overlap what they write, each as long as everything copied so far. Checked
        // slices rather than `copy_within`, whose range checks would panic.
        let mut start = written - offset;
        let mut copied_to = written;
        if offset >= BATCH
            && let Some((copied, rest)) = output.split_at_mut_checked(written)
            && let (Some(source), Some(destination)) =
                (copied.get(start..start + BATCH), rest.get_mut(..BATCH))
        {
            destination.copy_from_slice(source);
            // Both ends move on, so what is left stays `offset` behind.
            start += BATCH;
            copied_to += BATCH;
        }
        while copied_to < match_end {
            let chunk = (match_end - copied_to).min(copied_to - start);
            let (copied, rest) = output
                .split_at_mut_checked(copied_to)
                .ok_or(Error::OutputTooSmall)?;
            let source = copied.get(start..start + chunk).ok_or(Error::BadOffset)?;
            rest.get_mut(..chunk)
                .ok_or(Error::OutputTooSmall)?
                .copy_from_slice(source);
            copied_to += chunk;
        }
        written = match_end;
    }
}

/// A length whose `nibble` was read from a token, with its extension bytes
/// from `input` at `read` when the nibble is [`EXTENDED`].
fn length(input: &[u8], read: &mut usize, nibble: usize) -> Result<usize, Error> {
    let mut length = nibble;
    if nibble == EXTENDED {
        loop {
            let byte = *input.get(*read).ok_or(Error::Truncated)?;
            *read += 1;
            // Each byte adds at most 255, so this cannot wrap before the input ends.
            length += usize::from(byte);
            if byte != u8::MAX {
                break;
            }
        }
    }
    Ok(length)
}
