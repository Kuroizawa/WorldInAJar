//! Pure layout of the `/jar back` menu (plan 12 C, spec02 §5.5 plus the pagination Java lacks).
//!
//! The menu is always a 9×6 chest (54 slots). Jars fill slots `0..45` contiguously (sorted by
//! the jar id's string by the caller, like Java); the bottom row is reserved for navigation and
//! is only used when there is more than one page.

/// Slots of the menu window.
pub const MENU_SIZE: usize = 54;
/// Jar slots per page (the first five rows).
pub const JARS_PER_PAGE: usize = 45;
/// "Previous page" button (bottom row, left).
pub const PREV_SLOT: usize = 45;
/// Page indicator (bottom row, centre).
pub const INDICATOR_SLOT: usize = 49;
/// "Next page" button (bottom row, right).
pub const NEXT_SLOT: usize = 53;

/// Which jars one page shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MenuLayout {
    /// Zero-based page (clamped to the last page).
    pub page: usize,
    /// Number of pages (at least 1, even for an empty list).
    pub pages: usize,
    /// Index into the sorted jar list of the jar in slot 0.
    pub first: usize,
    /// Number of jars on this page (they fill slots `0..count`).
    pub count: usize,
    /// Number of jars in total.
    pub total: usize,
}

impl MenuLayout {
    /// Whether the previous-page button is shown.
    #[must_use]
    pub const fn has_prev(&self) -> bool {
        self.page > 0
    }

    /// Whether the next-page button is shown.
    #[must_use]
    pub const fn has_next(&self) -> bool {
        self.page + 1 < self.pages
    }

    /// Whether the bottom row (indicator and arrows) is used at all.
    #[must_use]
    pub const fn paginated(&self) -> bool {
        self.pages > 1
    }
}

/// What a click on a window slot means.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MenuClick {
    /// A jar: index into the sorted jar list.
    Jar(usize),
    /// Previous page.
    Prev,
    /// Next page.
    Next,
    /// Nothing (empty slot, indicator, the player's own inventory, outside the window).
    None,
}

/// Lays `total` jars out; `page` is clamped to the last page.
#[must_use]
pub fn layout(total: usize, page: usize) -> MenuLayout {
    let pages = total.div_ceil(JARS_PER_PAGE).max(1);
    let page = page.min(pages - 1);
    let first = page.saturating_mul(JARS_PER_PAGE).min(total);
    let count = total.saturating_sub(first).min(JARS_PER_PAGE);
    MenuLayout {
        page,
        pages,
        first,
        count,
        total,
    }
}

/// Resolves a click on window slot `raw_slot` (negative = outside the window).
#[must_use]
pub fn click_at(layout: &MenuLayout, raw_slot: i32) -> MenuClick {
    let Ok(slot) = usize::try_from(raw_slot) else {
        return MenuClick::None;
    };
    if slot < layout.count {
        return MenuClick::Jar(layout.first + slot);
    }
    if slot == PREV_SLOT && layout.has_prev() {
        return MenuClick::Prev;
    }
    if slot == NEXT_SLOT && layout.has_next() {
        return MenuClick::Next;
    }
    MenuClick::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_is_one_empty_page() {
        let l = layout(0, 0);
        assert_eq!((l.pages, l.page, l.first, l.count), (1, 0, 0, 0));
        assert!(!l.paginated() && !l.has_prev() && !l.has_next());
        assert_eq!(click_at(&l, 0), MenuClick::None);
    }

    #[test]
    fn one_jar() {
        let l = layout(1, 0);
        assert_eq!((l.pages, l.count), (1, 1));
        assert_eq!(click_at(&l, 0), MenuClick::Jar(0));
        assert_eq!(click_at(&l, 1), MenuClick::None);
    }

    #[test]
    fn forty_five_jars_fit_one_page_without_arrows() {
        let l = layout(45, 0);
        assert_eq!((l.pages, l.count), (1, 45));
        assert!(!l.paginated() && !l.has_next());
        assert_eq!(click_at(&l, 44), MenuClick::Jar(44));
        assert_eq!(click_at(&l, NEXT_SLOT as i32), MenuClick::None);
        assert_eq!(click_at(&l, PREV_SLOT as i32), MenuClick::None);
    }

    #[test]
    fn forty_six_jars_need_two_pages() {
        let first = layout(46, 0);
        assert_eq!((first.pages, first.first, first.count), (2, 0, 45));
        assert!(first.paginated() && first.has_next() && !first.has_prev());
        assert_eq!(click_at(&first, NEXT_SLOT as i32), MenuClick::Next);
        assert_eq!(click_at(&first, PREV_SLOT as i32), MenuClick::None);
        assert_eq!(click_at(&first, INDICATOR_SLOT as i32), MenuClick::None);
        let second = layout(46, 1);
        assert_eq!((second.page, second.first, second.count), (1, 45, 1));
        assert!(second.has_prev() && !second.has_next());
        assert_eq!(click_at(&second, 0), MenuClick::Jar(45));
        assert_eq!(click_at(&second, 1), MenuClick::None);
        assert_eq!(click_at(&second, PREV_SLOT as i32), MenuClick::Prev);
        assert_eq!(click_at(&second, NEXT_SLOT as i32), MenuClick::None);
    }

    #[test]
    fn hundred_jars_make_three_pages() {
        let counts: Vec<usize> = (0..3).map(|p| layout(100, p).count).collect();
        assert_eq!(counts, vec![45, 45, 10]);
        assert_eq!(layout(100, 2).first, 90);
        let mid = layout(100, 1);
        assert!(mid.has_prev() && mid.has_next());
        assert_eq!(click_at(&mid, 44), MenuClick::Jar(89));
        // Every jar index appears exactly once over all pages.
        let mut seen = Vec::new();
        for p in 0..3 {
            let l = layout(100, p);
            for s in 0..MENU_SIZE as i32 {
                if let MenuClick::Jar(i) = click_at(&l, s) {
                    seen.push(i);
                }
            }
        }
        assert_eq!(seen, (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn page_is_clamped_after_the_list_shrank() {
        // A recall removed the only jar of the last page: asking for it shows the new last page.
        let l = layout(45, 1);
        assert_eq!((l.page, l.pages, l.first, l.count), (0, 1, 0, 45));
        assert_eq!(layout(0, 7).page, 0);
    }

    #[test]
    fn clicks_outside_the_jar_area_do_nothing() {
        let l = layout(10, 0);
        assert_eq!(click_at(&l, -999), MenuClick::None);
        assert_eq!(click_at(&l, -1), MenuClick::None);
        assert_eq!(click_at(&l, 10), MenuClick::None);
        assert_eq!(click_at(&l, 54), MenuClick::None);
        assert_eq!(click_at(&l, 80), MenuClick::None);
    }
}
