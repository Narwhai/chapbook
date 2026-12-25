//! Footnotes: whether a link is a note's number, and what the note says, for
//! a reader that shows it where it is asked for.
//!
//! Few books mark their notes up as EPUB has it (`epub:type="noteref"`), so
//! the rest are known by what they look like: a link that is a number or a
//! sign, leading to text that starts with the same one. An index looks like
//! that too, but its page numbers lead to text that starts with anything.

use std::ops::Range;

use markup5ever::{local_name, LocalName};

use super::offsets::{excluded, locator_offsets, Link};
use super::tree::{Document, NodeData, NodeId};

/// A stretch of a note's text in one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRun {
    pub text: String,
    pub italic: bool,
}

/// What a link to a note says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRef {
    /// Its number or sign, without brackets.
    pub label: String,
    /// The book says that it's one.
    pub declared: bool,
    /// The ids the note's own link leads back to.
    pub ids: Vec<String>,
}

/// More paragraphs than a note has.
const MOST_PARAGRAPHS: usize = 60;
/// More text than one has. Then it's a chapter that was led to.
const MOST_CHARS: usize = 30_000;

/// The text between two characters of a document as it reads: spaces collapsed,
/// and a blank line between paragraphs.
pub fn text_between(doc: &Document, start: u32, end: u32) -> String {
    fn read(doc: &Document, id: NodeId, at: &mut u32, range: &Range<u32>, out: &mut Vec<String>) {
        if excluded(doc, id) || *at >= range.end {
            return;
        }
        if let NodeData::Text(text) = &doc.node(id).data {
            let from = range.start.saturating_sub(*at) as usize;
            let to = (range.end - *at) as usize;
            let paragraph = out.last_mut().expect("there is one from the start");
            paragraph.extend(text.chars().take(to).skip(from));
            *at += text.chars().count() as u32;
            return;
        }
        // A line break takes no character, but words around it aren't one.
        let is_apart = is_block(doc, id);
        if is_tag(doc, id, &local_name!("br")) {
            out.last_mut()
                .expect("there is one from the start")
                .push(' ');
        }
        if is_apart {
            out.push(String::new());
        }
        for child in &doc.node(id).children {
            read(doc, *child, at, range, out);
        }
        if is_apart {
            out.push(String::new());
        }
    }
    let mut out = vec![String::new()];
    if let Some(html) = doc.document_element() {
        read(doc, html, &mut 0, &(start..end), &mut out);
    }
    let tidy = |p: &String| p.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let paragraphs: Vec<String> = out.iter().map(tidy).filter(|p| !p.is_empty()).collect();
    paragraphs.join("\n\n")
}

/// What a link says of the note it leads to, if it looks like one that does.
pub fn note_ref(doc: &Document, link: &Link) -> Option<NoteRef> {
    let offsets = locator_offsets(doc);
    let anchor = doc.descendants(doc.root()).find(|id| {
        is_tag(doc, *id, &local_name!("a"))
            && offsets.get(id) == Some(&link.start)
            && attr(doc, *id, "href") == Some(link.href.as_str())
    })?;
    let label = label_of(&text_of(doc, anchor));
    let declared = [Some(anchor), doc.node(anchor).parent]
        .into_iter()
        .flatten()
        .any(|id| {
            attr(doc, id, "epub:type").is_some_and(|t| t.contains("noteref"))
                || attr(doc, id, "role") == Some("doc-noteref")
        });
    if label.is_empty() || !(declared || is_number_or_sign(&label)) {
        return None;
    }
    // One at the very start of its paragraph is the note's own, and leads back.
    let block = block_of(doc, anchor)?;
    let before = link.start.saturating_sub(*offsets.get(&block)?);
    let leads = text_of(doc, block)
        .chars()
        .take(before as usize)
        .any(|c| c.is_alphanumeric());
    if !leads && !declared {
        return None;
    }
    // Links back lead to the link, to what it's in or is in it, or to an empty
    // element beside it.
    let mut places: Vec<NodeId> = doc.descendants(anchor).collect();
    let mut at = Some(anchor);
    while let Some(id) = at.filter(|id| *id != block) {
        places.push(id);
        places.extend(beside(doc, id));
        at = doc.node(id).parent;
    }
    let ids = places
        .into_iter()
        .filter_map(|id| attr(doc, id, "id"))
        .map(str::to_string)
        .collect();
    Some(NoteRef {
        label,
        declared,
        ids,
    })
}

/// The paragraphs of the note an element with this `id` starts, without its
/// number and without the link back.
pub fn note_text(doc: &Document, id: &str, note: &NoteRef) -> Option<Vec<Vec<NoteRun>>> {
    let target = doc.element_by_id(id)?;
    let mut block = block_of(doc, target)?;
    // The number can be a term with the note as what it means.
    let mut blocks = Vec::new();
    if is_tag(doc, block, &local_name!("dt")) {
        blocks.extend(following(doc, block).take_while(|b| is_tag(doc, *b, &local_name!("dd"))));
    } else {
        // An item of a list has all of its note in it, and so has an aside.
        let mut outer = doc.node(block).parent;
        for _ in 0..3 {
            let Some(id) = outer else { break };
            if is_tag(doc, id, &local_name!("li")) || is_tag(doc, id, &local_name!("aside")) {
                block = id;
                break;
            }
            outer = doc.node(id).parent;
        }
        blocks.push(block);
        if is_tag(doc, block, &local_name!("p")) {
            // A longer one goes on in paragraphs of the same sort, until the next note's.
            let class = attr(doc, block, "class");
            blocks.extend(following(doc, block).take_while(|next| {
                let is_quote = is_tag(doc, *next, &local_name!("blockquote"));
                (is_quote
                    || is_tag(doc, *next, &local_name!("p")) && attr(doc, *next, "class") == class)
                    && doc
                        .descendants(*next)
                        .all(|id| attr(doc, id, "id").is_none())
                    && !starts_a_note(&text_of(doc, *next))
            }));
        }
    }
    let mut out = Vec::new();
    for block in blocks.into_iter().take(MOST_PARAGRAPHS) {
        let mut reader = NoteReader {
            doc,
            back: &note.ids,
            out: &mut out,
        };
        reader.start_paragraph();
        reader.read(block, false);
    }
    out.retain(|p: &Vec<NoteRun>| p.iter().any(|r| !r.text.trim().is_empty()));
    let length: usize = out.iter().flatten().map(|r| r.text.len()).sum();
    if out.is_empty() || length > MOST_CHARS {
        return None;
    }
    let is_it = note.declared
        || starts_with(&text_of(doc, block), &note.label)
        || number_in_list(doc, block).is_some_and(|n| n.to_string() == note.label)
        || doc
            .descendants(block)
            .any(|id| leads_back(doc, id, &note.ids));
    if !is_it {
        return None;
    }
    strip_label(&mut out[0], &note.label);
    for paragraph in &mut out {
        if let Some(first) = paragraph.first_mut() {
            first.text = first.text.trim_start().to_string();
        }
        if let Some(last) = paragraph.last_mut() {
            last.text = last.text.trim_end().to_string();
        }
        paragraph.retain(|r| !r.text.is_empty());
    }
    out.retain(|p| !p.is_empty());
    (!out.is_empty()).then_some(out)
}

struct NoteReader<'a> {
    doc: &'a Document,
    back: &'a [String],
    out: &'a mut Vec<Vec<NoteRun>>,
}

impl NoteReader<'_> {
    fn start_paragraph(&mut self) {
        if self.out.last().is_none_or(|p| !p.is_empty()) {
            self.out.push(Vec::new());
        }
    }

    fn read(&mut self, id: NodeId, italic: bool) {
        if excluded(self.doc, id) {
            return;
        }
        match &self.doc.node(id).data {
            NodeData::Text(text) => self.push(text, italic),
            NodeData::Element(el) => {
                let tag = el.local_name().clone();
                if leads_back(self.doc, id, self.back)
                    || attr(self.doc, id, "role") == Some("doc-backlink")
                {
                    return;
                }
                if tag == local_name!("br") {
                    return self.push(" ", italic);
                }
                let italic = italic
                    || [local_name!("i"), local_name!("em"), local_name!("cite")].contains(&tag);
                let is_block = is_block(self.doc, id);
                if is_block {
                    self.start_paragraph();
                }
                for child in &self.doc.node(id).children {
                    self.read(*child, italic);
                }
                if is_block {
                    self.start_paragraph();
                }
            }
            _ => {}
        }
    }

    fn push(&mut self, text: &str, italic: bool) {
        let paragraph = self.out.last_mut().expect("one was started");
        let mut ends_in_space = paragraph.last().is_none_or(|r| r.text.ends_with(' '));
        let mut kept = String::new();
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                if !ends_in_space {
                    kept.push(' ');
                }
                ends_in_space = true;
            } else {
                kept.push(c);
                ends_in_space = false;
            }
        }
        if kept.is_empty() {
            return;
        }
        match paragraph.last_mut().filter(|r| r.italic == italic) {
            Some(run) => run.text.push_str(&kept),
            None => paragraph.push(NoteRun { text: kept, italic }),
        }
    }
}

fn is_tag(doc: &Document, id: NodeId, tag: &LocalName) -> bool {
    matches!(&doc.node(id).data, NodeData::Element(el) if el.local_name() == tag)
}

fn attr<'a>(doc: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
    let NodeData::Element(el) = &doc.node(id).data else {
        return None;
    };
    let plain = name.rsplit(':').next().unwrap_or(name);
    // A namespaced one is kept with or without its prefix.
    let is_it = |local: &str| local == name || (name.contains(':') && local == plain);
    el.attrs
        .iter()
        .find(|(q, _)| is_it(&q.local))
        .map(|(_, v)| v.as_str())
}

/// Whether an element is a link to one of these ids.
fn leads_back(doc: &Document, id: NodeId, ids: &[String]) -> bool {
    is_tag(doc, id, &local_name!("a"))
        && attr(doc, id, "href")
            .and_then(|href| href.split_once('#'))
            .is_some_and(|(_, to)| ids.iter().any(|id| id == to))
}

/// The empty elements right before and after one.
fn beside(doc: &Document, id: NodeId) -> Vec<NodeId> {
    let siblings = doc
        .node(id)
        .parent
        .map_or(&[][..], |p| &doc.node(p).children[..]);
    let at = siblings.iter().position(|s| *s == id).unwrap_or(0);
    let is_empty = |s: &&NodeId| text_of(doc, **s).trim().is_empty();
    let before = siblings[..at].iter().rev().take_while(is_empty);
    let after = siblings.iter().skip(at + 1).take_while(is_empty);
    before.chain(after).copied().collect()
}

/// What an ordered list counts an item as.
fn number_in_list(doc: &Document, id: NodeId) -> Option<i32> {
    let list = doc
        .node(id)
        .parent
        .filter(|_| is_tag(doc, id, &local_name!("li")))?;
    let start = attr(doc, list, "start")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(1);
    let items = doc
        .node(list)
        .children
        .iter()
        .filter(|c| is_tag(doc, **c, &local_name!("li")));
    Some(start + items.take_while(|c| **c != id).count() as i32)
}

fn is_block(doc: &Document, id: NodeId) -> bool {
    const BLOCKS: [&str; 17] = [
        "p",
        "li",
        "div",
        "aside",
        "dd",
        "dt",
        "td",
        "section",
        "blockquote",
        "body",
        "article",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
    ];
    matches!(&doc.node(id).data, NodeData::Element(el) if BLOCKS.contains(&&**el.local_name()))
}

fn block_of(doc: &Document, id: NodeId) -> Option<NodeId> {
    let mut at = id;
    while !is_block(doc, at) {
        at = doc.node(at).parent?;
    }
    Some(at)
}

/// The elements after one, in the same parent.
fn following(doc: &Document, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let siblings = doc
        .node(id)
        .parent
        .map_or(&[][..], |p| &doc.node(p).children[..]);
    let after = siblings
        .iter()
        .skip_while(move |s| **s != id)
        .skip(1)
        .copied();
    after.filter(|s| matches!(doc.node(*s).data, NodeData::Element(_)))
}

fn text_of(doc: &Document, id: NodeId) -> String {
    doc.descendants(id)
        .filter_map(|n| match &doc.node(n).data {
            NodeData::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// A number or sign as a book writes it: "[12]", "12.", "*".
fn label_of(text: &str) -> String {
    let is_around = |c: char| c.is_whitespace() || "[](){}.,:".contains(c);
    text.trim_matches(is_around).to_string()
}

fn is_number_or_sign(label: &str) -> bool {
    let count = label.chars().count();
    let all = |test: fn(char) -> bool| label.chars().all(test);
    match () {
        _ if all(|c| c.is_ascii_digit()) => count <= 4,
        _ if all(|c| "*\u{2217}\u{2020}\u{2021}\u{a7}\u{b6}#\u{2016}".contains(c)) => count <= 4,
        _ if all(|c| "ivxlc".contains(c)) => count <= 6,
        _ => count == 1 && all(|c| c.is_ascii_lowercase()),
    }
}

/// Whether text starts with a label, and not with a longer one.
fn starts_with(text: &str, label: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || "[({".contains(c));
    let Some(rest) = text.strip_prefix(label) else {
        return false;
    };
    let is_number = label.ends_with(|c: char| c.is_ascii_digit());
    !(is_number && rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// Whether a paragraph starts with a number and a stop, as a note does.
fn starts_a_note(text: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || "[(".contains(c));
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    (1..=4).contains(&digits) && text[digits..].starts_with(['.', ')', ']', ' '])
}

/// Takes the note's own number off, with what stands around it.
fn strip_label(paragraph: &mut Vec<NoteRun>, label: &str) {
    let text: String = paragraph.iter().map(|r| r.text.as_str()).collect();
    let is_around = |c: char| c.is_whitespace() || "[](){}.:".contains(c);
    let rest = match starts_with(&text, label) {
        true => text.trim_start_matches(is_around)[label.len()..].trim_start_matches(is_around),
        // With the number gone as part of the link back, its stop is left.
        false => text.trim_start_matches(|c: char| c.is_whitespace() || "].):".contains(c)),
    };
    let mut cut = text.len() - rest.len();
    while cut > 0 && !paragraph.is_empty() {
        let first = &mut paragraph[0];
        if first.text.len() > cut {
            first.text.drain(..cut);
            break;
        }
        cut -= first.text.len();
        paragraph.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{links, parse_xhtml};
    use super::*;

    /// What the first link of a page shows, with `_` around what's italic.
    fn note(body: &str) -> Option<(String, Vec<String>)> {
        let page =
            format!("<html xmlns:epub=\"http://www.idpf.org/2007/ops\"><body>{body}</body></html>");
        let doc = parse_xhtml(page.as_bytes(), "a.xhtml").unwrap();
        let link = &links(&doc)[0];
        let found = note_ref(&doc, link)?;
        let text = note_text(&doc, link.href.split_once('#')?.1, &found)?;
        let write = |r: &NoteRun| {
            if r.italic {
                format!("_{}_", r.text)
            } else {
                r.text.clone()
            }
        };
        Some((
            found.label,
            text.iter().map(|p| p.iter().map(write).collect()).collect(),
        ))
    }

    #[test]
    fn a_note_is_told_from_other_links_by_its_number() {
        let page = "<p>As he says.<sup><a href='#n1' id='r1'>1</a></sup></p>
            <p class='n'><a id='n1'></a><a href='#r1'>1</a>. See <i>Capital</i>,  p. 3.</p>
            <p class='n'>And more.</p><p class='n'><a id='n2'></a>2. Another.</p>";
        let (label, text) = note(page).unwrap();
        assert_eq!(label, "1");
        assert_eq!(text, ["See _Capital_, p. 3.", "And more."]);

        // An index leads to a page, whose text starts with anything.
        assert_eq!(
            note("<p>Marx, <a href='#p5'>5</a></p><p><a id='p5'></a>The working day.</p>"),
            None
        );
        // A number that starts its paragraph is the note's own, and leads back.
        assert_eq!(
            note("<p><a href='#r'>1</a> A note.</p><p>Text <a id='r'>1</a></p>"),
            None
        );
        assert_eq!(
            note("<p>See <a href='#c'>the next part</a></p><p id='c'>The next part.</p>"),
            None
        );
    }

    #[test]
    fn notes_are_found_in_lists_terms_and_asides() {
        let list = "<p>So<a href='#b'>2</a></p><ol><li id='a'>One.</li><li id='b'><p>Two.</p><p>Too.</p></li></ol>";
        assert_eq!(note(list).unwrap().1, ["Two.", "Too."]);
        // Not the one that it says it is.
        assert_eq!(note(&list.replace(">2<", ">7<")), None);

        let term = "<p>So<a href='#f' id='p'>[6]</a></p>
            <dl><dt><a href='#p' id='f'>[6]</a></dt><dd><p>A term.</p></dd><dt>[7]</dt><dd>Next.</dd></dl>";
        assert_eq!(note(term).unwrap(), ("6".into(), vec!["A term.".into()]));

        let aside = "<p>So<a epub:type='noteref' href='#f'>note</a></p><aside id='f'><p>Said aside.</p></aside>";
        assert_eq!(
            note(aside).unwrap(),
            ("note".into(), vec!["Said aside.".into()])
        );
    }

    #[test]
    fn text_keeps_its_paragraphs() {
        let page = "<html><head><title>T</title></head><body><p>One\n  <i>two</i><br/>three.</p><p>Four.</p></body></html>";
        let doc = parse_xhtml(page.as_bytes(), "a.xhtml").unwrap();
        assert_eq!(text_between(&doc, 0, 1000), "One two three.\n\nFour.");
        let whole = super::super::locator_text(&doc);
        let at = whole.find("two").unwrap() as u32;
        assert_eq!(text_between(&doc, at, at + 9), "two three.");
    }

    #[test]
    fn a_link_back_from_the_end_is_not_part_of_the_note() {
        let page = "<p>Meth<a href='#n'><sup>1</sup></a> <a id='r'></a> and so on</p>
            <p id='n'>1. A drug. <a href='#r'><em>(back to text)</em></a></p>";
        assert_eq!(note(page).unwrap().1, ["A drug."]);
    }
}
