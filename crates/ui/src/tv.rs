//! The TV layout: the site on a screen across the room, driven by a remote control's arrows, OK,
//! Back and media keys, as YouTube's `/tv`. Visiting [`routes::TV`] turns it on for the browser,
//! which the server remembers in a cookie and marks on the document as [`ATTRIBUTE`], for the
//! stylesheet and for the browser's side, [`crate::remote`].
//!
//! The arrows move the focus from stop to stop: a stop is a focusable element, or a whole
//! `[data-stop]` (a card, the player) entered by its first focusable element. [`nearest`] finds
//! the next one: of the stops lying wholly beyond the focused one in the arrow's direction, those
//! level with it come first, then the closest along the direction, then the closest across it.
//! The arrows are physical, so they move the same way in every language.
//!
//! [`routes::TV`]: youcraft_api::routes::TV

use leptos::prelude::*;

/// The attribute of the document that marks the TV layout.
pub const ATTRIBUTE: &str = "data-tv";

/// Whether the page is in the TV layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tv(pub bool);

impl Tv {
    /// Whether the page being rendered is in the TV layout; not outside a page.
    pub fn current() -> bool {
        use_context::<Tv>().is_some_and(|tv| tv.0)
    }
}

/// A box on the page, in CSS pixels from the viewport's top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Its left edge.
    pub left: f64,
    /// Its top edge.
    pub top: f64,
    /// Its right edge.
    pub right: f64,
    /// Its bottom edge.
    pub bottom: f64,
}

/// The way an arrow moves the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Up the screen.
    Up,
    /// Down the screen.
    Down,
    /// Towards the screen's left edge.
    Left,
    /// Towards the screen's right edge.
    Right,
}

impl Direction {
    /// The direction of the arrow key `key` (a `KeyboardEvent.key`), if it is one.
    pub fn of(key: &str) -> Option<Direction> {
        match key {
            "ArrowUp" => Some(Direction::Up),
            "ArrowDown" => Some(Direction::Down),
            "ArrowLeft" => Some(Direction::Left),
            "ArrowRight" => Some(Direction::Right),
            _ => None,
        }
    }

    /// Whether it runs along a line of text.
    pub fn horizontal(self) -> bool {
        matches!(self, Direction::Left | Direction::Right)
    }
}

/// How far a box may reach back over the edge it lies beyond: rounding of fractional pixels.
const SLACK: f64 = 1.0;

/// `rect` seen from the direction of travel: where it starts and ends along it, and across it.
fn oriented(rect: Rect, direction: Direction) -> (f64, f64, f64, f64) {
    match direction {
        Direction::Down => (rect.top, rect.bottom, rect.left, rect.right),
        Direction::Up => (-rect.bottom, -rect.top, rect.left, rect.right),
        Direction::Right => (rect.left, rect.right, rect.top, rect.bottom),
        Direction::Left => (-rect.right, -rect.left, rect.top, rect.bottom),
    }
}

/// The index of the box among `candidates` that the focus moves to from `from`, going
/// `direction`: of those lying wholly beyond `from`'s edge, those level with it (overlapping it
/// across the direction) first, then the closest along the direction, then the one whose middle
/// is closest across it; the first of equals. `None` when none lies beyond.
pub fn nearest(from: Rect, candidates: &[Rect], direction: Direction) -> Option<usize> {
    let (_, from_end, from_low, from_high) = oriented(from, direction);
    let from_middle = (from_low + from_high) / 2.0;
    candidates
        .iter()
        .enumerate()
        .filter_map(|(index, rect)| {
            let (start, _, low, high) = oriented(*rect, direction);
            let gap = start - from_end;
            (gap >= -SLACK).then(|| {
                let level = low.max(from_low) < high.min(from_high);
                let across = ((low + high) / 2.0 - from_middle).abs();
                (index, !level, gap.max(0.0), across)
            })
        })
        .min_by(|a, b| {
            a.1.cmp(&b.1)
                .then(a.2.total_cmp(&b.2))
                .then(a.3.total_cmp(&b.3))
                .then(a.0.cmp(&b.0))
        })
        .map(|(index, ..)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: f64, top: f64, width: f64, height: f64) -> Rect {
        Rect {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    /// A grid of three columns and two rows of 100×80 cards, 20 apart, row by row.
    fn grid() -> Vec<Rect> {
        let mut cards = Vec::new();
        for row in 0..2 {
            for column in 0..3 {
                cards.push(rect(
                    f64::from(column) * 120.0,
                    f64::from(row) * 100.0,
                    100.0,
                    80.0,
                ));
            }
        }
        cards
    }

    #[test]
    fn the_arrows_walk_a_grid() {
        let cards = grid();
        assert_eq!(nearest(cards[0], &cards, Direction::Right), Some(1));
        assert_eq!(nearest(cards[1], &cards, Direction::Left), Some(0));
        assert_eq!(nearest(cards[1], &cards, Direction::Down), Some(4));
        assert_eq!(nearest(cards[5], &cards, Direction::Up), Some(2));
        assert_eq!(nearest(cards[2], &cards, Direction::Right), None);
        assert_eq!(nearest(cards[3], &cards, Direction::Down), None);
    }

    #[test]
    fn a_level_stop_beats_a_closer_one_aside() {
        // Below a wide player: a channel link level with it, and further down a card that is
        // not but lies closer than the next row level with the player would be.
        let player = rect(0.0, 0.0, 1000.0, 560.0);
        let link = rect(10.0, 700.0, 200.0, 30.0);
        let aside = rect(1100.0, 580.0, 300.0, 100.0);
        assert_eq!(
            nearest(player, &[aside, link], Direction::Down),
            Some(1),
            "the link, level with the player, though the card aside is closer"
        );
        assert_eq!(nearest(link, &[player, aside], Direction::Up), Some(0));
    }

    #[test]
    fn among_level_stops_the_middle_closest_across_wins() {
        let from = rect(100.0, 0.0, 100.0, 50.0);
        let row = [
            rect(0.0, 100.0, 120.0, 50.0),
            rect(130.0, 100.0, 120.0, 50.0),
        ];
        assert_eq!(nearest(from, &row, Direction::Down), Some(1));
    }

    #[test]
    fn overlapping_boxes_and_the_box_itself_are_not_beyond() {
        let from = rect(0.0, 0.0, 100.0, 100.0);
        let overlapping = rect(50.0, 50.0, 100.0, 100.0);
        assert_eq!(nearest(from, &[from, overlapping], Direction::Down), None);
        // A box starting half a pixel inside the edge still lies beyond it.
        let touching = rect(0.0, 99.5, 100.0, 40.0);
        assert_eq!(nearest(from, &[touching], Direction::Down), Some(0));
    }

    #[test]
    fn arrow_keys_name_their_directions() {
        assert_eq!(Direction::of("ArrowUp"), Some(Direction::Up));
        assert_eq!(Direction::of("ArrowLeft"), Some(Direction::Left));
        assert_eq!(Direction::of("Enter"), None);
        assert!(Direction::Right.horizontal() && !Direction::Down.horizontal());
    }
}
