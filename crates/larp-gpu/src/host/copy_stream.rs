//! Stream a single run directly when the input already proves its order and disjointness.

/// Destination and source identity, byte offsets, length and accounting class.
pub(super) type Info = (usize, usize, u64, u64, u64, usize);

pub(super) enum Runs {
    Direct(usize),
    Disjoint(Vec<Piece>),
    Indexed(Vec<Vec<usize>>),
}

pub(super) struct Piece {
    index: usize,
    skip: u64,
    len: u64,
}

// Each source is an immutable upload snapshot. Nothing consumes a destination
// until the entire batch has been sent. For each destination byte, emit just
// its last writer. This removes COPY_DEST barriers within this batch only.
// The general planner still handles invalid spans and excessive splitting.
fn disjoint(n: usize, info: &impl Fn(usize) -> Info) -> Option<Vec<Piece>> {
    thread_local! {
        static SORTED: std::cell::RefCell<Vec<(usize, u64, u64, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
        static ACTIVE: std::cell::RefCell<std::collections::BinaryHeap<(usize, u64)>> = std::cell::RefCell::new(std::collections::BinaryHeap::new());
    }
    SORTED.with(|sorted_cell| {
        ACTIVE.with(|active_cell| {
            let mut sorted = sorted_cell.borrow_mut();
            sorted.clear();
            sorted.reserve(n);
            for i in 0..n {
                let (dst, _, at, offset, len, _) = info(i);
                if len == 0 { return None; }
                offset.checked_add(len)?;
                sorted.push((dst, at, at.checked_add(len)?, i));
            }
            sorted.sort_unstable_by_key(|&(dst, at, _, _)| (dst, at));
            let mut out: Vec<Piece> = Vec::with_capacity(n);
            let mut active = active_cell.borrow_mut();
            active.clear();
            let mut cursor = 0;
            let mut push = |index: usize, at: u64, len: u64| -> Option<()> {
                let (dst, src, start, offset, _, class) = info(index);
                let skip = at - start;
                if let Some(last) = out.last_mut() {
                    let (d, s, a, o, _, c) = info(last.index);
                    if (d, s, c) == (dst, src, class)
                        && a + last.skip + last.len == at
                        && o + last.skip + last.len == offset + skip
                    {
                        last.len += len;
                        return Some(());
                    }
                }
                if out.len() >= n + n / 8 { return None; }
                out.push(Piece { index, skip, len });
                Some(())
            };
            while cursor < n {
                let (dst, mut at, end, index) = sorted[cursor];
                cursor += 1;
                // Most entries have no overlap. Keep them out of the active set.
                if cursor == n || sorted[cursor].0 != dst || sorted[cursor].1 >= end {
                    push(index, at, end - at)?;
                    continue;
                }
                active.push((index, end));
                loop {
                    while cursor < n && sorted[cursor].0 == dst && sorted[cursor].1 == at {
                        let (_, _, stop, i) = sorted[cursor];
                        active.push((i, stop));
                        cursor += 1;
                    }
                    while active.peek().is_some_and(|&(_, stop)| stop <= at) {
                        active.pop();
                    }
                    let Some(&(writer, mut stop)) = active.peek() else { break };
                    if cursor < n && sorted[cursor].0 == dst {
                        stop = stop.min(sorted[cursor].1);
                    }
                    push(writer, at, stop - at)?;
                    at = stop;
                }
            }
            Some(out)
        })
    })
}

// If already in emission order and disjoint, the input itself is the sole run.
// The destination offset must still increase across source changes.
fn linear(n: usize, info: &impl Fn(usize) -> Info) -> bool {
    let mut prev = None;
    for i in 0..n {
        let (dst, src, at, _, len, _) = info(i);
        let Some(end) = at.checked_add(len) else {
            return false;
        };
        if len == 0 || prev.is_some_and(|(d, s, e)| dst < d || (dst == d && (src < s || at < e))) {
            return false;
        }
        prev = Some((dst, src, end));
    }
    n != 0
}

pub(super) fn prepare(
    n: usize,
    info: impl Fn(usize) -> Info,
    compact: bool,
    fallback: impl FnOnce() -> Vec<Vec<usize>>,
) -> Runs {
    if linear(n, &info) {
        Runs::Direct(n)
    } else if compact && n >= 2 && let Some(pieces) = disjoint(n, &info) {
        Runs::Disjoint(pieces)
    } else {
        Runs::Indexed(fallback())
    }
}

impl Runs {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Direct(_) | Self::Disjoint(_) => 1,
            Self::Indexed(r) => r.len(),
        }
    }
    pub(super) fn emit(
        &mut self,
        k: usize,
        info: impl Fn(usize) -> Info,
        batch: bool,
        mut copy: impl FnMut(usize, u64, u64),
    ) {
        match self {
            Self::Direct(n) => send(0..*n, info, batch, |i, len| copy(i, 0, len)),
            Self::Indexed(r) => emit(&mut r[k], info, batch, |i, len| copy(i, 0, len)),
            Self::Disjoint(v) => {
                for piece in v {
                    copy(piece.index, piece.skip, piece.len);
                }
            }
        }
    }
}

fn emit(
    run: &mut [usize],
    info: impl Fn(usize) -> Info,
    batch: bool,
    copy: impl FnMut(usize, u64),
) {
    if batch && run.len() > 2 {
        run.sort_unstable_by_key(|&i| {
            let c = info(i);
            (c.0, c.1, c.2)
        });
    }
    send(run.iter().copied(), info, batch, copy);
}

// Fold adjacent source and destination spans only within the same barrier
// interval and accounting class. Never read the next descriptor twice.
pub(super) fn send(
    indices: impl Iterator<Item = usize>,
    info: impl Fn(usize) -> Info,
    batch: bool,
    mut copy: impl FnMut(usize, u64),
) {
    if !batch {
        for i in indices {
            copy(i, info(i).4)
        }
        return;
    }
    let mut it = indices;
    let Some(mut first) = it.next() else { return };
    let mut current = info(first);
    for i in it {
        let next = info(i);
        let (dst, src, at, off, len, class) = current;
        if (dst, src, class) == (next.0, next.1, next.5)
            && at.checked_add(len) == Some(next.2)
            && off.checked_add(len) == Some(next.3)
            && let Some(total) = len.checked_add(next.4)
        {
            current.4 = total;
        } else {
            copy(first, len);
            first = i;
            current = next;
        }
    }
    copy(first, current.4);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_writers_match_serial_uploads_byte_for_byte() {
        let mut seed = 173u64;
        let mut accepted = 0;
        for trial in 0..1000 {
            let mut input = Vec::new();
            let mut expected = [[None; 512]; 3];
            for i in 0..(32 + trial % 113) {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let dst = (seed >> 48) as usize % 3;
                let src = (seed >> 32) as usize % 5;
                let start = (seed >> 15) as usize % 448;
                let len = 1 + seed as usize % 64;
                let offset = i * 64;
                input.push((dst, src, start as u64, offset as u64, len as u64, i % 4));
                for j in 0..len {
                    expected[dst][start + j] = Some((src, offset + j));
                }
            }
            let mut actual = [[None; 512]; 3];
            let Some(pieces) = disjoint(input.len(), &|i| input[i]) else { continue };
            accepted += 1;
            for piece in pieces {
                let (dst, src, at, off, _, _) = input[piece.index];
                for j in piece.skip..piece.skip + piece.len {
                    let cell = &mut actual[dst][(at + j) as usize];
                    assert!(cell.is_none());
                    *cell = Some((src, (off + j) as usize));
                }
            }
            assert_eq!(actual, expected);
        }
        assert!(accepted > 800);
    }

    #[test]
    fn small_overwrites_fit_one_copy_run_and_keep_source_offsets() {
        let writes = [(1, 2, 0, 40, 16, 0), (1, 3, 8, 24, 16, 0)];
        let info = |i: usize| writes[i];
        let mut plan = prepare(2, info, true, || panic!("unexpected fallback"));
        assert_eq!(plan.len(), 1);
        let mut got = Vec::new();
        plan.emit(0, info, true, |i, skip, len| got.push((i, skip, len)));
        assert_eq!(got, [(0, 0, 8), (1, 0, 16)]);
    }

    #[test]
    fn fragmented_or_invalid_batch_uses_original_planner() {
        let mut v = vec![(1, 2, 0, 0, 1024, 0)];
        for i in 1..32 {
            v.push((1, 3, i * 16, 0, 4, 1));
        }
        assert!(matches!(prepare(v.len(), |i| v[i], true, Vec::new), Runs::Indexed(_)));
        for bad in [(1, 2, u64::MAX, 0, 2, 0), (1, 2, 0, u64::MAX, 2, 0), (1, 2, 0, 0, 0, 0)] {
            assert!(disjoint(32, &|_| bad).is_none());
        }
    }
    fn sequence(v: &[Info], fast: bool, batch: bool) -> Vec<Vec<(usize, u64)>> {
        let fallback = || super::super::copy_runs_core(v.len(), |i| (v[i].0, v[i].2, v[i].4));
        let mut p = if fast {
            prepare(v.len(), |i| v[i], false, fallback)
        } else {
            Runs::Indexed(fallback())
        };
        (0..p.len())
            .map(|k| {
                let mut ops = vec![];
                p.emit(k, |i| v[i], batch, |i, _, n| ops.push((i, n)));
                ops
            })
            .collect()
    }

    #[test]
    fn direct_only_for_disjoint_writes_in_emission_order() {
        let mut v = vec![
            (1, 1, 0, 0, 4, 0),
            (1, 1, 4, 4, 4, 0),
            (1, 1, 8, 8, 4, 1),
            (2, 1, 0, 0, 4, 0),
        ];
        assert!(linear(v.len(), &|i| v[i]));
        assert_eq!(sequence(&v, true, true), [vec![(0, 8), (2, 4), (3, 4)]]);
        assert_eq!(sequence(&v, true, false), sequence(&v, false, false));
        for bad in [
            (1, 1, 3, 4, 4, 0),
            (1, 0, 4, 4, 4, 0),
            (0, 1, 4, 4, 4, 0),
            (1, 1, 4, 4, 0, 0),
            (1, 1, u64::MAX, 4, 4, 0),
        ] {
            v[1] = bad;
            assert!(!linear(v.len(), &|i| v[i]));
        }
        assert_eq!(prepare(0, |_| unreachable!(), false, Vec::new).len(), 0);
    }

    #[test]
    fn direct_and_indexed_emission_agree() {
        let mut seed = 391u64;
        for trial in 0..1200 {
            let mut v = vec![];
            for i in 0..trial % 97 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let d = (seed >> 60) as usize % 3;
                let pos = match trial % 4 {
                    0 => i * 8,
                    1 => ((seed >> 30) % 4) * 7,
                    2 => 0,
                    _ => (seed >> 31) % 48,
                };
                let len = if trial % 4 == 3 { 1 + seed % 20 } else { 7 };
                v.push((d, 2, pos, i * 32, len, i as usize % 2));
            }
            for batch in [false, true] {
                assert_eq!(sequence(&v, true, batch), sequence(&v, false, batch));
            }
        }
    }

    #[test]
    fn direct_emission_preserves_order_and_source_gaps() {
        let mut v = Vec::new();
        for i in 0..512u64 {
            v.push((
                (i / 128) as usize,
                (i / 32) as usize,
                i * 4,
                i * 4 + i / 7,
                4,
                (i / 9) as usize % 2,
            ));
        }
        assert!(linear(v.len(), &|i| v[i]));
        for batch in [false, true] {
            assert_eq!(sequence(&v, true, batch), sequence(&v, false, batch));
        }
        // A source change does not allow overlap in the same destination.
        v[32].2 = v[31].2;
        assert!(!linear(v.len(), &|i| v[i]));
    }
}
