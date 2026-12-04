//! Test support: a small writer for real TSDB blocks.
//!
//! Multi-block behaviour (selection, merging, overlaps, compaction) needs blocks
//! whose timestamps, labels and chunk layout are chosen by the test, which the
//! single Prometheus-made fixture cannot provide. This writer produces genuine
//! on-disk blocks — index v2 with a symbol table, postings and a postings table,
//! XOR-encoded chunk segments, optional tombstones — which `tsdb-reader` then
//! reads back like any other block.
//!
//! Everything is hand-rolled on purpose: the test suite must not depend on a Go
//! toolchain or on `tsdb-reader`'s private test helpers.

#![allow(dead_code)]

pub mod bits;
pub mod conformance;
pub mod fixtures;
pub mod histogram;
pub mod query;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Base timestamp used by the fixtures: 2023-11-14T22:13:20Z.
pub const TS: i64 = 1_700_000_000_000;

/// One minute in milliseconds, the usual block step in the tests.
pub const MINUTE: i64 = 60_000;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temporary directory that removes itself on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Creates a uniquely named directory under the system temp dir.
    pub fn new(tag: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tsdb-promql-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    /// Path of the directory.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// One series to write.
///
/// A series holds either float samples or native histogram samples, never both:
/// that is what the format allows, and mixing them in one chunk would produce a
/// block the reader rightly rejects.
#[derive(Debug, Clone)]
pub struct SeriesSpec {
    /// Label pairs; sorted by the writer.
    pub labels: Vec<(String, String)>,
    /// Float samples in ascending timestamp order.
    pub samples: Vec<(i64, f64)>,
    /// Native histogram samples, used when `samples` is empty.
    pub histograms: Vec<histogram::HistSpec>,
}

impl SeriesSpec {
    /// Builds a series from `&str` pairs and samples.
    pub fn new(labels: &[(&str, &str)], samples: &[(i64, f64)]) -> Self {
        let mut labels: Vec<(String, String)> = labels
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        labels.sort();
        Self {
            labels,
            samples: samples.to_vec(),
            histograms: Vec::new(),
        }
    }

    /// Builds a series whose samples are native histograms.
    pub fn histograms(labels: &[(&str, &str)], histograms: &[histogram::HistSpec]) -> Self {
        let mut labels: Vec<(String, String)> = labels
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        labels.sort();
        Self {
            labels,
            samples: Vec::new(),
            histograms: histograms.to_vec(),
        }
    }

    /// Builds a `__name__`-only series.
    pub fn metric(name: &str, samples: &[(i64, f64)]) -> Self {
        Self::new(&[("__name__", name)], samples)
    }

    /// Appends a label, keeping the set sorted.
    pub fn with_label(mut self, name: &str, value: &str) -> Self {
        self.labels.push((name.to_string(), value.to_string()));
        self.labels.sort();
        self
    }

    fn label(&self, name: &str) -> &str {
        self.labels
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }
}

/// Description of one block to write.
#[derive(Debug, Clone)]
pub struct BlockSpec {
    /// ULID written into `meta.json`.
    pub ulid: String,
    /// Directory name; defaults to the ULID.
    pub dir_name: Option<String>,
    /// `minTime` in `meta.json`.
    pub min_time: i64,
    /// `maxTime` in `meta.json`.
    pub max_time: i64,
    /// Compaction level.
    pub level: i32,
    /// Compaction parents: `(ulid, minTime, maxTime)`.
    pub parents: Vec<(String, i64, i64)>,
    /// Compaction sources.
    pub sources: Vec<String>,
    /// Series to write.
    pub series: Vec<SeriesSpec>,
    /// Tombstones: `(series index, min inclusive, max inclusive)`.
    pub tombstones: Vec<(usize, i64, i64)>,
    /// Samples per chunk (at least 1).
    pub samples_per_chunk: usize,
    /// Replace the index file with garbage.
    pub corrupt_index: bool,
    /// Skip writing `meta.json`.
    pub omit_meta: bool,
    /// Write invalid JSON into `meta.json`.
    pub broken_meta: bool,
    /// Write series records in insertion order instead of label order.
    ///
    /// Produces the index shape a non-Prometheus writer could accidentally
    /// create; the merge must reject it instead of grouping wrongly.
    pub unsorted_series: bool,
    /// Omit the postings sections from the index.
    ///
    /// The resulting block opens and its series section is readable, but label
    /// lookups fail — the shape of a block whose index was written half way.
    pub without_postings: bool,
}

impl BlockSpec {
    /// A block with the given ULID and metadata range.
    pub fn new(ulid: &str, min_time: i64, max_time: i64) -> Self {
        Self {
            ulid: ulid.to_string(),
            dir_name: None,
            min_time,
            max_time,
            level: 0,
            parents: Vec::new(),
            sources: Vec::new(),
            series: Vec::new(),
            tombstones: Vec::new(),
            samples_per_chunk: 3,
            corrupt_index: false,
            omit_meta: false,
            broken_meta: false,
            unsorted_series: false,
            without_postings: false,
        }
    }

    /// Adds a series.
    pub fn series(mut self, series: SeriesSpec) -> Self {
        self.series.push(series);
        self
    }

    /// Adds a series without consuming the builder.
    pub fn push_series(&mut self, series: SeriesSpec) -> &mut Self {
        self.series.push(series);
        self
    }

    /// Sets the compaction level.
    pub fn level(mut self, level: i32) -> Self {
        self.level = level;
        self
    }

    /// Declares a compaction parent.
    pub fn parent(mut self, ulid: &str, min_time: i64, max_time: i64) -> Self {
        self.parents.push((ulid.to_string(), min_time, max_time));
        self.sources.push(ulid.to_string());
        self
    }

    /// Declares a compaction source without a parent range.
    pub fn source(mut self, ulid: &str) -> Self {
        self.sources.push(ulid.to_string());
        self
    }

    /// Sets how many samples share a chunk.
    pub fn chunk_size(mut self, samples: usize) -> Self {
        self.samples_per_chunk = samples.max(1);
        self
    }

    /// Adds a tombstone for one series.
    pub fn tombstone(mut self, series: usize, min_time: i64, max_time: i64) -> Self {
        self.tombstones.push((series, min_time, max_time));
        self
    }

    /// Overrides the directory name (defaults to the ULID).
    pub fn dir_name(mut self, name: &str) -> Self {
        self.dir_name = Some(name.to_string());
        self
    }

    /// Writes a garbage index file.
    pub fn corrupt_index(mut self) -> Self {
        self.corrupt_index = true;
        self
    }

    /// Skips `meta.json`.
    pub fn without_meta(mut self) -> Self {
        self.omit_meta = true;
        self
    }

    /// Writes an unparsable `meta.json`.
    pub fn with_broken_meta(mut self) -> Self {
        self.broken_meta = true;
        self
    }

    /// Writes series records out of label order.
    pub fn unsorted_series(mut self) -> Self {
        self.unsorted_series = true;
        self
    }

    /// Omits the postings sections, so label lookups fail at query time.
    pub fn without_postings(mut self) -> Self {
        self.without_postings = true;
        self
    }
}

/// One chunk's worth of samples.
enum SampleGroup {
    Floats(Vec<(i64, f64)>),
    Histograms(Vec<histogram::HistSpec>),
}

/// A chunk key: the encoding plus the histogram layout.
type ChunkKey = (u8, i32, u64);

fn chunk_key(sample: &SampleKindRef<'_>) -> ChunkKey {
    match sample {
        SampleKindRef::Float(_) => (0x01, 0, 0),
        SampleKindRef::Histogram(histogram) => (
            histogram::ENC_HISTOGRAM,
            histogram.schema,
            histogram.zero_threshold.to_bits(),
        ),
    }
}

/// A sample, borrowed, so both kinds can be walked in one pass.
#[derive(Clone, Copy)]
enum SampleKindRef<'a> {
    Float((i64, f64)),
    Histogram(&'a histogram::HistSpec),
}

/// Groups a series' samples into chunks in time order.
///
/// A chunk closes when the kind or layout changes, or when it is full. Anything
/// else would produce chunks that overlap in time, which the format forbids.
fn series_chunks(series: &SeriesSpec, per_chunk: usize) -> Vec<SampleGroup> {
    let mut samples: Vec<SampleKindRef<'_>> = series
        .samples
        .iter()
        .map(|(timestamp, value)| SampleKindRef::Float((*timestamp, *value)))
        .chain(series.histograms.iter().map(SampleKindRef::Histogram))
        .collect();
    samples.sort_by_key(|sample| match sample {
        SampleKindRef::Float((timestamp, _)) => *timestamp,
        SampleKindRef::Histogram(histogram) => histogram.timestamp,
    });

    let per_chunk = per_chunk.max(1);
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < samples.len() {
        let key = chunk_key(&samples[index]);
        let mut end = index + 1;
        while end < samples.len()
            && end - index < per_chunk
            && chunk_key(&samples[end]) == key
        {
            end += 1;
        }
        let slice = &samples[index..end];
        out.push(match slice[0] {
            SampleKindRef::Float(_) => SampleGroup::Floats(
                slice
                    .iter()
                    .map(|sample| match sample {
                        SampleKindRef::Float(item) => *item,
                        SampleKindRef::Histogram(_) => unreachable!("key matches"),
                    })
                    .collect(),
            ),
            SampleKindRef::Histogram(_) => SampleGroup::Histograms(
                slice
                    .iter()
                    .map(|sample| match sample {
                        SampleKindRef::Histogram(item) => (*item).clone(),
                        SampleKindRef::Float(_) => unreachable!("key matches"),
                    })
                    .collect(),
            ),
        });
        index = end;
    }
    out
}

/// Appends one chunk record to the segment and records its reference.
fn push_chunk(
    segment: &mut Vec<u8>,
    encoding: u8,
    body: &[u8],
    min_time: i64,
    max_time: i64,
    chunks: &mut Vec<(i64, i64, u64)>,
) {
    let offset = segment.len() as u32;
    let mut len = Vec::new();
    uvarint(&mut len, body.len() as u64);
    segment.extend_from_slice(&len);
    segment.push(encoding);
    segment.extend_from_slice(body);
    // The record CRC covers the encoding byte followed by the body; the length
    // prefix counts the body only.
    let mut covered = Vec::with_capacity(body.len() + 1);
    covered.push(encoding);
    covered.extend_from_slice(body);
    segment.extend_from_slice(&crc32c::crc32c(&covered).to_be_bytes());
    chunks.push((min_time, max_time, u64::from(offset) & 0xffff_ffff));
}

/// Writes a block under `root/<dir>` and returns its directory.
pub fn write_block(root: &Path, spec: &BlockSpec) -> PathBuf {
    let dir = root.join(spec.dir_name.clone().unwrap_or_else(|| spec.ulid.clone()));
    std::fs::create_dir_all(dir.join("chunks")).expect("create block dirs");

    // 1. Chunk segment: every series' samples, split into fixed-size chunks.
    let mut segment = Vec::new();
    segment.extend_from_slice(&0x85BD_40DDu32.to_be_bytes());
    segment.push(1);
    segment.extend_from_slice(&[0, 0, 0]);

    let mut prepared: Vec<PreparedSeries> = Vec::new();
    for series in &spec.series {
        // A series can hold both float and histogram samples, and the chunks they
        // land in must neither overlap nor run backwards: the reader checks that
        // each chunk starts after the previous one ends. So the samples are
        // walked in time order and a chunk is closed as soon as the kind, the
        // histogram layout or the size changes.
        let mut pending: Vec<(i64, i64, u8, Vec<u8>)> = Vec::new();
        for group in series_chunks(series, spec.samples_per_chunk) {
            let (min_time, max_time, encoding, body) = match group {
                SampleGroup::Floats(items) => (
                    items.first().map(|(t, _)| *t).unwrap_or_default(),
                    items.last().map(|(t, _)| *t).unwrap_or_default(),
                    0x01,
                    encode_xor(&items),
                ),
                SampleGroup::Histograms(items) => (
                    items.first().map(|item| item.timestamp).unwrap_or_default(),
                    items.last().map(|item| item.timestamp).unwrap_or_default(),
                    histogram::ENC_HISTOGRAM,
                    histogram::encode_int_histogram(&items),
                ),
            };
            pending.push((min_time, max_time, encoding, body));
        }

        let mut chunks = Vec::with_capacity(pending.len());
        for (min_time, max_time, encoding, body) in pending {
            push_chunk(&mut segment, encoding, &body, min_time, max_time, &mut chunks);
        }
        prepared.push(PreparedSeries {
            labels: series.labels.clone(),
            chunks,
        });
    }

    if !spec.corrupt_index {
        std::fs::write(dir.join("chunks").join("000001"), &segment).expect("write chunk segment");
    } else {
        std::fs::write(dir.join("chunks").join("000001"), &segment).expect("write chunk segment");
        std::fs::write(dir.join("index"), b"not an index").expect("write broken index");
    }

    // 2. Index: order must be the on-disk label order.
    if !spec.unsorted_series {
        prepared.sort_by(|a, b| a.labels.cmp(&b.labels));
    }
    if !spec.corrupt_index {
        std::fs::write(
            dir.join("index"),
            build_index(&prepared, spec.without_postings),
        )
        .expect("write index");
    }

    // 3. Tombstones, referring to the same series references as the index.
    if !spec.tombstones.is_empty() {
        std::fs::write(
            dir.join("tombstones"),
            build_tombstones(&prepared, &spec.tombstones),
        )
        .expect("write tombstones");
    }

    // 4. meta.json.
    if !spec.omit_meta {
        let json = if spec.broken_meta {
            "{ this is not json".to_string()
        } else {
            meta_json(spec, &prepared)
        };
        std::fs::write(dir.join("meta.json"), json).expect("write meta.json");
    }

    dir
}

/// Convenience: writes a list of blocks into a fresh temp dir.
pub fn write_blocks(root: &Path, specs: &[BlockSpec]) -> Vec<PathBuf> {
    specs.iter().map(|spec| write_block(root, spec)).collect()
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

struct PreparedSeries {
    labels: Vec<(String, String)>,
    /// `(min_time, max_time, chunk reference)`.
    chunks: Vec<(i64, i64, u64)>,
}

fn uvarint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

/// MSB-first bit writer, the mirror image of Prometheus' `bstreamReader`.
struct BitWriter {
    out: Vec<u8>,
    current: u8,
    used: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            current: 0,
            used: 0,
        }
    }

    fn bit(&mut self, set: bool) {
        self.current = (self.current << 1) | set as u8;
        self.used += 1;
        if self.used == 8 {
            self.out.push(self.current);
            self.current = 0;
            self.used = 0;
        }
    }

    fn bits(&mut self, value: u64, count: u8) {
        for shift in (0..count).rev() {
            self.bit((value >> shift) & 1 == 1);
        }
    }

    fn uvarint(&mut self, mut value: u64) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            self.bits(byte as u64, 8);
            if value == 0 {
                break;
            }
        }
    }

    fn varint(&mut self, value: i64) {
        self.uvarint(zigzag(value));
    }

    fn finish(mut self) -> Vec<u8> {
        if self.used > 0 {
            self.current <<= 8 - self.used;
            self.out.push(self.current);
        }
        self.out
    }
}

/// Encodes samples with the XOR (gorilla) encoding, `ENC_XOR`.
fn encode_xor(samples: &[(i64, f64)]) -> Vec<u8> {
    assert!(!samples.is_empty(), "a chunk needs at least one sample");
    let mut out = Vec::new();
    out.extend_from_slice(&(samples.len() as u16).to_be_bytes());

    let mut bw = BitWriter::new();
    let (t0, v0) = samples[0];
    bw.varint(t0);
    bw.bits(v0.to_bits(), 64);

    if samples.len() > 1 {
        let (t1, v1) = samples[1];
        let first_delta = t1 - t0;
        bw.uvarint(first_delta as u64);
        let mut leading = 0u8;
        let mut trailing = 0u8;
        write_xor_value(&mut bw, v1, v0, &mut leading, &mut trailing, true);

        let mut previous_time = t1;
        let mut previous_value = v1;
        let mut delta = first_delta;
        for (time, value) in &samples[2..] {
            let dod = (time - previous_time) - delta;
            if dod == 0 {
                bw.bit(false);
            } else if (-8_192..=8_191).contains(&dod) {
                bw.bits(0b10, 2);
                bw.bits((dod as u64) & 0x3fff, 14);
            } else if (-65_536..=65_535).contains(&dod) {
                bw.bits(0b110, 3);
                bw.bits((dod as u64) & 0x1_ffff, 17);
            } else if (-524_288..=524_287).contains(&dod) {
                bw.bits(0b1110, 4);
                bw.bits((dod as u64) & 0xf_ffff, 20);
            } else {
                bw.bits(0b1111, 4);
                bw.bits(dod as u64, 64);
            }
            delta = time - previous_time;
            previous_time = *time;
            write_xor_value(
                &mut bw,
                *value,
                previous_value,
                &mut leading,
                &mut trailing,
                false,
            );
            previous_value = *value;
        }
    }

    out.extend_from_slice(&bw.finish());
    out
}

fn write_xor_value(
    bw: &mut BitWriter,
    value: f64,
    previous: f64,
    leading: &mut u8,
    trailing: &mut u8,
    first: bool,
) {
    let xor = value.to_bits() ^ previous.to_bits();
    if xor == 0 {
        bw.bit(false);
        return;
    }
    bw.bit(true);

    let new_leading = xor.leading_zeros().min(31) as u8;
    let new_trailing = xor.trailing_zeros() as u8;

    if !first && new_leading >= *leading && new_trailing >= *trailing {
        bw.bit(false);
        let meaningful = 64 - *leading - *trailing;
        bw.bits(xor >> *trailing, meaningful);
    } else {
        bw.bit(true);
        *leading = new_leading;
        *trailing = new_trailing;
        let meaningful = 64 - *leading - *trailing;
        bw.bits(*leading as u64, 5);
        bw.bits(
            if meaningful == 64 {
                0
            } else {
                meaningful as u64
            },
            6,
        );
        bw.bits(xor >> *trailing, meaningful);
    }
}

/// Assembles a complete index file (format v2) for the prepared series.
fn build_index(series: &[PreparedSeries], without_postings: bool) -> Vec<u8> {
    // Symbol table: every label name and value, sorted, deduplicated.
    let mut symbols: Vec<String> = Vec::new();
    for prepared in series {
        for (name, value) in &prepared.labels {
            symbols.push(name.clone());
            symbols.push(value.clone());
        }
    }
    symbols.sort();
    symbols.dedup();
    let symbol_ref = |needle: &str| -> u32 {
        symbols
            .binary_search_by(|probe| probe.as_str().cmp(needle))
            .expect("symbol present") as u32
    };

    let mut out = Vec::new();
    out.extend_from_slice(&0xBAAA_D700u32.to_be_bytes());
    out.push(2);

    // Symbol section: be32 len (count + payload), be32 count, entries, crc32c.
    let symbols_off = out.len();
    let mut payload = Vec::new();
    payload.extend_from_slice(&(symbols.len() as u32).to_be_bytes());
    for symbol in &symbols {
        uvarint(&mut payload, symbol.len() as u64);
        payload.extend_from_slice(symbol.as_bytes());
    }
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&crc32c::crc32c(&payload).to_be_bytes());

    while out.len() % 16 != 0 {
        out.push(0);
    }
    let series_off = out.len();

    // Series records, in label order, each 16-byte aligned.
    let mut refs = Vec::with_capacity(series.len());
    for prepared in series {
        let offset = out.len() as u64;
        refs.push(offset / 16);

        let mut body = Vec::new();
        uvarint(&mut body, prepared.labels.len() as u64);
        for (name, value) in &prepared.labels {
            uvarint(&mut body, symbol_ref(name) as u64);
            uvarint(&mut body, symbol_ref(value) as u64);
        }
        uvarint(&mut body, prepared.chunks.len() as u64);
        if let Some(((min_time, max_time, reference), rest)) = prepared.chunks.split_first() {
            uvarint(&mut body, zigzag(*min_time));
            uvarint(&mut body, (max_time - min_time) as u64);
            uvarint(&mut body, *reference);
            let mut previous_max = *max_time;
            let mut previous_ref = *reference as i64;
            for (min_time, max_time, reference) in rest {
                uvarint(&mut body, (min_time - previous_max) as u64);
                uvarint(&mut body, (max_time - min_time) as u64);
                uvarint(&mut body, zigzag(*reference as i64 - previous_ref));
                previous_max = *max_time;
                previous_ref = *reference as i64;
            }
        }

        uvarint(&mut out, body.len() as u64);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32c::crc32c(&body).to_be_bytes());
        while out.len() % 16 != 0 {
            out.push(0);
        }
    }

    if without_postings {
        // A block with a series section but no label space: readable, but every
        // matcher lookup reports "no postings offset table".
        let toc = build_toc(
            symbols_off as u64,
            series_off as u64,
            out.len() as u64,
            0,
            0,
        );
        out.extend_from_slice(&toc);
        return out;
    }

    let postings_off = out.len();

    // Postings lists: the all-series key first, then one list per label pair.
    let mut lists: Vec<(String, String, u64)> = Vec::with_capacity(series.len() + 1);
    let start = out.len() as u64;
    write_postings_list(&mut out, &refs);
    lists.push((String::new(), String::new(), start));

    let mut pairs: Vec<(String, String, Vec<u64>)> = Vec::new();
    for (prepared, reference) in series.iter().zip(&refs) {
        for (name, value) in &prepared.labels {
            match pairs.iter_mut().find(|(n, v, _)| n == name && v == value) {
                Some((_, _, refs)) => refs.push(*reference),
                None => pairs.push((name.clone(), value.clone(), vec![*reference])),
            }
        }
    }
    pairs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (name, value, refs) in pairs {
        let start = out.len() as u64;
        write_postings_list(&mut out, &refs);
        lists.push((name, value, start));
    }

    // Postings offset table: be32 len (count + entries), be32 count, entries, crc.
    let postings_table_off = out.len();
    let mut content = Vec::new();
    content.extend_from_slice(&(lists.len() as u32).to_be_bytes());
    for (name, value, offset) in &lists {
        uvarint(&mut content, 2);
        uvarint(&mut content, name.len() as u64);
        content.extend_from_slice(name.as_bytes());
        uvarint(&mut content, value.len() as u64);
        content.extend_from_slice(value.as_bytes());
        uvarint(&mut content, *offset);
    }
    out.extend_from_slice(&(content.len() as u32).to_be_bytes());
    out.extend_from_slice(&content);
    out.extend_from_slice(&crc32c::crc32c(&content).to_be_bytes());

    out.extend_from_slice(&build_toc(
        symbols_off as u64,
        series_off as u64,
        postings_off as u64,
        postings_off as u64,
        postings_table_off as u64,
    ));

    out
}

/// Table of contents: six big-endian offsets plus a CRC over them.
fn build_toc(
    symbols: u64,
    series: u64,
    label_indices: u64,
    postings: u64,
    postings_table: u64,
) -> Vec<u8> {
    let mut toc = Vec::with_capacity(52);
    toc.extend_from_slice(&symbols.to_be_bytes());
    toc.extend_from_slice(&series.to_be_bytes());
    toc.extend_from_slice(&label_indices.to_be_bytes());
    toc.extend_from_slice(&0u64.to_be_bytes());
    toc.extend_from_slice(&postings.to_be_bytes());
    toc.extend_from_slice(&postings_table.to_be_bytes());
    let crc = crc32c::crc32c(&toc);
    toc.extend_from_slice(&crc.to_be_bytes());
    toc
}

fn write_postings_list(out: &mut Vec<u8>, refs: &[u64]) {
    let mut body = Vec::new();
    body.extend_from_slice(&(refs.len() as u32).to_be_bytes());
    for reference in refs {
        body.extend_from_slice(&(*reference as u32).to_be_bytes());
    }
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32c::crc32c(&body).to_be_bytes());
}

fn build_tombstones(series: &[PreparedSeries], tombstones: &[(usize, i64, i64)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0x0130_BA30u32.to_be_bytes());
    out.push(1);
    let mut stones = Vec::new();
    for (index, min_time, max_time) in tombstones {
        // Series references are offset/16, which the index layout above fixes.
        let reference = series_reference(series, *index);
        uvarint(&mut stones, reference);
        uvarint(&mut stones, zigzag(*min_time));
        uvarint(&mut stones, zigzag(*max_time));
    }
    out.extend_from_slice(&stones);
    out.extend_from_slice(&crc32c::crc32c(&stones).to_be_bytes());
    out
}

/// Recomputes the series reference of a prepared series, matching `build_index`.
fn series_reference(series: &[PreparedSeries], index: usize) -> u64 {
    // The writer exposes this through the prepared layout: recompute offsets the
    // same way `build_index` does by replaying the section sizes.
    let offsets = series_offsets(series);
    offsets[index] / 16
}

fn series_offsets(series: &[PreparedSeries]) -> Vec<u64> {
    let mut symbols: Vec<String> = Vec::new();
    for prepared in series {
        for (name, value) in &prepared.labels {
            symbols.push(name.clone());
            symbols.push(value.clone());
        }
    }
    symbols.sort();
    symbols.dedup();

    let mut len = 5;
    let mut payload = 4usize;
    for symbol in &symbols {
        payload += uvarint_len(symbol.len() as u64) + symbol.len();
    }
    len += 4 + payload + 4;
    len = len.div_ceil(16) * 16;

    let mut offsets = Vec::with_capacity(series.len());
    for prepared in series {
        offsets.push(len as u64);
        let mut body = 0usize;
        body += uvarint_len(prepared.labels.len() as u64);
        for (name, value) in &prepared.labels {
            body += uvarint_len(symbol_index(&symbols, name) as u64);
            body += uvarint_len(symbol_index(&symbols, value) as u64);
        }
        body += uvarint_len(prepared.chunks.len() as u64);
        if let Some(((min_time, max_time, reference), rest)) = prepared.chunks.split_first() {
            body += uvarint_len(zigzag(*min_time));
            body += uvarint_len((max_time - min_time) as u64);
            body += uvarint_len(*reference);
            let mut previous_max = *max_time;
            let mut previous_ref = *reference as i64;
            for (min_time, max_time, reference) in rest {
                body += uvarint_len((min_time - previous_max) as u64);
                body += uvarint_len((max_time - min_time) as u64);
                body += uvarint_len(zigzag(*reference as i64 - previous_ref));
                previous_max = *max_time;
                previous_ref = *reference as i64;
            }
        }
        let record = uvarint_len(body as u64) + body + 4;
        len += record.div_ceil(16) * 16;
    }
    offsets
}

fn symbol_index(symbols: &[String], needle: &str) -> usize {
    symbols
        .binary_search_by(|probe| probe.as_str().cmp(needle))
        .expect("symbol present")
}

fn uvarint_len(mut value: u64) -> usize {
    let mut len = 1;
    while value >= 0x80 {
        value >>= 7;
        len += 1;
    }
    len
}

fn meta_json(spec: &BlockSpec, series: &[PreparedSeries]) -> String {
    let total_samples: u64 = spec.series.iter().map(|s| s.samples.len() as u64).sum();
    let total_chunks: u64 = series.iter().map(|s| s.chunks.len() as u64).sum();
    let parents = spec
        .parents
        .iter()
        .map(|(ulid, min, max)| {
            format!("{{\"ulid\":\"{ulid}\",\"minTime\":{min},\"maxTime\":{max}}}")
        })
        .collect::<Vec<_>>()
        .join(",");
    let sources = spec
        .sources
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"ulid\":\"{}\",\"minTime\":{},\"maxTime\":{},\
          \"stats\":{{\"numSamples\":{},\"numFloatSamples\":{},\"numHistogramSamples\":0,\
          \"numSeries\":{},\"numChunks\":{},\"numTombstones\":{}}},\
          \"compaction\":{{\"level\":{},\"sources\":[{}],\"parents\":[{}],\
          \"deletable\":false,\"failed\":false}},\"version\":1}}",
        spec.ulid,
        spec.min_time,
        spec.max_time,
        total_samples,
        total_samples,
        spec.series.len(),
        total_chunks,
        spec.tombstones.len(),
        spec.level,
        sources,
        parents
    )
}

/// Copies a block directory under a new ULID, rewriting `meta.json`.
///
/// The index and chunk files do not contain the ULID, so a copy is a byte-exact
/// duplicate of the data: exactly what two overlapping blocks with histograms and
/// tombstones need.
pub fn copy_block_with_ulid(source: &Path, root: &Path, ulid: &str) -> PathBuf {
    let dir = root.join(ulid);
    std::fs::create_dir_all(dir.join("chunks")).expect("create copy dirs");
    std::fs::copy(source.join("index"), dir.join("index")).expect("copy index");
    for entry in std::fs::read_dir(source.join("chunks")).expect("read chunks") {
        let entry = entry.expect("chunk entry");
        std::fs::copy(entry.path(), dir.join("chunks").join(entry.file_name()))
            .expect("copy chunk segment");
    }
    let tombstones = source.join("tombstones");
    if tombstones.is_file() {
        std::fs::copy(tombstones, dir.join("tombstones")).expect("copy tombstones");
    }
    let meta = std::fs::read_to_string(source.join("meta.json")).expect("read meta");
    let meta = meta
        .replace(
            &format!("\"ulid\": \"{}\"", read_ulid(source)),
            &format!("\"ulid\": \"{ulid}\""),
        )
        .replace(
            &format!("\"ulid\":\"{}\"", read_ulid(source)),
            &format!("\"ulid\":\"{ulid}\""),
        );
    std::fs::write(dir.join("meta.json"), meta).expect("write meta");
    dir
}

/// Reads the ULID out of a block's `meta.json` without a JSON dependency.
fn read_ulid(block: &Path) -> String {
    let meta = std::fs::read_to_string(block.join("meta.json")).expect("read meta");
    let start = meta.find("\"ulid\"").expect("ulid field") + 6;
    let rest = &meta[start..];
    let open = rest.find('"').expect("opening quote") + 1;
    let close = rest[open..].find('"').expect("closing quote") + open;
    rest[open..close].to_string()
}

/// Path of the Prometheus-written block copied from `tsdb-reader`'s test data.
pub fn prom_fixture_block() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/prom-block/01M70C8VV61N5H5VWXB17HQQ1S")
}
