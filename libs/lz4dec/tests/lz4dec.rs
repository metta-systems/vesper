//! Host tests of the LZ4 block decoder against the reference LZ4 (liblz4,
//! through the `lz4` crate): blocks the reference encoder writes at every
//! level decode to their input, and damaged or random blocks never decode to
//! anything the reference does not, nor write out of bounds.

#[cfg(test)]
mod tests {
    use {
        lz4::block::{self, CompressionMode},
        vesper_lz4dec::{Error, decompress},
    };

    /// The reference encoder's modes: fast, its default, and high compression at its usual and
    /// its highest level.
    const MODES: [CompressionMode; 4] = [
        CompressionMode::FAST(1),
        CompressionMode::DEFAULT,
        CompressionMode::HIGHCOMPRESSION(9),
        CompressionMode::HIGHCOMPRESSION(12),
    ];

    /// A deterministic xorshift generator, so a failure repeats.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(bound).unwrap()).unwrap()
        }

        fn bytes(&mut self, length: usize) -> Vec<u8> {
            (0..length).map(|_| self.next().to_le_bytes()[0]).collect()
        }
    }

    /// Inputs that reach every path: empty and tiny ones, literal runs around the
    /// length extensions (15, 15 + 255), long runs of one byte (offset 1), short
    /// periods (overlapping matches, and offsets around the 16-byte copies),
    /// incompressible data, and text-like data of many short matches.
    fn corpus() -> Vec<Vec<u8>> {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let mut inputs = vec![Vec::new(), vec![7], b"abcd".to_vec(), vec![0; 100_000]];
        for length in [14, 15, 16, 269, 270, 271, 524, 525, 526, 65_536] {
            inputs.push(random.bytes(length));
        }
        // Offsets below, at and above the decoder's 16-byte copies, and matches longer than one.
        for period in 1..=40_u8 {
            inputs.push((0..period).cycle().take(5000).collect());
        }
        let words: [&[u8]; 8] = [
            b"capability ",
            b"nucleus ",
            b"kickstart ",
            b"archive ",
            b"frame ",
            b"the ",
            b"of ",
            b"\n",
        ];
        let mut text = Vec::new();
        while text.len() < 200_000 {
            text.extend_from_slice(words[random.below(words.len())]);
        }
        inputs.push(text);
        let mut mixed = random.bytes(3000);
        mixed.extend(vec![0xff; 70_000]);
        mixed.extend(random.bytes(3000));
        inputs.push(mixed);
        inputs
    }

    /// What the reference decoder makes of `input` with room for `capacity` bytes.
    fn reference(input: &[u8], capacity: usize) -> Option<Vec<u8>> {
        let mut output = vec![0; capacity];
        let written =
            block::decompress_to_buffer(input, Some(i32::try_from(capacity).unwrap()), &mut output)
                .ok()?;
        output.truncate(written);
        Some(output)
    }

    /// What this decoder makes of `input` with room for `capacity` bytes.
    fn ours(input: &[u8], capacity: usize) -> Result<Vec<u8>, Error> {
        let mut output = vec![0; capacity];
        let written = decompress(input, &mut output)?;
        output.truncate(written);
        Ok(output)
    }

    fn compressed(input: &[u8], mode: CompressionMode) -> Vec<u8> {
        block::compress(input, Some(mode), false).unwrap()
    }

    #[test]
    fn reference_blocks_decode_to_their_input() {
        for input in corpus() {
            for mode in MODES {
                let block = compressed(&input, mode);
                assert_eq!(
                    ours(&block, input.len()).as_deref(),
                    Ok(input.as_slice()),
                    "{} bytes, {mode:?}",
                    input.len()
                );
                // Room to spare changes nothing: the count says where it ends.
                assert_eq!(ours(&block, input.len() + 100).unwrap(), input);
            }
        }
    }

    #[test]
    fn an_output_short_of_the_block_is_refused() {
        for input in corpus().into_iter().filter(|input| input.len() < 6000) {
            let block = compressed(&input, CompressionMode::HIGHCOMPRESSION(12));
            for capacity in 0..input.len() {
                assert_eq!(
                    ours(&block, capacity),
                    Err(Error::OutputTooSmall),
                    "{} bytes into {capacity}",
                    input.len()
                );
            }
        }
    }

    #[test]
    fn a_cut_block_decodes_to_a_prefix_or_is_refused() {
        for input in corpus().into_iter().filter(|input| input.len() < 6000) {
            let block = compressed(&input, CompressionMode::DEFAULT);
            for cut in 0..block.len() {
                match ours(&block[..cut], input.len()) {
                    // A cut right after a sequence's literals is a block of its own.
                    Ok(output) => assert!(input.starts_with(&output)),
                    Err(error) => assert_ne!(error, Error::OutputTooSmall),
                }
            }
        }
    }

    #[test]
    fn malformed_blocks_are_refused() {
        // Nothing at all, not even a token.
        assert_eq!(decompress(&[], &mut []), Err(Error::Truncated));
        // One empty literal run: an empty block.
        assert_eq!(decompress(&[0x00], &mut []), Ok(0));
        // A match of offset 0.
        assert_eq!(
            decompress(&[0x10, b'a', 0, 0, 0x00], &mut [0; 16]),
            Err(Error::BadOffset)
        );
        // A match reaching back before the output.
        assert_eq!(
            decompress(&[0x10, b'a', 2, 0, 0x00], &mut [0; 16]),
            Err(Error::BadOffset)
        );
        // Literals the input does not have.
        assert_eq!(
            decompress(&[0x30, b'a'], &mut [0; 16]),
            Err(Error::Truncated)
        );
        // A length extension the input does not finish.
        assert_eq!(
            decompress(&[0xf0, 0xff, 0xff], &mut [0; 1024]),
            Err(Error::Truncated)
        );
        // A block ending after a match, without its last literals.
        assert_eq!(
            decompress(&[0x10, b'a', 1, 0], &mut [0; 16]),
            Err(Error::Truncated)
        );
    }

    #[test]
    fn an_overlapping_match_repeats_its_offset() {
        // "ab", then a match of offset 2 and length 4 + 3, then no literals.
        let mut output = [0; 9];
        assert_eq!(
            decompress(&[0x23, b'a', b'b', 2, 0, 0x00], &mut output),
            Ok(9)
        );
        assert_eq!(&output, b"ababababa");
    }

    /// Whatever the reference decodes, this decoder decodes the same, and whatever
    /// both decode is the same. This one may also accept blocks that break the
    /// format's end rules (the last five bytes literals, the last match starting
    /// twelve bytes before the end), which only the reference's speed relies on.
    fn agrees_with_reference(input: &[u8], capacity: usize) {
        let expected = reference(input, capacity);
        let decoded = ours(input, capacity);
        if let Some(expected) = expected {
            assert_eq!(decoded, Ok(expected), "{input:02x?} into {capacity}");
        }
    }

    #[test]
    fn damaged_blocks_decode_as_the_reference_does() {
        let mut random = Random(0x2545_f491_4f6c_dd1d);
        let blocks: Vec<(Vec<u8>, usize)> = corpus()
            .into_iter()
            .filter(|input| !input.is_empty() && input.len() < 6000)
            .map(|input| (compressed(&input, CompressionMode::DEFAULT), input.len()))
            .collect();
        for _ in 0..20_000 {
            let (block, length) = &blocks[random.below(blocks.len())];
            let mut damaged = block.clone();
            for _ in 0..=random.below(3) {
                let at = random.below(damaged.len());
                damaged[at] = random.bytes(1)[0];
            }
            agrees_with_reference(&damaged, *length);
        }
    }

    #[test]
    fn random_bytes_decode_as_the_reference_does() {
        let mut random = Random(0xd1b5_4a32_d192_ed03);
        for _ in 0..20_000 {
            let length = random.below(64);
            let input = random.bytes(length);
            agrees_with_reference(&input, random.below(512));
        }
    }
}
