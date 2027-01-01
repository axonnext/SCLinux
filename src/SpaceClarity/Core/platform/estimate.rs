//! How small data would get with the three ways in which Btrfs compresses
//! files. Linux only tells afterwards what came of it. This follows the
//! published formats and counts the bits, without writing any.

/// Btrfs compresses a file in pieces of this size, each on its own.
pub(crate) const PIECE: usize = 128 << 10;
/// It gives out a drive in units of this size.
const UNIT: usize = 4 << 10;

const NOWHERE: u32 = u32::MAX;
const HASH_BITS: u32 = 15;

/// Finds earlier places with the same bytes as the current one.
struct Finder<'a> {
    data: &'a [u8],
    heads: Vec<u32>,
    before: Vec<u32>,
    /// How many places are looked at.
    depth: usize,
    /// How many bytes have to be the same for a place to be found.
    least: usize,
}

impl<'a> Finder<'a> {
    fn new(data: &'a [u8], depth: usize, least: usize) -> Self {
        Self {
            data,
            heads: vec![NOWHERE; 1 << HASH_BITS],
            before: vec![NOWHERE; data.len()],
            depth,
            least,
        }
    }

    fn slot(&self, at: usize) -> Option<usize> {
        let bytes = self.data.get(at..at + self.least)?;
        let value = bytes
            .iter()
            .fold(0u64, |value, &byte| value << 8 | u64::from(byte));
        Some((value.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - HASH_BITS)) as usize)
    }

    /// Remember this place. Every place has to be added, one after the other.
    fn add(&mut self, at: usize) {
        if let Some(slot) = self.slot(at) {
            self.before[at] = std::mem::replace(&mut self.heads[slot], at as u32);
        }
    }

    /// How many bytes are the same as those `distance` before them.
    fn same(&self, at: usize, distance: usize, most: usize) -> usize {
        if distance == 0 || distance > at {
            return 0;
        }
        let most = most.min(self.data.len() - at);
        let (here, there) = (&self.data[at..at + most], &self.data[at - distance..]);
        let mut length = 0;
        for (a, b) in here.as_chunks().0.iter().zip(there.as_chunks().0) {
            let differ = u64::from_le_bytes(*a) ^ u64::from_le_bytes(*b);
            if differ != 0 {
                return length + differ.trailing_zeros() as usize / 8;
            }
            length += 8;
        }
        let rest = here[length..].iter().zip(&there[length..]);
        length + rest.take_while(|(a, b)| a == b).count()
    }

    /// The longest match, and how far back it is. A nearer one wins.
    fn longest(&self, at: usize, most: usize, reach: usize) -> (usize, usize) {
        let mut best = (0, 0);
        let Some(slot) = self.slot(at) else {
            return best;
        };
        let mut place = self.heads[slot];
        for _ in 0..self.depth {
            if place == NOWHERE || at - place as usize > reach {
                break;
            }
            let there = place as usize;
            // A longer match has to go on where the best one ended.
            if self.data.get(there + best.0) == self.data.get(at + best.0) {
                let distance = at - there;
                let length = self.same(at, distance, most);
                if length > best.0 {
                    best = (length, distance);
                    if length >= most {
                        break;
                    }
                }
            }
            place = self.before[there];
        }
        best
    }
}

/// The code lengths of a Huffman code for symbols that occur this often.
fn code_lengths(counts: &[u32], longest: u8) -> Vec<u8> {
    use std::{cmp::Reverse, collections::BinaryHeap};
    let mut lengths = vec![0u8; counts.len()];
    let mut heap: BinaryHeap<_> = counts
        .iter()
        .enumerate()
        .filter(|&(_, &count)| count > 0)
        .map(|(symbol, &count)| Reverse((count, symbol)))
        .collect();
    if heap.len() < 2 {
        if let Some(Reverse((_, symbol))) = heap.pop() {
            lengths[symbol] = 1;
        }
        return lengths;
    }
    // The symbols come first, then the knots that join two others.
    let mut parents = vec![0usize; counts.len()];
    while let (Some(Reverse((a, one))), Some(Reverse((b, two)))) = (heap.pop(), heap.pop()) {
        let knot = parents.len();
        parents.push(knot);
        (parents[one], parents[two]) = (knot, knot);
        if heap.is_empty() {
            break;
        }
        heap.push(Reverse((a + b, knot)));
    }
    // A knot always comes after the two that it joins.
    let mut depths = vec![0u8; parents.len()];
    for knot in (counts.len()..parents.len() - 1).rev() {
        depths[knot] = depths[parents[knot]].saturating_add(1);
    }
    for (symbol, &count) in counts.iter().enumerate() {
        if count > 0 {
            lengths[symbol] = depths[parents[symbol]].saturating_add(1).min(longest);
        }
    }
    lengths
}

fn code_bits(counts: &[u32], lengths: &[u8]) -> usize {
    counts
        .iter()
        .zip(lengths)
        .map(|(&count, &length)| count as usize * usize::from(length))
        .sum()
}

/// The bits that a code takes which can also use parts of a bit.
fn entropy_bits(counts: &[u32]) -> usize {
    let total: u32 = counts.iter().sum();
    let bits = |&count: &u32| f64::from(count) * (f64::from(total) / f64::from(count)).log2();
    let used = counts.iter().filter(|&&count| count > 0);
    used.map(bits).sum::<f64>().ceil() as usize
}

/// Where a number belongs, and the number of bits that tell it exactly. The
/// first ones have a place of their own. After that, there are two places for
/// each power of two if `halves` is set.
fn position(number: usize, own: usize, halves: bool) -> (usize, usize) {
    if number < own {
        return (number, 0);
    }
    let top = number.ilog2() as usize;
    if halves {
        (2 * top + (number >> (top - 1) & 1), top - 1)
    } else {
        (own + top, top)
    }
}

/// What a way of compressing finds in the data: bytes that are stored as they
/// are, and places with the same bytes as before.
struct Parsed {
    /// How often each byte is stored as it is.
    literals: [u32; 256],
    /// For each match, the bytes stored in front of it, its length and its
    /// distance.
    matches: Vec<(usize, usize, usize)>,
    /// What is stored after the last match.
    rest: usize,
}

struct Search {
    depth: usize,
    /// The shortest match.
    least: usize,
    longest: usize,
    reach: usize,
    /// Whether to look for a better match one byte later.
    patient: bool,
    /// Whether a distance that was just used is looked at first.
    again: bool,
}

fn parse(data: &[u8], search: &Search) -> Parsed {
    let mut finder = Finder::new(data, search.depth, search.least);
    let mut parsed = Parsed {
        literals: [0; 256],
        matches: Vec::new(),
        rest: 0,
    };
    let mut last = 0;
    let look = |finder: &Finder, last: usize, at: usize| {
        if search.again {
            let length = finder.same(at, last, search.longest);
            if length >= search.least {
                return (length + 1, length, last);
            }
        }
        let (length, distance) = finder.longest(at, search.longest, search.reach);
        (length, length, distance)
    };
    let (mut at, mut stored) = (0, 0);
    while at < data.len() {
        let found = look(&finder, last, at);
        finder.add(at);
        let (mut worth, mut length, mut distance) = found;
        if search.patient && length >= search.least && at + 1 < data.len() {
            let next = look(&finder, last, at + 1);
            if next.0 > worth + 1 {
                parsed.literals[usize::from(data[at])] += 1;
                stored += 1;
                at += 1;
                finder.add(at);
                (worth, length, distance) = next;
            }
        }
        let _ = worth;
        if length < search.least {
            parsed.literals[usize::from(data[at])] += 1;
            stored += 1;
            at += 1;
            continue;
        }
        for place in at + 1..at + length {
            finder.add(place);
        }
        parsed.matches.push((stored, length, distance));
        (stored, last) = (0, distance);
        at += length;
    }
    parsed.rest = stored;
    parsed
}

/// The size of a piece after ZSTD.
fn zstd_piece(data: &[u8]) -> usize {
    let parsed = parse(
        data,
        &Search {
            depth: 4,
            least: 5,
            longest: 1 << 16,
            reach: PIECE,
            patient: false,
            again: true,
        },
    );
    let literals: u32 = parsed.literals.iter().sum();
    let lengths = code_lengths(&parsed.literals, 11);
    let used = lengths.iter().filter(|&&length| length > 0).count();
    // The code itself is stored too, in about five bits for each byte in it.
    let coded = code_bits(&parsed.literals, &lengths).div_ceil(8) + used * 5 / 8 + 8;
    let mut bytes = coded.min(literals as usize) + 5;
    let (mut runs, mut sizes, mut distances) = ([0u32; 64], [0u32; 64], [0u32; 64]);
    let (mut bits, mut last) = (0, 0);
    for &(stored, length, distance) in &parsed.matches {
        let (run, more) = position(stored, 16, true);
        runs[run.min(63)] += 1;
        bits += more;
        let (size, more) = position(length - 3, 32, true);
        sizes[size.min(63)] += 1;
        bits += more;
        let (place, more) = if distance == last {
            (0, 0)
        } else {
            position(distance + 3, 1, false)
        };
        distances[place.min(63)] += 1;
        bits += more;
        last = distance;
    }
    for counts in [&runs, &sizes, &distances] {
        let used = counts.iter().filter(|&&count| count > 0).count();
        bits += entropy_bits(counts)
            + if parsed.matches.is_empty() {
                0
            } else {
                5 * used
            };
    }
    bytes += bits.div_ceil(8);
    bytes + 18
}

/// The size of a piece after ZLIB.
fn zlib_piece(data: &[u8]) -> usize {
    /// Symbols that share a code.
    const BLOCK: usize = 16_383;
    let parsed = parse(
        data,
        &Search {
            depth: 6,
            least: 3,
            longest: 258,
            reach: 32 << 10,
            patient: false,
            again: false,
        },
    );
    let mut symbols = [0u32; 286];
    symbols[..256].copy_from_slice(&parsed.literals);
    let mut distances = [0u32; 30];
    let mut bits = 0;
    for &(_, length, distance) in &parsed.matches {
        // Four places for each power of two.
        let (place, more) = match length - 3 {
            short @ 0..=7 => (short, 0),
            long => {
                let top = long.ilog2() as usize;
                (4 * (top - 1) + (long >> (top - 2) & 3), top - 2)
            }
        };
        symbols[(257 + place).min(285)] += 1;
        bits += more;
        let (place, more) = position(distance - 1, 4, true);
        distances[place.min(29)] += 1;
        bits += more;
    }
    let count = symbols.iter().sum::<u32>() as usize;
    let blocks = count.div_ceil(BLOCK).max(1);
    for counts in [&symbols[..], &distances] {
        let lengths = code_lengths(counts, 15);
        let used = lengths.iter().filter(|&&length| length > 0).count();
        // A code is stored in about three and a half bits for each symbol.
        bits += code_bits(counts, &lengths) + blocks * used * 7 / 2;
    }
    bits.div_ceil(8) + blocks * 9 + 6
}

/// The size of a piece after LZO. Btrfs does that for each unit by itself.
fn lzo_piece(data: &[u8]) -> usize {
    let unit = |data: &[u8]| {
        let parsed = parse(
            data,
            &Search {
                depth: 1,
                least: 4,
                longest: 1 << 16,
                reach: 48 << 10,
                patient: false,
                again: false,
            },
        );
        let run = |stored: usize| match stored {
            // Up to three bytes are counted in the match before them.
            0..=3 => stored,
            4..=18 => stored + 1,
            _ => stored + 2 + (stored - 18) / 255,
        };
        let size = |&(stored, length, distance): &(usize, usize, usize)| {
            let own = match (length, distance) {
                (..=8, ..=2048) => 2,
                (..=33, ..=16_384) | (..=9, _) => 3,
                _ => 4 + length / 255,
            };
            run(stored) + own
        };
        // Its size comes first, and a mark says that it is over.
        parsed.matches.iter().map(size).sum::<usize>() + run(parsed.rest) + 4 + 3
    };
    4 + data.chunks(UNIT).map(unit).sum::<usize>()
}

/// How much of the drive this data takes up with one of these ways. A piece is
/// only stored that way if that saves at least one unit.
fn stored(data: &[u8], size: impl Fn(&[u8]) -> usize) -> usize {
    data.chunks(PIECE)
        .map(|piece| {
            let plain = piece.len().next_multiple_of(UNIT);
            let packed = size(piece).next_multiple_of(UNIT);
            if packed + UNIT <= plain {
                packed
            } else {
                plain
            }
        })
        .sum()
}

pub(crate) fn zstd(data: &[u8]) -> usize {
    stored(data, zstd_piece)
}

pub(crate) fn zlib(data: &[u8]) -> usize {
    stored(data, zlib_piece)
}

pub(crate) fn lzo(data: &[u8]) -> usize {
    stored(data, lzo_piece)
}

#[allow(dead_code)]
pub(crate) fn raw(piece: &[u8]) -> (usize, usize, usize) {
    (zstd_piece(piece), zlib_piece(piece), lzo_piece(piece))
}
