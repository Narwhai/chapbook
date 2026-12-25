//! For a host that has a library of its own: places and marks it stores
//! itself, how far along the book they are, facing pages, and laying out
//! what comes next before it's asked for.

use chapbook_core::{
    find_quote_nearest, resolve_in_text, LayeredLocator, Locator, Point, ResolvedOffset, Rgba,
};
use chapbook_layout::dom::{self, Link, NoteRun};
use chapbook_paint::FrameIntent;
use unicode_segmentation::UnicodeSegmentation;

use crate::text_surface::unit_locator_text;
use crate::Session;

/// A stretch of text a host has marked, painted under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub spine: usize,
    pub start: u32,
    pub end: u32,
    pub color: Rgba,
}

/// A footnote: its number or sign, where it is, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub label: String,
    /// The characters of the link that leads to it, in the current unit.
    pub start: u32,
    pub end: u32,
    /// For [`Session::follow_link`].
    pub href: String,
    pub paragraphs: Vec<Vec<NoteRun>>,
}

impl Session {
    /// Where a character is, as something to store: it still means the same
    /// place in another edition or with another layout.
    pub fn place_of(&self, at: Locator) -> Option<LayeredLocator> {
        let href = self
            .book
            .publication()
            .spine_item(at.spine_index)
            .ok()?
            .href
            .clone();
        let counts = self.unit_counts();
        let prior = counts.iter().take(at.spine_index).sum();
        let text = self.cached_unit_text(at.spine_index).unwrap_or_default();
        let total = counts.iter().sum();
        Some(LayeredLocator::capture(
            &href,
            at.spine_index,
            &text,
            at.char_offset,
            prior,
            total,
        ))
    }

    /// What [`Session::place_of`] gave leads to. `is_same_file` is whether
    /// it's from this very file, where characters are still counted alike.
    pub fn find_place(&self, place: &LayeredLocator, is_same_file: bool) -> Locator {
        let spine = self.book.publication().spine();
        let by_href = spine.iter().position(|item| item.href == place.spine_href);
        let at = by_href
            .unwrap_or(place.spine_index)
            .min(spine.len().saturating_sub(1));
        let text = self.cached_unit_text(at).unwrap_or_default();
        let found = resolve_in_text(&text, place, is_same_file && by_href.is_some());
        if !matches!(found, ResolvedOffset::Fraction(_)) {
            return Locator::new(at, found.offset());
        }
        // The words may have moved to another unit, and else it's about as
        // far through the book.
        let elsewhere = (0..spine.len())
            .filter(|unit| *unit != at)
            .find_map(|unit| {
                let text = self.cached_unit_text(unit)?;
                Some(Locator::new(
                    unit,
                    find_quote_nearest(&text, &place.quote, 0.5)?,
                ))
            });
        elsewhere.unwrap_or_else(|| match by_href {
            Some(_) => Locator::new(at, found.offset()),
            None => self.at_progress(place.book_progression),
        })
    }

    /// How far through the book the page starts, from 0 to 1.
    pub fn progress(&self) -> f64 {
        self.progress_of(self.locator())
    }

    pub fn progress_of(&self, at: Locator) -> f64 {
        let counts = self.unit_counts();
        let prior: u64 = counts.iter().take(at.spine_index).sum();
        chapbook_core::book_progression(prior, at.char_offset, counts.iter().sum())
    }

    /// The character that far through the book.
    pub fn at_progress(&self, progress: f64) -> Locator {
        let counts = self.unit_counts();
        let total: u64 = counts.iter().sum();
        let mut left = (progress.clamp(0.0, 1.0) * total as f64) as u64;
        for (unit, count) in counts.iter().enumerate() {
            if left < *count {
                return Locator::new(unit, left as u32);
            }
            left -= count;
        }
        Locator::new(
            counts.len().saturating_sub(1),
            counts.last().map_or(0, |c| c.saturating_sub(1) as u32),
        )
    }

    /// How many characters each unit has. Reads the whole book the first
    /// time, which takes a few milliseconds, and up to a tenth of a second.
    pub(crate) fn unit_counts(&self) -> &[u64] {
        self.char_counts.get_or_init(|| {
            (0..self.book.publication().spine().len())
                .map(|unit| unit_locator_text(self.book.publication(), unit))
                .map(|text| text.map_or(0, |t| t.chars().count() as u64))
                .collect()
        })
    }

    /// Sets what is marked, all of it.
    pub fn set_marks(&mut self, marks: Vec<Mark>) {
        if self.marks != marks {
            self.marks = marks;
            self.mark(FrameIntent::Annotation);
        }
    }

    /// Runs `f` as if the reader were `ahead` pages further on, for a page
    /// that faces the current one. `None` when the unit ends before that.
    pub fn on_page<T>(&mut self, ahead: usize, f: impl FnOnce(&mut Session) -> T) -> Option<T> {
        if self.page + ahead >= self.page_count() {
            return None;
        }
        self.page += ahead;
        let result = f(self);
        self.page = self.page.saturating_sub(ahead);
        Some(result)
    }

    /// Lays a unit out if it isn't yet. Says whether that took any work.
    pub fn prepare(&mut self, spine: usize) -> bool {
        if spine >= self.spine_len() || self.layout(spine).is_some() || self.metrics.is_none() {
            return false;
        }
        self.layout_unit(spine);
        true
    }

    /// How many pages the current unit has, if it's laid out.
    pub fn laid_pages(&self) -> Option<usize> {
        Some(self.layout(self.spine)?.pages.len())
    }

    /// Goes somewhere as the book is opened: there is no way back from it.
    pub fn start_at(&mut self, at: Locator) {
        if self.goto(at) {
            self.back_stack.clear();
        }
    }

    /// The page of the current unit an element is on, by its `id`.
    pub fn page_of_anchor(&self, id: &str) -> Option<usize> {
        self.layout(self.spine)?.anchors.get(id).copied()
    }

    /// The page of the current unit a character is on.
    pub fn page_of(&self, offset: u32) -> Option<usize> {
        Some(self.layout(self.spine)?.page_of(offset))
    }

    /// The character each of these elements of a unit starts at, by `id`.
    pub fn offsets_of_anchors(&self, spine: usize, ids: &[&str]) -> Vec<Option<u32>> {
        let book = self.book.publication();
        let doc = book
            .spine_item(spine)
            .ok()
            .and_then(|item| dom::parse_xhtml(&book.unit_bytes(spine).ok()?, &item.href).ok());
        let offsets = doc.as_ref().map(dom::locator_offsets).unwrap_or_default();
        let find = |id: &&str| offsets.get(&doc.as_ref()?.element_by_id(id)?).copied();
        ids.iter().map(find).collect()
    }

    /// The character under a point, if there's one right there.
    pub fn char_at(&mut self, x: f32, y: f32) -> Option<u32> {
        let (px, py) = self.content_point(x, y);
        let (spine, page) = (self.spine, self.page);
        self.layout_unit(spine)?
            .pages
            .get(page)?
            .offset_at_exact(Point::new(px, py))
    }

    /// The footnote a link leads to, if that's what the link under a point is.
    pub fn note_at(&mut self, x: f32, y: f32) -> Option<Note> {
        let at = self.char_at(x, y)?;
        let spine = self.spine;
        self.layout_unit(spine)?;
        let link = self
            .unit(spine)?
            .links
            .as_ref()?
            .iter()
            .find(|l| (l.start..l.end).contains(&at))?
            .clone();
        self.note_of(spine, &link)
    }

    fn note_of(&self, spine: usize, link: &Link) -> Option<Note> {
        let book = self.book.publication();
        let parse = |unit: usize| {
            let href = book.spine_item(unit).ok()?.href.clone();
            Some((
                dom::parse_xhtml(&book.unit_bytes(unit).ok()?, &href).ok()?,
                href,
            ))
        };
        let (path, id) = link.href.split_once('#')?;
        let (doc, href) = parse(spine)?;
        let found = dom::note_ref(&doc, link)?;
        let paragraphs = if path.is_empty() {
            dom::note_text(&doc, id, &found)?
        } else {
            let target = chapbook_epub::resolve_href(&href, path);
            match self.spine_index_of(&target)? {
                unit if unit == spine => dom::note_text(&doc, id, &found)?,
                unit => dom::note_text(&parse(unit)?.0, id, &found)?,
            }
        };
        Some(Note {
            label: found.label,
            start: link.start,
            end: link.end,
            href: link.href.clone(),
            paragraphs,
        })
    }

    /// The text between two characters of a unit: its spaces collapsed, and a
    /// blank line between paragraphs.
    pub fn text_between(&self, spine: usize, start: u32, end: u32) -> String {
        let book = self.book.publication();
        let doc = book
            .spine_item(spine)
            .ok()
            .and_then(|item| dom::parse_xhtml(&book.unit_bytes(spine).ok()?, &item.href).ok());
        doc.map_or(String::new(), |doc| dom::text_between(&doc, start, end))
    }

    /// These characters without white space at either end, and with all of the
    /// words they start and end in.
    pub fn whole_words(&self, spine: usize, start: u32, end: u32) -> (u32, u32) {
        let text = self.cached_unit_text(spine).unwrap_or_default();
        let (mut from, mut to) = (end, start);
        let mut at = 0;
        for segment in text.split_word_bounds() {
            let next = at + segment.chars().count() as u32;
            if at < end && next > start && !segment.chars().all(char::is_whitespace) {
                let is_word = segment.chars().any(char::is_alphanumeric);
                from = from.min(if is_word { at } else { at.max(start) });
                to = to.max(if is_word { next } else { next.min(end) });
            }
            at = next;
        }
        // There's nothing but white space in it.
        if from >= to {
            (start, start)
        } else {
            (from, to)
        }
    }

    /// Where some words are, nearest to a place: their unit, and the characters
    /// they start and end at. Spaces, hyphenation and the shapes of quotes and
    /// dashes don't have to be the same, as they aren't in another edition.
    pub fn find_words(&self, words: &str, near: Locator) -> Option<(usize, u32, u32)> {
        let (wanted, _) = fold(words);
        if wanted.is_empty() {
            return None;
        }
        let length = wanted.chars().count();
        let mut units: Vec<usize> = (0..self.spine_len()).collect();
        units.sort_by_key(|unit| unit.abs_diff(near.spine_index));
        units.into_iter().find_map(|unit| {
            let (text, offsets) = fold(&self.cached_unit_text(unit)?);
            // Counted along the way: matches come in order.
            let (mut chars, mut byte) = (0, 0);
            let found = text.match_indices(&wanted).map(|(at, _)| {
                chars += text[byte..at].chars().count();
                byte = at;
                (offsets[chars], offsets[chars + length - 1] + 1)
            });
            let from = if unit == near.spine_index {
                near.char_offset
            } else {
                0
            };
            let (start, end) = found.min_by_key(|(start, _)| start.abs_diff(from))?;
            Some((unit, start, end))
        })
    }
}

/// Text without what differs between editions of it, and which character each
/// that's left was.
fn fold(text: &str) -> (String, Vec<u32>) {
    let mut folded = String::with_capacity(text.len());
    let mut offsets = Vec::with_capacity(text.len());
    for (at, c) in text.chars().enumerate() {
        let c = match c {
            c if c.is_whitespace() => continue,
            '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' => continue,
            '\u{2018}' | '\u{2019}' | '\u{201b}' => '\'',
            '\u{201c}' | '\u{201d}' | '\u{201f}' => '"',
            '\u{2010}'..='\u{2015}' => '-',
            c => c,
        };
        folded.push(c);
        offsets.push(at as u32);
    }
    (folded, offsets)
}
