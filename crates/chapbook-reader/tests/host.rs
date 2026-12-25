//! What a host with a library of its own builds on.

mod common;
use chapbook_core::{Locator, ReadingSettings, Rgba, Theme};
use chapbook_reader::{Mark, SettingsScope};
use common::*;

#[test]
fn a_place_is_found_again_in_another_layout_and_another_edition() {
    let mut s = open_isolated("host-place", &fixture("epub/illustrated.epub"));
    s.set_metrics(metrics());
    let _ = s.frame();
    let last = s.page_count() - 1;
    (0..last).for_each(|_| assert!(s.next_page()));
    let here = s.locator();
    let place = s.place_of(here).expect("a place");
    assert!(place.book_progression > 0.0 && place.book_progression < 1.0);
    assert_eq!(s.find_place(&place, true), here);
    // The words lead there too, in a file whose characters aren't counted alike.
    let mut moved = place.clone();
    moved.char_offset = 3;
    assert_eq!(s.find_place(&moved, false), here);
    moved.spine_href = "gone.xhtml".into();
    assert_eq!(s.find_place(&moved, false), here);
    // And without them it's about as far along.
    moved.quote.prefix = "not in this book".into();
    let about = s.find_place(&moved, false);
    assert!((s.progress_of(about) - place.book_progression).abs() < 0.01);
}

#[test]
fn progress_goes_from_one_end_to_the_other() {
    let mut s = open_isolated("host-progress", &fixture("epub/illustrated.epub"));
    s.set_metrics(metrics());
    let _ = s.frame();
    // The page starts at its first letter, just past the white space.
    assert!(s.progress() < 0.02);
    assert_eq!(s.at_progress(0.0), Locator::new(0, 0));
    let mut before = -1.0;
    loop {
        assert!(s.progress() >= before);
        before = s.progress();
        assert!((s.progress_of(s.at_progress(before)) - before).abs() < 0.001);
        if !s.next_page() {
            break;
        }
    }
    assert!(before > 0.3 && before < 1.0);
}

#[test]
fn a_facing_page_answers_for_itself() {
    let mut s = open_isolated("host-facing", &fixture("epub/illustrated.epub"));
    s.set_metrics(metrics());
    let _ = s.frame();
    let first = s.render().unwrap().data().to_vec();
    let facing = s
        .on_page(1, |s| s.render().unwrap().data().to_vec())
        .expect("a second page");
    assert_eq!(s.page(), 0);
    s.next_page();
    assert!(facing != first && facing == s.render().unwrap().data());
    let pages = s.page_count();
    assert!(
        s.on_page(pages, |_| ()).is_none(),
        "there's nothing beside the last"
    );
}

#[test]
fn marks_and_own_colors_are_painted() {
    let mut s = open_isolated("host-marks", &fixture("epub/illustrated.epub"));
    s.set_metrics(metrics());
    let (background, link) = (Rgba::new(10, 20, 30, 255), Rgba::new(0, 120, 200, 255));
    let theme = Theme::Own {
        background,
        foreground: Rgba::WHITE,
        link,
        dark: true,
    };
    let settings = ReadingSettings {
        theme,
        ..ReadingSettings::default()
    };
    s.set_settings(settings, SettingsScope::Global);
    let plain = s.render().unwrap();
    assert_eq!(&plain.data()[..4], &[10, 20, 30, 255]);
    s.set_marks(vec![Mark {
        spine: 0,
        start: 0,
        end: 60,
        color: Rgba::new(255, 0, 0, 255),
    }]);
    let marked = s.render().unwrap();
    assert!(marked.data() != plain.data());
    assert!(marked.data().chunks(4).any(|p| p == [255, 0, 0, 255]));
}

#[test]
fn what_comes_next_is_laid_out_ahead() {
    let mut s = open_isolated("host-prepare", &fixture("epub/long.epub"));
    assert!(!s.prepare(1), "not before there's a page to fit");
    s.set_metrics(metrics());
    let _ = s.frame();
    if s.spine_len() > 1 {
        assert!(s.prepare(1) && !s.prepare(1));
    }
    assert!(!s.prepare(s.spine_len()));
}

#[test]
fn a_book_can_be_read_without_its_own_styles() {
    let mut s = open_isolated("host-styles", &fixture("epub/illustrated.epub"));
    s.set_metrics(metrics());
    let own = s.render().unwrap();
    let settings = ReadingSettings {
        publisher_styles: false,
        ..ReadingSettings::default()
    };
    s.set_settings(settings, SettingsScope::Global);
    assert!(
        s.render().unwrap().data() != own.data(),
        "its boxes and colors are gone"
    );
}

#[test]
fn words_are_found_however_they_are_written() {
    let mut s = open_isolated("host-words", &fixture("epub/illustrated.epub"));
    s.set_metrics(metrics());
    let _ = s.frame();
    s.next_page();
    let here = s.locator();
    let words = s.text_between(here.spine_index, here.char_offset, here.char_offset + 80);
    let (unit, start, end) = s.find_words(&words, here).expect("the words");
    assert_eq!((unit, start), (here.spine_index, here.char_offset));
    assert_eq!(s.text_between(unit, start, end), words);
    // Broken over lines and with soft hyphens, and from a place far off.
    let other = words.replace(' ', "\n\u{ad}");
    let far = Locator::new(s.spine_len() - 1, 0);
    assert_eq!(s.find_words(&other, here), Some((unit, start, end)));
    assert!(s.find_words(&other, far).is_some());
    assert_eq!(s.find_words("words that aren't in it", here), None);
    assert_eq!(s.find_words(" ", here), None);
}

#[test]
fn a_range_grows_to_the_words_it_cuts() {
    let mut s = open_isolated("host-whole", &fixture("epub/illustrated.epub"));
    s.set_metrics(metrics());
    let _ = s.frame();
    let at = s.locator().char_offset;
    let words = s.text_between(0, at, at + 200);
    let two: Vec<&str> = words.split_whitespace().take(2).collect();
    let (_, start, end) = s.find_words(&two.join(" "), s.locator()).unwrap();
    assert_eq!(s.whole_words(0, start + 1, end - 1), (start, end));
    assert_eq!(
        s.whole_words(0, start, end + 1),
        (start, end),
        "without the space after"
    );
    let space = start + two[0].chars().count() as u32;
    let (from, to) = s.whole_words(0, space, space + 1);
    assert_eq!(from, to, "a space is nothing");
}
