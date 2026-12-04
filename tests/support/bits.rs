//! Bit-level writer for the TSDB chunk encodings.
//!
//! The mirror of `tsdb-reader`'s `BitReader`: bits are appended most significant
//! first inside each byte, and the final byte is padded with zeros.
//!
//! Only what the histogram encoder needs is here. A writer is a test tool, not a
//! product: it exists so the fixtures can contain what a Prometheus block
//! contains, and it is verified by reading the result back with the real decoder.

/// Accumulates bits into a byte buffer.
#[derive(Debug, Default)]
pub struct BitWriter {
    out: Vec<u8>,
    /// Bits of the byte being filled, left-aligned; `filled` of them are used.
    current: u8,
    filled: u8,
}

impl BitWriter {
    /// A writer with room for `capacity` bytes.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            current: 0,
            filled: 0,
        }
    }

    /// Appends the low `count` bits of `value`, most significant first.
    ///
    /// `count` must be 1..=64. Values wider than the field are truncated, which
    /// matches what the reader would see.
    pub fn write_bits(&mut self, value: u64, count: u8) {
        debug_assert!((1..=64).contains(&count));
        for index in (0..count).rev() {
            let bit = (value >> index) & 1;
            self.current = (self.current << 1) | bit as u8;
            self.filled += 1;
            if self.filled == 8 {
                self.out.push(self.current);
                self.current = 0;
                self.filled = 0;
            }
        }
    }

    /// Appends one bit.
    pub fn write_bit(&mut self, bit: bool) {
        self.write_bits(u64::from(bit), 1);
    }

    /// Appends a whole byte, which is only valid on a byte boundary.
    pub fn write_byte(&mut self, byte: u8) {
        debug_assert_eq!(self.filled, 0, "write_byte on a bit boundary");
        self.out.push(byte);
    }

    /// Pads with zeros to the next byte boundary and returns the buffer.
    pub fn finish(mut self) -> Vec<u8> {
        if self.filled > 0 {
            self.out.push(self.current << (8 - self.filled));
        }
        self.out
    }
}

/// Widths Prometheus' varbit encoding can express, in bits.
const VARBIT_WIDTHS: &[u8] = &[0, 3, 6, 9, 12, 18, 25, 56, 64];

/// Writes the one-prefix for a width: `0` for zero, `10` for 3 bits, ...,
/// `11111111` for 64 bits.
fn write_varbit_prefix(writer: &mut BitWriter, width: u8) {
    let index = VARBIT_WIDTHS
        .iter()
        .position(|candidate| *candidate == width)
        .expect("width is in the table");
    // `index` ones followed by a zero, except the last entry which is all ones.
    for _ in 0..index {
        writer.write_bit(true);
    }
    if index < VARBIT_WIDTHS.len() - 1 {
        writer.write_bit(false);
    }
}

/// Writes a signed integer in Prometheus' varbit form.
///
/// The value range per width is asymmetric: a `w`-bit field holds
/// `-(2^(w-1) - 1) ..= 2^(w-1)`, because the decoder maps `2^(w-1)` to itself
/// and only larger bit patterns to negatives (upstream uses `>` not `>=`).
pub fn write_varbit_int(writer: &mut BitWriter, value: i64) {
    if value == 0 {
        writer.write_bit(false);
        return;
    }
    for &width in VARBIT_WIDTHS.iter().skip(1) {
        let limit: i128 = 1i128 << (width - 1);
        let fits = if value > 0 {
            (value as i128) <= limit
        } else {
            -(value as i128) < limit
        };
        if !fits {
            continue;
        }
        write_varbit_prefix(writer, width);
        let bits = if value >= 0 {
            value as u64
        } else {
            // Two's complement in `width` bits.
            (value as i128 + (1i128 << width)) as u64
        };
        writer.write_bits(bits, width);
        return;
    }
    unreachable!("64 bits always fits");
}

/// Writes an unsigned integer in Prometheus' varbit form.
pub fn write_varbit_uint(writer: &mut BitWriter, value: u64) {
    if value == 0 {
        writer.write_bit(false);
        return;
    }
    for &width in VARBIT_WIDTHS.iter().skip(1) {
        if width == 64 || value < (1u64 << width) {
            write_varbit_prefix(writer, width);
            writer.write_bits(value, width);
            return;
        }
    }
    unreachable!("64 bits always fits");
}

/// Writes an `f64` against a previous value with the gorilla XOR scheme.
///
/// The reader accepts three forms; this writer always emits the "new window"
/// form when the value changed. That is the least clever encoding and therefore
/// the one least likely to have an off-by-one in it.
pub fn write_xor(writer: &mut BitWriter, previous: f64, value: f64, leading: &mut u8, trailing: &mut u8) {
    if previous.to_bits() == value.to_bits() {
        writer.write_bit(false);
        return;
    }
    writer.write_bit(true);
    // A new window, so the "reuse the previous window" shortcut is not taken.
    writer.write_bit(true);

    let xor = previous.to_bits() ^ value.to_bits();
    let leading_zeros = xor.leading_zeros().min(31) as u8;
    let trailing_zeros = xor.trailing_zeros().min(63) as u8;
    // The window has to leave at least one significant bit.
    let trailing_zeros = trailing_zeros.min(63 - leading_zeros);
    let meaningful = 64 - leading_zeros - trailing_zeros;

    writer.write_bits(u64::from(leading_zeros), 5);
    writer.write_bits(u64::from(meaningful % 64), 6);
    writer.write_bits(xor >> trailing_zeros, meaningful);

    *leading = leading_zeros;
    *trailing = trailing_zeros;
}

#[cfg(test)]
mod tests {

    /// Reads back with the same rules as the crate under test, so a change in
    /// one side shows up as a failure rather than as a corrupt fixture.
    struct Reader<'a> {
        data: &'a [u8],
        bit: usize,
    }

    impl<'a> Reader<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self { data, bit: 0 }
        }

        fn read_bit(&mut self) -> bool {
            let byte = self.data[self.bit / 8];
            let bit = (byte >> (7 - (self.bit % 8))) & 1;
            self.bit += 1;
            bit == 1
        }

        fn read_bits(&mut self, count: u8) -> u64 {
            let mut out = 0u64;
            for _ in 0..count {
                out = (out << 1) | u64::from(self.read_bit());
            }
            out
        }

        fn read_varbit_int(&mut self) -> i64 {
            let mut prefix = 0u8;
            for _ in 0..8 {
                prefix <<= 1;
                if !self.read_bit() {
                    break;
                }
                prefix |= 1;
            }
            let width = match prefix {
                0b0 => 0,
                0b10 => 3,
                0b110 => 6,
                0b1110 => 9,
                0b11110 => 12,
                0b111110 => 18,
                0b1111110 => 25,
                0b11111110 => 56,
                0b11111111 => return self.read_bits(64) as i64,
                other => panic!("bad prefix {other:b}"),
            };
            if width == 0 {
                return 0;
            }
            let mut bits = self.read_bits(width);
            if bits > (1u64 << (width - 1)) {
                bits = bits.wrapping_sub(1u64 << width);
            }
            bits as i64
        }

        fn read_varbit_uint(&mut self) -> u64 {
            let mut prefix = 0u8;
            for _ in 0..8 {
                prefix <<= 1;
                if !self.read_bit() {
                    break;
                }
                prefix |= 1;
            }
            let width = match prefix {
                0b0 => 0,
                0b10 => 3,
                0b110 => 6,
                0b1110 => 9,
                0b11110 => 12,
                0b111110 => 18,
                0b1111110 => 25,
                0b11111110 => 56,
                0b11111111 => return self.read_bits(64),
                other => panic!("bad prefix {other:b}"),
            };
            if width == 0 {
                0
            } else {
                self.read_bits(width)
            }
        }
    }

    #[test]
    fn bits_are_packed_most_significant_first() {
        let mut writer = super::BitWriter::default();
        writer.write_bits(0b101, 3);
        writer.write_bits(0b11, 2);
        assert_eq!(writer.finish(), vec![0b1011_1000]);
    }

    #[test]
    fn a_byte_write_requires_a_boundary() {
        let mut writer = super::BitWriter::default();
        writer.write_bits(1, 1);
        writer.write_bits(0, 7);
        writer.write_byte(0xAB);
        assert_eq!(writer.finish(), vec![0b1000_0000, 0xAB]);
    }

    #[test]
    fn varbit_ints_round_trip() {
        for value in [
            0i64, 1, -1, 4, 5, -4, 31, 32, -31, -32, 255, 256, -255, -256, 65_535, 1 << 24,
            -(1 << 24), 1 << 40, -(1 << 40), i64::MAX, i64::MIN + 1,
        ] {
            let mut writer = super::BitWriter::default();
            super::write_varbit_int(&mut writer, value);
            let data = writer.finish();
            let mut reader = Reader::new(&data);
            assert_eq!(reader.read_varbit_int(), value, "value {value}");
        }
    }

    #[test]
    fn varbit_uints_round_trip() {
        for value in [0u64, 1, 7, 8, 63, 64, 1023, 1024, 1 << 20, 1 << 40, u64::MAX] {
            let mut writer = super::BitWriter::default();
            super::write_varbit_uint(&mut writer, value);
            let data = writer.finish();
            let mut reader = Reader::new(&data);
            assert_eq!(reader.read_varbit_uint(), value, "value {value}");
        }
    }

    #[test]
    fn xor_floats_round_trip_through_the_reader_rules() {
        // Mirror of `xor_read`: 0 = unchanged, 10 = same window, 11 = new window.
        fn xor_read(reader: &mut Reader<'_>, value: &mut f64, leading: &mut u8, trailing: &mut u8) {
            if !reader.read_bit() {
                return;
            }
            if !reader.read_bit() {
                let bits = reader.read_bits(64 - *leading - *trailing);
                *value = f64::from_bits(value.to_bits() ^ (bits << *trailing));
                return;
            }
            let new_leading = reader.read_bits(5) as u8;
            let mut bits = reader.read_bits(6) as u8;
            if bits == 0 {
                bits = 64;
            }
            let new_trailing = 64 - new_leading - bits;
            *leading = new_leading;
            *trailing = new_trailing;
            let payload = reader.read_bits(bits);
            *value = f64::from_bits(value.to_bits() ^ (payload << new_trailing));
        }

        let values = [
            0.0f64,
            1.0,
            -1.0,
            1e-9,
            1e300,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::from_bits(0x7ff0_0000_0000_0002),
            0.1 + 0.2,
        ];
        let mut writer = super::BitWriter::default();
        let (mut leading, mut trailing) = (0u8, 0u8);
        let mut previous = 0.0f64;
        for value in values {
            super::write_xor(&mut writer, previous, value, &mut leading, &mut trailing);
            previous = value;
        }

        let data = writer.finish();
        let mut reader = Reader::new(&data);
        let (mut leading, mut trailing) = (0u8, 0u8);
        let mut value = 0.0f64;
        for expected in values {
            xor_read(&mut reader, &mut value, &mut leading, &mut trailing);
            assert_eq!(value.to_bits(), expected.to_bits(), "expected {expected}");
        }
    }
}
