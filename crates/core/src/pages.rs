//! Where the pages of a PDF go: one below the other, all at the same scale.

use std::ops::Range;

/// Space above, between and beside the pages.
pub const GAP: f64 = 12.0;
/// Pages do not grow beyond this by themselves, however wide the window is.
const LARGEST: f64 = 1.6;
/// Shares of a page that a place can tell apart.
const PARTS: usize = 1 << 16;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pages {
    pub scale: f64,
    /// Top, width and height of each page, in whole points.
    places: Vec<(f64, f64, f64)>,
    /// Size of everything, with the space around it.
    pub width: f64,
    pub height: f64,
}

impl Pages {
    /// Fits the widest page into `room`, times `zoom`.
    pub fn new(sizes: &[(f64, f64)], room: f64, zoom: f64) -> Self {
        // A damaged file can say anything about its pages.
        let sane = |v: f64, usual: f64| if v.is_finite() && v >= 1.0 { v.min(20_000.0) } else { usual };
        let sizes = sizes.iter().map(|s| (sane(s.0, 612.0), sane(s.1, 792.0)));
        let widest = sizes.clone().map(|s| s.0).fold(1.0, f64::max);
        let scale = ((room - 2.0 * GAP) / widest).clamp(0.05, LARGEST) * zoom;
        let mut top = GAP;
        let places = sizes.map(|(width, height)| {
            let place = (top, (width * scale).round().max(1.0), (height * scale).round().max(1.0));
            top += place.2 + GAP;
            place
        });
        let places: Vec<_> = places.collect();
        Self { scale, places, width: (widest * scale).round() + 2.0 * GAP, height: top }
    }

    pub fn count(&self) -> usize {
        self.places.len()
    }

    /// Top, width and height of a page.
    pub fn page(&self, i: usize) -> (f64, f64, f64) {
        self.places[i]
    }

    /// The pages that can be seen between two heights.
    pub fn between(&self, top: f64, bottom: f64) -> Range<usize> {
        let first = self.places.partition_point(|p| p.0 + p.2 <= top);
        first..self.places.partition_point(|p| p.0 < bottom).max(first)
    }

    /// The page at a height, or the closest one.
    pub fn nearest(&self, y: f64) -> usize {
        self.places.partition_point(|p| p.0 + p.2 + GAP / 2.0 <= y).min(self.count().saturating_sub(1))
    }

    /// A height as a place that stays right at another scale.
    pub fn place(&self, y: f64) -> usize {
        let Some(page) = self.places.partition_point(|p| p.0 - GAP <= y).checked_sub(1) else { return 0 };
        let (top, _, height) = self.places[page];
        let share = ((y - top + GAP) / (height + GAP)).clamp(0.0, 1.0);
        page * PARTS + ((share * PARTS as f64).round() as usize).min(PARTS - 1)
    }

    pub fn y_of(&self, place: usize) -> f64 {
        let Some((top, _, height)) = self.places.get(place / PARTS) else { return 0.0 };
        top - GAP + (place % PARTS) as f64 / PARTS as f64 * (height + GAP)
    }

    /// The page a place is on, counted from 1.
    pub fn page_of(place: usize) -> usize {
        place / PARTS + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_go_below_each_other_and_fit() {
        let pages = Pages::new(&[(500.0, 700.0), (1000.0, 500.0)], 1024.0, 1.0);
        assert_eq!((pages.scale, pages.width), (1.0, 1024.0));
        assert_eq!((pages.page(0), pages.page(1)), ((12.0, 500.0, 700.0), (724.0, 1000.0, 500.0)));
        assert_eq!(pages.height, 1236.0);
        // Zoom goes past the window, a wide window does not blow pages up.
        assert_eq!(Pages::new(&[(500.0, 700.0)], 524.0, 2.0).width, 1024.0);
        assert_eq!(Pages::new(&[(100.0, 100.0)], 3000.0, 1.0).scale, 1.6);
    }

    #[test]
    fn only_pages_in_view_are_drawn() {
        let pages = Pages::new(&[(976.0, 100.0); 10], 1000.0, 1.0);
        assert_eq!(pages.between(0.0, 100.0), 0..1);
        assert_eq!(pages.between(112.0, 124.0), 1..1);
        assert_eq!(pages.between(111.0, 125.0), 0..2);
        assert_eq!(pages.between(0.0, 5000.0), 0..10);
        assert_eq!([-9.0, 50.0, 117.0, 119.0, 9999.0].map(|y| pages.nearest(y)), [0, 0, 0, 1, 9]);
        assert!(pages.between(5000.0, 6000.0).is_empty());
    }

    #[test]
    fn a_place_survives_another_size() {
        let sizes = [(600.0, 800.0), (800.0, 300.0), (600.0, 800.0)];
        let (small, large) = (Pages::new(&sizes, 500.0, 1.0), Pages::new(&sizes, 1100.0, 1.7));
        for y in [0.0, 5.0, 300.0, 480.0, 700.0, 1100.0] {
            let place = small.place(y);
            assert!((small.y_of(place) - y).abs() < 0.5, "{y}");
            assert!(large.place(large.y_of(place)).abs_diff(place) <= 1, "{y}");
        }
        assert_eq!((small.y_of(0), small.place(-50.0)), (0.0, 0));
        assert_eq!(Pages::page_of(small.place(small.page(2).0 + 1.0)), 3);
        // Of a file that has fewer pages now.
        assert_eq!(small.y_of(99 * PARTS), 0.0);
    }

    #[test]
    fn nonsense_sizes_do_no_harm() {
        let pages = Pages::new(&[(0.0, 0.0), (f64::NAN, 1e300), (-5.0, 10.0)], 700.0, 1.0);
        assert!(pages.height.is_finite() && pages.count() == 3);
        let none = Pages::new(&[], 700.0, 1.0);
        assert_eq!((none.count(), none.between(0.0, 100.0), none.place(10.0)), (0, 0..0, 0));
        assert!(Pages::new(&[(600.0, 800.0)], 0.0, 1.0).scale > 0.0);
    }
}
