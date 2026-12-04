//! Native histogram chunk encoder (`ENC_HISTOGRAM`, encoding byte 2).
//!
//! The decoder lives in `tsdb-reader`; this is its inverse, written against that
//! decoder rather than against the Go source, so the two cannot drift apart
//! silently. The layout, once decoupled from Prometheus' prose:
//!
//! ```text
//! header      3 bytes: u16 sample count, then reset-hint bits in the top of byte 2
//! layout      zero threshold, schema, positive spans, negative spans
//! sample 1    t, count, zero count, sum (raw 64 bits), bucket deltas (pos, neg)
//! sample n    t (delta of delta), count (dod), zero (dod), sum (XOR),
//!             bucket dod per bucket
//! ```
//!
//! Three details are easy to get wrong and are called out in the code:
//!
//! * the first sample stores **first differences across buckets**, not absolute
//!   counts, because the decoder accumulates them within the sample;
//! * later samples store the **delta of the sample-to-sample delta** per bucket;
//! * the counter-reset hint lives in the *third* header byte for this encoding.
//!
//! Only the non-ST form is produced: it is what `ENC_HISTOGRAM` means, and the
//! start-timestamp variant would need a second decoder path for no fixture value.

use std::collections::BTreeMap;

use tsdb_reader::{IntHistogramSample, Span};

use super::bits::{write_varbit_int, write_varbit_uint, write_xor, BitWriter};

/// Encoding byte for an integer histogram chunk.
pub const ENC_HISTOGRAM: u8 = 2;

/// A histogram sample as a fixture declares it.
///
/// Counts are absolute and per bucket, which is how a `.test` file writes them
/// (`buckets:[1 2 3]`); spans are derived, not declared.
#[derive(Debug, Clone, PartialEq)]
pub struct HistSpec {
    /// Timestamp, milliseconds.
    pub timestamp: i64,
    /// Total observation count.
    pub count: u64,
    /// Observations in the zero bucket.
    pub zero_count: u64,
    /// Sum of the observations.
    pub sum: f64,
    /// Bucket resolution, 0 for the common case.
    pub schema: i32,
    /// Width of the zero bucket.
    pub zero_threshold: f64,
    /// Positive bucket counts, absolute, starting at the bucket after zero.
    pub buckets: Vec<i64>,
    /// Negative bucket counts, absolute, starting at the bucket below zero.
    pub negative_buckets: Vec<i64>,
    /// Explicit bounds for the custom-buckets schema.
    pub custom_values: Vec<f64>,
    /// Gauge or counter, as declared by the file.
    pub counter_reset_hint: tsdb_reader::CounterResetHint,
}

impl HistSpec {
    /// A counter sample with the given counts and no negative buckets.
    pub fn counter(timestamp: i64, count: u64, sum: f64, buckets: &[i64]) -> Self {
        Self {
            timestamp,
            count,
            zero_count: 0,
            sum,
            schema: 0,
            zero_threshold: 0.0,
            buckets: buckets.to_vec(),
            negative_buckets: Vec::new(),
            custom_values: Vec::new(),
            counter_reset_hint: tsdb_reader::CounterResetHint::NotCounterReset,
        }
    }
}

/// Encodes one chunk of integer histogram samples.
///
/// All samples must share a layout (schema, spans, zero threshold), which is what
/// the format requires anyway. A mismatch is a fixture bug and panics.
pub fn encode_int_histogram(samples: &[HistSpec]) -> Vec<u8> {
    assert!(!samples.is_empty(), "a chunk needs at least one sample");
    assert!(
        samples.len() <= u16::MAX as usize,
        "a chunk holds at most 65535 samples"
    );

    let layout = Layout::of_chunk(samples);

    let mut writer = BitWriter::with_capacity(16 + samples.len() * 8);
    write_layout(&mut writer, &layout);
    write_first_sample(&mut writer, &samples[0], &layout);
    write_remaining_samples(&mut writer, samples, &layout);

    let body = writer.finish();
    let mut out = Vec::with_capacity(body.len() + 3);
    out.extend_from_slice(&(samples.len() as u16).to_be_bytes());
    // Third byte: reset hint in the top two bits, the rest unused for ENC_HISTOGRAM.
    out.push((samples[0].counter_reset_hint.as_u8() & 0b11) << 6);
    out.extend_from_slice(&body);
    out
}

/// The parts of a histogram that are constant across a chunk.
#[derive(Debug, PartialEq, Eq)]
struct Layout {
    schema: i32,
    zero_threshold_bits: u64,
    pos_spans: Vec<Span>,
    neg_spans: Vec<Span>,
    custom_bits: Vec<u64>,
}

impl Layout {
    /// The layout a whole chunk shares: the union of every sample's non-zero
    /// buckets.
    ///
    /// Prometheus fixes the layout per chunk, so a sample whose bucket list is
    /// shorter than the chunk's simply has zeros at the end. Computing the union
    /// up front is what lets a fixture declare each sample independently and still
    /// produce a legal chunk.
    fn of_chunk(samples: &[HistSpec]) -> Self {
        let first = &samples[0];
        for sample in samples {
            assert_eq!(
                (sample.schema, sample.zero_threshold.to_bits()),
                (first.schema, first.zero_threshold.to_bits()),
                "samples in one chunk must share the schema and zero threshold"
            );
        }
        Self {
            schema: first.schema,
            zero_threshold_bits: first.zero_threshold.to_bits(),
            pos_spans: union_spans(samples.iter().map(|sample| sample.buckets.as_slice())),
            neg_spans: union_spans(
                samples
                    .iter()
                    .map(|sample| sample.negative_buckets.as_slice()),
            ),
            custom_bits: first
                .custom_values
                .iter()
                .map(|value| value.to_bits())
                .collect(),
        }
    }

}

/// Spans covering every position that is non-zero in *any* of `lists`.
fn union_spans<'a, I>(lists: I) -> Vec<Span>
where
    I: Iterator<Item = &'a [i64]>,
{
    let mut extent = 0usize;
    let mut occupied: Vec<bool> = Vec::new();
    for list in lists {
        if list.len() > occupied.len() {
            occupied.resize(list.len(), false);
            extent = list.len();
        }
        for (index, count) in list.iter().enumerate() {
            if *count != 0 {
                occupied[index] = true;
            }
        }
    }
    let _ = extent;
    let flags: Vec<i64> = occupied
        .iter()
        .map(|value| i64::from(*value))
        .collect();
    let spans = spans_of(&flags);
    if spans.is_empty() {
        vec![Span {
            offset: 0,
            length: 0,
        }]
    } else {
        spans
    }
}

/// First differences across the buckets of one sample.
///
/// The decoder rebuilds counts by accumulating twice: it adds each field to
/// `pos_dod`, then adds `pos_dod` to `pos_delta`, then accumulates `pos_delta`
/// across buckets. A reader that takes this at face value writes the wrong thing:
///
/// | sample | `f` (what counts must become) | field to write |
/// |---|---|---|
/// | 1 | `f1` | `f1` |
/// | 2 | `f2` | `f2 - f1` |
/// | 3 | `f3` | `(f3 - f2) - (f2 - f1)` |
///
/// So the second sample's field is the change of `f`, and every sample after it is
/// the change of *that* — two nested differences. Writing `f_n - f_{n-1}` for
/// every sample keeps the first two samples right and doubles the third, which is
/// exactly the 1, 2, 4, 4 the round-trip test caught.
fn first_differences(counts: &[i64]) -> Vec<i64> {
    let mut out = Vec::with_capacity(counts.len());
    let mut previous = 0i64;
    for &count in counts {
        out.push(count.wrapping_sub(previous));
        previous = count;
    }
    out
}

/// The counts a sample contributes to a layout, in span order.
///
/// A bucket outside the layout cannot be represented, which is a fixture bug.
fn compact(buckets: &[i64], spans: &[Span]) -> Vec<i64> {
    let mut out = Vec::with_capacity(spans.iter().map(|span| span.length as usize).sum());
    let mut position = 0usize;
    for span in spans {
        position += span.offset.max(0) as usize;
        for index in 0..span.length as usize {
            out.push(*buckets.get(position + index).unwrap_or(&0));
        }
        position += span.length as usize;
    }
    out
}

/// Runs of non-zero buckets, as `(offset from the previous run, length)`.
///
/// This is Prometheus' `spansFromBuckets`: a span covers a contiguous run of
/// non-zero buckets, and the offset is the number of empty buckets skipped since
/// the previous run ended.
fn spans_of(buckets: &[i64]) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut index = 0usize;
    let mut previous_end = 0usize;
    while index < buckets.len() {
        if buckets[index] == 0 {
            index += 1;
            continue;
        }
        let start = index;
        while index < buckets.len() && buckets[index] != 0 {
            index += 1;
        }
        let length = (index - start) as u32;
        let offset = if spans.is_empty() {
            start as i32
        } else {
            (start - previous_end) as i32
        };
        spans.push(Span { offset, length });
        previous_end = index;
    }
    spans
}

fn write_layout(writer: &mut BitWriter, layout: &Layout) {
    // Zero threshold: 0 is the special case, everything else takes the escape.
    if layout.zero_threshold_bits == 0.0f64.to_bits() {
        writer.write_byte(0);
    } else {
        writer.write_byte(255);
        writer.write_bits(layout.zero_threshold_bits, 64);
    }
    write_varbit_int(writer, i64::from(layout.schema));
    write_spans(writer, &layout.pos_spans);
    write_spans(writer, &layout.neg_spans);
    if layout.schema == -53 {
        write_varbit_uint(writer, layout.custom_bits.len() as u64);
        for bits in &layout.custom_bits {
            // 0 means "the next 64 bits are the value"; a non-zero header would
            // mean a thousandth-precision number, which fixtures do not need.
            write_varbit_uint(writer, 0);
            writer.write_bits(*bits, 64);
        }
    }
}

fn write_spans(writer: &mut BitWriter, spans: &[Span]) {
    write_varbit_uint(writer, spans.len() as u64);
    for span in spans {
        write_varbit_uint(writer, u64::from(span.length));
        write_varbit_int(writer, i64::from(span.offset));
    }
}

fn write_first_sample(writer: &mut BitWriter, sample: &HistSpec, layout: &Layout) {
    write_varbit_int(writer, sample.timestamp);
    write_varbit_uint(writer, sample.count);
    write_varbit_uint(writer, sample.zero_count);
    writer.write_bits(sample.sum.to_bits(), 64);

    // The first sample stores the first differences raw; there is no previous
    // sample to difference against yet.
    for value in first_differences(&compact(&sample.buckets, &layout.pos_spans)) {
        write_varbit_int(writer, value);
    }
    for value in first_differences(&compact(&sample.negative_buckets, &layout.neg_spans)) {
        write_varbit_int(writer, value);
    }
}

fn write_remaining_samples(writer: &mut BitWriter, samples: &[HistSpec], layout: &Layout) {
    let mut state = State::new(&samples[0], layout);
    for sample in &samples[1..] {
        // Timestamps and the two counters are delta-of-delta.
        let time_delta = sample.timestamp.wrapping_sub(state.timestamp);
        write_varbit_int(writer, time_delta.wrapping_sub(state.time_delta));
        state.time_delta = time_delta;
        state.timestamp = sample.timestamp;

        let count_delta = (sample.count as i64).wrapping_sub(state.count as i64);
        write_varbit_int(writer, count_delta.wrapping_sub(state.count_delta));
        state.count_delta = count_delta;
        state.count = sample.count;

        let zero_delta = (sample.zero_count as i64).wrapping_sub(state.zero_count as i64);
        write_varbit_int(writer, zero_delta.wrapping_sub(state.zero_delta));
        state.zero_delta = zero_delta;
        state.zero_count = sample.zero_count;

        write_xor(
            writer,
            state.sum,
            sample.sum,
            &mut state.sum_leading,
            &mut state.sum_trailing,
        );
        state.sum = sample.sum;

        // Two nested differences: first across buckets, then across samples, then
        // across samples again.
        let positions = first_differences(&compact(&sample.buckets, &layout.pos_spans));
        for (index, &value) in positions.iter().enumerate() {
            let delta = value.wrapping_sub(state.pos_diff[index]);
            write_varbit_int(writer, delta.wrapping_sub(state.pos_delta[index]));
            state.pos_delta[index] = delta;
            state.pos_diff[index] = value;
        }
        let negatives =
            first_differences(&compact(&sample.negative_buckets, &layout.neg_spans));
        for (index, &value) in negatives.iter().enumerate() {
            let delta = value.wrapping_sub(state.neg_diff[index]);
            write_varbit_int(writer, delta.wrapping_sub(state.neg_delta[index]));
            state.neg_delta[index] = delta;
            state.neg_diff[index] = value;
        }
    }
}

/// Running state that the delta-of-delta scheme needs.
struct State {
    timestamp: i64,
    time_delta: i64,
    count: u64,
    count_delta: i64,
    zero_count: u64,
    zero_delta: i64,
    sum: f64,
    sum_leading: u8,
    sum_trailing: u8,
    /// First differences of the previous sample, per bucket.
    pos_diff: Vec<i64>,
    neg_diff: Vec<i64>,
    /// Change of the first differences since the previous sample.
    pos_delta: Vec<i64>,
    neg_delta: Vec<i64>,
}

impl State {
    fn new(first: &HistSpec, layout: &Layout) -> Self {
        Self {
            timestamp: first.timestamp,
            time_delta: 0,
            count: first.count,
            count_delta: 0,
            zero_count: first.zero_count,
            zero_delta: 0,
            sum: first.sum,
            sum_leading: 0,
            sum_trailing: 0,
            pos_diff: first_differences(&compact(&first.buckets, &layout.pos_spans)),
            neg_diff: first_differences(&compact(&first.negative_buckets, &layout.neg_spans)),
            pos_delta: vec![0; layout.pos_spans.iter().map(|s| s.length as usize).sum()],
            neg_delta: vec![0; layout.neg_spans.iter().map(|s| s.length as usize).sum()],
        }
    }
}

/// The buckets a sample actually carries, given its spans.
///
/// The decoder reconstructs absolute counts from spans; a fixture is easier to
/// write as a flat list, so this is the conversion used by the round-trip test.
pub fn absolute_buckets(spans: &[Span], counts: &[i64]) -> Vec<i64> {
    let mut out = Vec::new();
    let mut position = 0usize;
    for span in spans {
        position += span.offset.max(0) as usize;
        for index in 0..span.length as usize {
            out.push(*counts.get(position + index).unwrap_or(&0));
        }
        position += span.length as usize;
    }
    out
}

/// Re-exported so tests can build a sample from a decoded one.
pub fn spec_from_decoded(sample: &IntHistogramSample<'_>) -> HistSpec {
    let buckets: BTreeMap<usize, i64> = {
        let mut map = BTreeMap::new();
        let mut position = 0usize;
        for span in sample.pos_spans {
            position += span.offset.max(0) as usize;
            for index in 0..span.length as usize {
                map.insert(position + index, *sample.pos_counts.get(position + index).unwrap_or(&0));
            }
            position += span.length as usize;
        }
        map
    };
    let width = buckets.keys().copied().max().map(|max| max + 1).unwrap_or(0);
    let mut flat = vec![0i64; width];
    for (index, count) in buckets {
        flat[index] = count;
    }
    let neg_buckets: BTreeMap<usize, i64> = {
        let mut map = BTreeMap::new();
        let mut position = 0usize;
        for span in sample.neg_spans {
            position += span.offset.max(0) as usize;
            for index in 0..span.length as usize {
                map.insert(position + index, *sample.neg_counts.get(position + index).unwrap_or(&0));
            }
            position += span.length as usize;
        }
        map
    };
    let neg_width = neg_buckets.keys().copied().max().map(|max| max + 1).unwrap_or(0);
    let mut neg_flat = vec![0i64; neg_width];
    for (index, count) in neg_buckets {
        neg_flat[index] = count;
    }
    HistSpec {
        timestamp: sample.ts,
        count: sample.count,
        zero_count: sample.zero_count,
        sum: sample.sum,
        schema: sample.schema,
        zero_threshold: sample.zero_threshold,
        buckets: flat,
        negative_buckets: neg_flat,
        custom_values: sample.custom_values.to_vec(),
        counter_reset_hint: sample.counter_reset_hint,
    }
}
