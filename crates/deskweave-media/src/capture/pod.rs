// SPDX-License-Identifier: GPL-3.0-only

//! The descriptions that PipeWire and a program exchange, "pods": only those that a stream of pictures needs. A pod is its
//! length in bytes, its kind, and its content, filled up to 8 bytes. All that we need is made of numbers with 4 bytes.

const ID: u32 = 3;
const INT: u32 = 4;
pub const RECTANGLE: u32 = 10;
pub const FRACTION: u32 = 11;
const OBJECT: u32 = 15;
const CHOICE: u32 = 19;

/// Which one of several.
#[derive(Clone, Copy)]
pub enum Choice {
    /// The best one, the least, the most.
    Range = 1,
    /// The best one, and then all.
    Enum = 3,
    Flags = 4,
}

fn pod(kind: u32, content: &[u32]) -> Vec<u32> {
    let mut words = vec![content.len() as u32 * 4, kind];
    words.extend(content);
    words.resize(words.len().next_multiple_of(2), 0);
    words
}

pub fn id(number: u32) -> Vec<u32> {
    pod(ID, &[number])
}

/// `length` is that of one value, in words.
fn choice(how: Choice, kind: u32, length: u32, values: &[u32]) -> Vec<u32> {
    pod(
        CHOICE,
        &[&[how as u32, 0, length * 4, kind], values].concat(),
    )
}

pub fn ids(values: &[u32]) -> Vec<u32> {
    choice(Choice::Enum, ID, 1, values)
}

pub fn ints(how: Choice, values: &[u32]) -> Vec<u32> {
    choice(how, INT, 1, values)
}

/// A range of [`RECTANGLE`]s or [`FRACTION`]s.
pub fn pairs(kind: u32, values: &[[u32; 2]; 3]) -> Vec<u32> {
    choice(Choice::Range, kind, 2, values.as_flattened())
}

/// PipeWire wants it at an address that 8 divides.
pub fn object(kind: u32, id: u32, properties: &[(u32, Vec<u32>)]) -> Vec<u64> {
    let mut content = vec![kind, id];
    for (key, value) in properties {
        content.extend([*key, 0]);
        content.extend(value);
    }
    let words = pod(OBJECT, &content);
    let eight = |two: &[u32; 2]| {
        let [a, b] = two.map(u32::to_ne_bytes);
        u64::from_ne_bytes([a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]])
    };
    words.as_chunks().0.iter().map(eight).collect()
}

/// The value of this property of an object. Of a choice, the first one.
pub fn find(object: &[u32], wanted: u32) -> Option<&[u32]> {
    let [length, OBJECT, _, _, ..] = *object else {
        return None;
    };
    let mut rest = object.get(4..2 + length as usize / 4)?;
    while let [key, _, length, kind, after @ ..] = rest {
        let length = length.div_ceil(4) as usize;
        let value = after.get(..length)?;
        if *key == wanted {
            return match (*kind, value) {
                (CHOICE, [_, _, length, _, values @ ..]) => values.get(..*length as usize / 4),
                _ => Some(value),
            };
        }
        rest = after.get(length.next_multiple_of(2)..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(object: &[u64]) -> Vec<u32> {
        let two = |both: &u64| {
            let b = both.to_ne_bytes();
            let word = |at: usize| u32::from_ne_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
            [word(0), word(4)]
        };
        object.iter().flat_map(two).collect()
    }

    fn some() -> Vec<u32> {
        words(&object(
            0x40003,
            4,
            &[
                (1, id(2)),
                (7, ints(Choice::Range, &[3, 2, 4])),
                (9, pairs(RECTANGLE, &[[1920, 1080], [1, 1], [8192, 8192]])),
            ],
        ))
    }

    #[test]
    fn an_object_lies_there_as_pipewire_reads_it() {
        let wanted = [
            &[120, 15, 0x40003, 4][..],
            &[1, 0, 4, 3, 2, 0],
            &[7, 0, 28, 19, 1, 0, 4, 4, 3, 2, 4, 0],
            &[9, 0, 40, 19, 1, 0, 8, 10, 1920, 1080, 1, 1, 8192, 8192],
        ];
        let mut wanted = wanted.concat();
        wanted[0] = (wanted.len() as u32 - 2) * 4;
        assert_eq!(some(), wanted);
    }

    #[test]
    fn a_property_is_found_and_nonsense_is_not_read() {
        let some = some();
        assert_eq!(find(&some, 1), Some(&[2][..]));
        assert_eq!(find(&some, 7), Some(&[3][..]));
        assert_eq!(find(&some, 9), Some(&[1920, 1080][..]));
        assert_eq!(find(&some, 8), None);
        // Whatever is in it, nothing is read outside of it.
        for end in 0..some.len() {
            find(&some[..end], 9);
            for wrong in [0, 1, 3, u32::MAX] {
                let mut other = some.clone();
                other[end] = wrong;
                find(&other, 9);
                find(&other, 100);
            }
        }
    }
}
