/// Ranges closer than this are one: each range is asked about and refreshed
/// on its own, which costs more than a short hole does.
pub(super) const GAP: usize = 64 << 10;

/// Title-address ranges requested from one shadow, in address order. Keep the
/// common contiguous case inline. A hole of [`GAP`] or more between two
/// belongs to neither and need not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RefreshRanges {
    One((usize, usize)),
    Sparse(Vec<(usize, usize)>),
}

impl Default for RefreshRanges {
    fn default() -> Self {
        Self::One((0, 0))
    }
}

impl RefreshRanges {
    pub(super) fn spans(&self) -> &[(usize, usize)] {
        match self {
            Self::One(r) if r.0 < r.1 => std::slice::from_ref(r),
            Self::One(_) => &[],
            Self::Sparse(ranges) => ranges,
        }
    }

    /// The range that holds all of `[from, to)`.
    pub(super) fn covering(&self, from: usize, to: usize) -> Option<(usize, usize)> {
        let spans = self.spans();
        let i = spans.partition_point(|r| r.0 <= from);
        spans[..i].last().copied().filter(|r| to <= r.1)
    }

    /// Bytes in all.
    pub(super) fn bytes(&self) -> usize {
        self.spans().iter().map(|r| r.1 - r.0).sum()
    }

    /// Keep only ranges that still need work. Returns whether any remain.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(usize, usize) -> bool) -> bool {
        match self {
            Self::One((from, to)) => {
                if *from < *to && keep(*from, *to) {
                    return true;
                }
                *self = Self::default();
                false
            }
            Self::Sparse(ranges) => {
                ranges.retain(|&(from, to)| keep(from, to));
                if let [r] = ranges[..] {
                    *self = Self::One(r);
                    return true;
                }
                !ranges.is_empty()
            }
        }
    }

    pub(super) fn add(&mut self, from: usize, to: usize) {
        if from >= to {
            return;
        }
        match self {
            Self::One(r) => {
                if r.0 == r.1 {
                    *r = (from, to);
                } else if from.saturating_sub(r.1) >= GAP {
                    *self = Self::Sparse(vec![*r, (from, to)]);
                } else if r.0.saturating_sub(to) >= GAP {
                    *self = Self::Sparse(vec![(from, to), *r]);
                } else {
                    *r = (r.0.min(from), r.1.max(to));
                }
            }
            Self::Sparse(ranges) => {
                let i = ranges.partition_point(|r| from.saturating_sub(r.1) >= GAP);
                let count = ranges[i..].partition_point(|r| r.0.saturating_sub(to) < GAP);
                if count == 0 {
                    ranges.insert(i, (from, to));
                } else {
                    let end = to.max(ranges[i + count - 1].1);
                    ranges[i] = (from.min(ranges[i].0), end);
                    if count > 1 {
                        ranges.drain(i + 1..i + count);
                        if ranges.len() == 1 {
                            *self = Self::One(ranges[0]);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RefreshRanges;

    #[test]
    fn sparse_ranges_join_bridges_but_preserve_a_block_sized_hole() {
        let block = super::GAP;
        let mut ranges = RefreshRanges::default();
        ranges.add(8 * block, 8 * block + 1);
        ranges.add(4 * block, 4 * block + 1);
        ranges.add(0, 1);
        ranges.add(0, 0);
        ranges.add(1, 3 * block);
        assert_eq!(ranges.spans(), &[(0, 3 * block), (4 * block, 4 * block + 1), (8 * block, 8 * block + 1)]);
        ranges.add(3 * block + 1, 8 * block);
        assert_eq!(ranges, RefreshRanges::One((0, 8 * block + 1)));
        ranges.add(usize::MAX - 3, usize::MAX);
        assert_eq!(ranges.covering(8 * block, usize::MAX), None);
        assert_eq!(ranges.covering(9, 12), Some((0, 8 * block + 1)));
        assert!(ranges.retain(|from, _| from != 0));
        assert_eq!(ranges, RefreshRanges::One((usize::MAX - 3, usize::MAX)));
    }
}
