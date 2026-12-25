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
