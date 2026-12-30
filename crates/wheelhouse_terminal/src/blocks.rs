//! The block elements of Unicode.
//!
//! The view draws these characters itself. The characters of a font leave gaps
//! between the rows, which breaks bars, pictures, and QR codes.

/// A part of a cell, in eighths of its width and height from the top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub left: u8,
    pub top: u8,
    pub right: u8,
    pub bottom: u8,
}

/// The shape of a block element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    pub parts: [Option<Part>; 3],
    /// The strength of the color, from 0 to 1.
    pub opacity: f32,
}

const FULL: u8 = 8;
const HALF: u8 = 4;

const UPPER_LEFT: Part = part(0, 0, HALF, HALF);
const UPPER_RIGHT: Part = part(HALF, 0, FULL, HALF);
const LOWER_LEFT: Part = part(0, HALF, HALF, FULL);
const LOWER_RIGHT: Part = part(HALF, HALF, FULL, FULL);

const fn part(left: u8, top: u8, right: u8, bottom: u8) -> Part {
    Part {
        left,
        top,
        right,
        bottom,
    }
}

impl Block {
    /// Returns the shape of a character, or `None` for other characters.
    pub fn new(character: char) -> Option<Self> {
        let offset = (character as u32).checked_sub('\u{2580}' as u32)?;
        let offset = u8::try_from(offset).ok()?;
        let one = |part| [Some(part), None, None];
        let two = |first, second| [Some(first), Some(second), None];
        let three = |first, second, third| [Some(first), Some(second), Some(third)];
        let mut opacity = 1.;
        let parts = match offset {
            0x00 => one(part(0, 0, FULL, HALF)),
            // From one eighth at the bottom to the full block.
            0x01..=0x08 => one(part(0, FULL - offset, FULL, FULL)),
            // From seven eighths at the left to one eighth.
            0x09..=0x0f => one(part(0, 0, 0x10 - offset, FULL)),
            0x10 => one(part(HALF, 0, FULL, FULL)),
            0x11..=0x13 => {
                opacity = f32::from(offset - 0x10) / 4.;
                one(part(0, 0, FULL, FULL))
            }
            0x14 => one(part(0, 0, FULL, 1)),
            0x15 => one(part(FULL - 1, 0, FULL, FULL)),
            0x16 => one(LOWER_LEFT),
            0x17 => one(LOWER_RIGHT),
            0x18 => one(UPPER_LEFT),
            0x19 => three(UPPER_LEFT, LOWER_LEFT, LOWER_RIGHT),
            0x1a => two(UPPER_LEFT, LOWER_RIGHT),
            0x1b => three(UPPER_LEFT, UPPER_RIGHT, LOWER_LEFT),
            0x1c => three(UPPER_LEFT, UPPER_RIGHT, LOWER_RIGHT),
            0x1d => one(UPPER_RIGHT),
            0x1e => two(UPPER_RIGHT, LOWER_LEFT),
            0x1f => three(UPPER_RIGHT, LOWER_LEFT, LOWER_RIGHT),
            _ => return None,
        };
        Some(Self { parts, opacity })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blocks_fill_their_part_of_the_cell() {
        let first = |character| Block::new(character).unwrap().parts[0].unwrap();
        assert_eq!(first('▀'), part(0, 0, 8, 4));
        assert_eq!(first('▁'), part(0, 7, 8, 8));
        assert_eq!(first('█'), part(0, 0, 8, 8));
        assert_eq!(first('▉'), part(0, 0, 7, 8));
        assert_eq!(first('▏'), part(0, 0, 1, 8));
        assert_eq!(first('▕'), part(7, 0, 8, 8));
        assert_eq!(Block::new('▒').unwrap().opacity, 0.5);
        assert_eq!(
            Block::new('▚').unwrap().parts,
            [Some(UPPER_LEFT), Some(LOWER_RIGHT), None]
        );
    }

    #[test]
    fn other_characters_are_no_blocks() {
        for character in ['a', '╿', '■', '漢'] {
            assert_eq!(Block::new(character), None);
        }
    }
}
