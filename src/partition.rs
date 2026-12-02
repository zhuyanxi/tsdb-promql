//! Splitting a scan into partitions without splitting a series.
//!
//! DataFusion asks a plan for a fixed number of partitions and runs them
//! independently. PromQL makes one demand on that split: **all samples of one
//! series must reach the same partition**. If a series were split, `rate()` and
//! the aggregations would each see half of it, and the result would be neither
//! the single-partition result nor an error — just wrong.
//!
//! Both strategies below assign whole series, so that property holds by
//! construction. What differs is what they cost:
//!
//! * [`PartitionStrategy::RoundRobin`] needs no series count and keeps the
//!   partitions balanced to within one series, but each partition has to walk
//!   the whole metadata stream and keep its own share.
//! * [`PartitionStrategy::Contiguous`] gives each partition one contiguous
//!   slice, which is what a merge-based reader likes best, at the price of
//!   knowing the total number of series up front.
//!
//! Assignment is a pure function of `(index, partitions, total)`, so a
//! partition can decide whether it owns a series without talking to any other.

/// How series are distributed over partitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PartitionStrategy {
    /// Series `i` belongs to partition `i % partitions`.
    #[default]
    RoundRobin,
    /// Series are cut into `partitions` contiguous slices.
    Contiguous,
}

/// A partition count plus the rule used to fill it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionScheme {
    partitions: usize,
    strategy: PartitionStrategy,
}

impl Default for PartitionScheme {
    fn default() -> Self {
        Self::new(1)
    }
}

impl PartitionScheme {
    /// A round-robin scheme with at least one partition.
    ///
    /// A request for zero partitions is clamped to one: the alternative is an
    /// execution plan that produces no batches at all, which looks exactly like
    /// "no data".
    pub fn new(partitions: usize) -> Self {
        Self {
            partitions: partitions.max(1),
            strategy: PartitionStrategy::RoundRobin,
        }
    }

    /// The same count with the contiguous strategy.
    pub fn contiguous(partitions: usize) -> Self {
        Self {
            partitions: partitions.max(1),
            strategy: PartitionStrategy::Contiguous,
        }
    }

    /// Number of partitions, always at least one.
    pub fn partitions(&self) -> usize {
        self.partitions
    }

    /// The strategy in use.
    pub fn strategy(&self) -> PartitionStrategy {
        self.strategy
    }

    /// True when a partition owns no series, which makes it emit no batch.
    pub fn is_empty_partition(&self, partition: usize, total_series: usize) -> bool {
        partition >= self.partitions || total_series == 0 || self.range(partition, total_series).is_empty()
    }

    /// The half-open index range `[start, end)` partition `partition` owns.
    ///
    /// For `Contiguous` this is the authoritative answer. For `RoundRobin` the
    /// range is not contiguous, so the range covers every index a partition
    /// could own and [`Self::owns`] has to be consulted per series.
    pub fn range(&self, partition: usize, total_series: usize) -> std::ops::Range<usize> {
        if partition >= self.partitions || total_series == 0 {
            return 0..0;
        }
        match self.strategy {
            PartitionStrategy::RoundRobin => 0..total_series,
            PartitionStrategy::Contiguous => {
                let base = total_series / self.partitions;
                let extra = total_series % self.partitions;
                // The first `extra` partitions take one series more, so the
                // sizes differ by at most one and the whole range is covered.
                let start = partition * base + partition.min(extra);
                let len = base + usize::from(partition < extra);
                start..start + len
            }
        }
    }

    /// True when `partition` owns the series at `index`.
    ///
    /// `total` is only consulted by [`PartitionStrategy::Contiguous`], which
    /// cannot place an index without knowing how many series there are;
    /// round-robin ignores it, so a streaming reader can pass `usize::MAX`.
    pub fn owns(&self, partition: usize, index: usize, total: usize) -> bool {
        if partition >= self.partitions || total == 0 {
            return false;
        }
        match self.strategy {
            PartitionStrategy::RoundRobin => index % self.partitions == partition,
            PartitionStrategy::Contiguous => self.range(partition, total).contains(&index),
        }
    }

    /// The partition that owns the series at `index`, if any.
    pub fn partition_of(&self, index: usize, total: usize) -> Option<usize> {
        (0..self.partitions).find(|partition| self.owns(*partition, index, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_partitions_is_clamped_to_one() {
        let scheme = PartitionScheme::new(0);
        assert_eq!(scheme.partitions(), 1);
        assert!(scheme.owns(0, 7, 10));
    }

    #[test]
    fn round_robin_assigns_every_series_exactly_once() {
        let scheme = PartitionScheme::new(4);
        let mut owners = vec![0usize; 4];
        for index in 0..10 {
            owners[scheme.partition_of(index, 10).unwrap()] += 1;
        }
        assert_eq!(owners.iter().sum::<usize>(), 10);
        assert_eq!(owners, vec![3, 3, 2, 2]);
    }

    #[test]
    fn contiguous_slices_cover_every_series_exactly_once() {
        for total in [0usize, 1, 2, 7, 8, 9, 100] {
            for partitions in 1..=5 {
                let scheme = PartitionScheme::contiguous(partitions);
                let mut seen = vec![0usize; total];
                for partition in 0..partitions {
                    for index in scheme.range(partition, total) {
                        seen[index] += 1;
                    }
                }
                assert!(
                    seen.iter().all(|count| *count == 1),
                    "total {total}, partitions {partitions}: {seen:?}"
                );
            }
        }
    }

    #[test]
    fn contiguous_slices_differ_in_size_by_at_most_one() {
        let scheme = PartitionScheme::contiguous(3);
        let sizes: Vec<usize> = (0..3).map(|p| scheme.range(p, 10).len()).collect();
        assert_eq!(sizes, vec![4, 3, 3]);
        assert!(sizes.iter().max().unwrap() - sizes.iter().min().unwrap() <= 1);
    }

    #[test]
    fn a_series_is_never_split_across_partitions() {
        for scheme in [PartitionScheme::new(3), PartitionScheme::contiguous(3)] {
            for index in 0..20 {
                let owners: Vec<usize> = (0..3)
                    .filter(|partition| scheme.owns(*partition, index, 20))
                    .collect();
                assert_eq!(owners.len(), 1, "index {index} owned by {owners:?}");
            }
        }
    }

    #[test]
    fn out_of_range_partitions_own_nothing() {
        let scheme = PartitionScheme::new(2);
        assert!(!scheme.owns(2, 0, 10));
        assert!(scheme.range(5, 10).is_empty());
        assert!(scheme.is_empty_partition(2, 10));
        assert!(scheme.is_empty_partition(0, 0));
        assert_eq!(scheme.partition_of(0, 0), None);
    }
}
