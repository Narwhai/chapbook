//! Box-tree construction: styled DOM → block boxes and inline formatting
//! contexts, per CSS 2.1 §9.2 (anonymous block boxes wrap inline runs that
//! have block siblings).
//!
//! v1 degradations, per ARCHITECTURE.md: positioning is ignored; floats lay
//! out for real (see `paginate`). An image as tall as a few lines stands in
//! its line when there is text beside it, and gets a block of its own
//! otherwise, however deep in inline elements it is. `::before`/`::after` emit string, `attr()`, and quote content
//! (`counter()`/`counters()` and images in `content` are skipped).

use std::collections::HashMap;

use style::properties::ComputedValues;
use style::selector_parser::PseudoElement;
use style::servo_arc::Arc as ServoArc;

use crate::dom::{Document, NodeData, NodeId};
use chapbook_paint::ImageStore;

use crate::fragmentation::FragStyle;

/// A block-level box. Its content is either more blocks or one inline
/// formatting context (the classic simplification: mixed content is
/// normalized with anonymous blocks).
pub struct BlockBox {
    /// The generating element; anonymous boxes borrow their parent's node.
    pub node: NodeId,
    pub style: ServoArc<ComputedValues>,
    pub frag: FragStyle,
    /// True for generated anonymous boxes (no own margins/padding/breaks).
    pub anonymous: bool,
    /// On an anonymous box: it is the container's first in-flow content,
    /// so the container's `text-indent` applies to its first line (floats
    /// are out of flow and do not consume the indent).
    pub indent_first: bool,
    /// A list item's number or bullet, on the box with its first line.
    pub marker: Option<Marker>,
    pub kind: BlockKind,
}

/// What a list item is marked with.
pub struct Marker {
    pub content: InlineContent,
    /// `list-style-position: inside`: part of the text, and not beside it.
    pub is_inside: bool,
}

pub enum BlockKind {
    Container(Vec<BlockBox>),
    Inline(InlineContent),
    /// A replaced image block.
    Image(ImageSize),
    /// A horizontal rule.
    Rule,
    /// A real table grid (see `crate::table`).
    Table(Box<crate::table::TableBox>),
    /// A natively laid-out block `<math>` (see `crate::mathml`).
    #[cfg(feature = "mathml")]
    Math(std::sync::Arc<crate::mathml::PreparedMath>),
}

/// One inline formatting context: styled text runs in document order, with
/// whitespace already collapsed and per-char locator offsets retained.
#[derive(Default, Clone)]
pub struct InlineContent {
    pub runs: Vec<InlineRun>,
}

#[derive(Clone)]
pub struct InlineRun {
    pub text: String,
    /// Locator-text char offset for each char of `text` (same length in
    /// chars). Markers and other generated chars repeat their element's
    /// offset.
    pub offsets: Vec<u32>,
    pub style: ServoArc<ComputedValues>,
    /// What the style's font size is multiplied by: capitals that stand in
    /// for small ones are smaller than the rest.
    pub scale: f32,
    /// How far it is raised over the line's baseline, in CSS px.
    pub rise: f32,
    /// An image or formula that stands in the line. `text` is then one
    /// character as wide as that, which isn't painted.
    pub inset: Option<Inset>,
}

/// What stands in a line in place of text, in CSS px: how wide it is, and
/// how far it goes over and under its own baseline.
#[derive(Clone)]
pub struct Inset {
    pub width: f32,
    pub over: f32,
    pub under: f32,
    pub kind: InsetKind,
}

#[derive(Clone)]
pub enum InsetKind {
    Image {
        tag: u64,
    },
    #[cfg(feature = "mathml")]
    Math(std::sync::Arc<crate::mathml::PreparedMath>),
}

/// What an image says about its size: how many pixels it has, and what its
/// `width` and `height` attributes ask for.
#[derive(Clone, Copy)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
    pub asked: (Option<f32>, Option<f32>),
}

impl InlineRun {
    pub fn new(style: ServoArc<ComputedValues>) -> Self {
        InlineRun {
            text: String::new(),
            offsets: Vec::new(),
            style,
            scale: 1.0,
            rise: 0.0,
            inset: None,
        }
    }

    /// Text that isn't the book's: all of it is at its element's offset.
    pub fn generated(text: String, offset: u32, style: ServoArc<ComputedValues>) -> Self {
        InlineRun {
            offsets: vec![offset; text.chars().count()],
            text,
            ..InlineRun::new(style)
        }
    }
}

impl InlineContent {
    fn is_empty_or_space(&self) -> bool {
        self.runs.iter().all(|r| r.text.chars().all(|c| c == ' '))
    }

    /// Whether a space that comes next would collapse: after another, and
    /// at the start of a line.
    pub(crate) fn ends_with_space(&self) -> bool {
        self.last_char().is_none_or(|c| matches!(c, ' ' | '\n'))
    }

    pub(crate) fn ends_in_word(&self) -> bool {
        self.last_char().is_some_and(char::is_alphanumeric)
    }

    fn last_char(&self) -> Option<char> {
        self.runs.last().and_then(|r| r.text.chars().next_back())
    }

    /// Takes the first letter off, with the punctuation around it, as
    /// `::first-letter` means it. What it was and where.
    fn take_first_letter(&mut self) -> Option<(String, Vec<u32>)> {
        let is_mark = |c: char| !c.is_alphanumeric() && !c.is_whitespace() && c != '\u{AD}';
        let (mut letter, mut offsets) = (String::new(), Vec::new());
        let mut has_letter = false;
        let mut left = self.clone();
        'runs: for run in &mut left.runs {
            if run.inset.is_some() {
                break;
            }
            while let Some(ch) = run.text.chars().next() {
                let takes = match has_letter {
                    true => is_mark(ch),
                    false => is_mark(ch) || ch.is_alphanumeric() || letter.is_empty(),
                };
                if !takes {
                    break 'runs;
                }
                has_letter |= ch.is_alphanumeric();
                run.text.remove(0);
                let offset = run.offsets.remove(0);
                if !ch.is_whitespace() {
                    letter.push(ch);
                    offsets.push(offset);
                }
            }
        }
        if !has_letter {
            return None;
        }
        left.runs.retain(|r| !r.text.is_empty());
        *self = left;
        Some((letter, offsets))
    }

    /// Drop leading collapsible spaces (used when re-shaping the remainder
    /// of a split IFC: the line break consumed them).
    pub(crate) fn trim_leading_space(&mut self) {
        while let Some(run) = self.runs.first_mut() {
            let trimmed = run.text.trim_start_matches(' ').len();
            let removed_chars =
                run.text.chars().count() - run.text[run.text.len() - trimmed..].chars().count();
            if removed_chars > 0 {
                run.text = run.text[run.text.len() - trimmed..].to_string();
                run.offsets.drain(..removed_chars);
            }
            if run.text.is_empty() {
                self.runs.remove(0);
            } else {
                break;
            }
        }
    }

    fn trim_trailing_space(&mut self) {
        while let Some(run) = self.runs.last_mut() {
            if run.text.ends_with(' ') {
                run.text.pop();
                run.offsets.pop();
            }
            if run.text.is_empty() {
                self.runs.pop();
            } else if !run.text.ends_with(' ') {
                break;
            }
        }
    }
}

pub struct BoxTreeInput<'a> {
    pub doc: &'a Document,
    pub frag: &'a HashMap<NodeId, FragStyle>,
    /// Node → locator-text offset (from `crate::dom::locator_offsets`).
    pub locator: &'a HashMap<NodeId, u32>,
    /// Decoded images keyed by node tag (from `crate::collect_images`).
    pub images: &'a ImageStore,
    /// Formulas laid out by formulary (from `crate::mathml::prepare`).
    #[cfg(feature = "mathml")]
    pub math: &'a crate::mathml::MathStore,
    /// CSS quote nesting depth for `open-quote`/`close-quote` content,
    /// advanced in document order as the box tree is walked.
    pub quote_depth: std::cell::Cell<usize>,
}

/// Build the box tree from the `<body>` element. Returns `None` when there
/// is no body or everything is `display: none`.
pub fn build_box_tree(input: &BoxTreeInput) -> Option<BlockBox> {
    let doc = input.doc;
    let html = doc.document_element()?;
    let body = doc
        .node(html)
        .children
        .iter()
        .copied()
        .find(|id| doc.is_html_element(*id, &markup5ever::local_name!("body")))?;
    let style = doc.primary_styles(body)?;
    if display_of(&style) == DisplayClass::None {
        return None;
    }
    Some(build_block(input, body, style))
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum DisplayClass {
    None,
    /// block, list-item, and the block-degraded display types (tables).
    Block,
    ListItem,
    /// inline, inline-block (v1: treated as inline text context).
    Inline,
}

pub fn display_of(style: &ComputedValues) -> DisplayClass {
    use style::values::specified::box_::DisplayOutside;
    let display = style.get_box().display;
    if display.is_none() {
        return DisplayClass::None;
    }
    match display.outside() {
        DisplayOutside::Inline => DisplayClass::Inline,
        _ => {
            if display.is_list_item() {
                DisplayClass::ListItem
            } else {
                DisplayClass::Block
            }
        }
    }
}

fn build_block(input: &BoxTreeInput, node: NodeId, style: ServoArc<ComputedValues>) -> BlockBox {
    let doc = input.doc;
    let frag = input.frag.get(&node).copied().unwrap_or_default();

    // Table elements get the real grid treatment.
    if style.get_box().display.inside() == style::values::specified::box_::DisplayInside::Table {
        if let Some(table) = crate::table::build_table(input, node) {
            return BlockBox {
                node,
                style,
                frag,
                anonymous: false,
                indent_first: false,
                marker: None,
                kind: BlockKind::Table(Box::new(table)),
            };
        }
        // Cell-less table: fall through to ordinary block handling.
    }

    // Determine content model: anything that can't be in a line → container.
    let has_block_child = doc
        .node(node)
        .children
        .iter()
        .any(|child| breaks_line(input, *child, &style));

    let mut kind = if has_block_child {
        let mut children = Vec::new();
        let mut pending_inline = InlineContent::default();
        collect_container(
            input,
            node,
            &style,
            0.0,
            &mut children,
            &mut pending_inline,
            node,
        );
        flush_anonymous(input, &mut children, &mut pending_inline, node, &style);
        // The container's text-indent belongs to its first in-flow line
        // box: mark the first non-floated child if it is an anonymous
        // inline (a hoisted floated image does not consume the indent).
        if let Some(first) = first_in_flow(&mut children) {
            first.indent_first |= first.anonymous;
        }
        BlockKind::Container(children)
    } else {
        let mut inline = InlineContent::default();
        push_generated(&mut inline, input, node, PseudoElement::Before);
        collect_inline(input, node, &style, 0.0, &mut inline);
        push_generated(&mut inline, input, node, PseudoElement::After);
        inline.trim_trailing_space();
        if frag.hyphens_auto {
            crate::hyphenate::apply(&mut inline);
        }
        BlockKind::Inline(inline)
    };
    if let Some(letter) = doc.pseudo_styles(node, PseudoElement::FirstLetter) {
        kind = with_first_letter(kind, node, &style, letter);
    }

    let mut block = BlockBox {
        node,
        frag,
        anonymous: false,
        indent_first: false,
        marker: None,
        kind,
        style,
    };
    if display_of(&block.style) == DisplayClass::ListItem {
        if let Some(marker) = marker_of(input, node, &block.style) {
            mark(&mut block, marker);
        }
    }
    block
}

/// Whether an element can't be in a line of text, so that its parent is
/// made of blocks: it's one itself, or has one in it.
fn breaks_line(input: &BoxTreeInput, node: NodeId, parent: &ComputedValues) -> bool {
    let doc = input.doc;
    let NodeData::Element(_) = &doc.node(node).data else {
        return false;
    };
    let Some(style) = doc.primary_styles(node) else {
        return false;
    };
    match display_of(&style) {
        DisplayClass::None => false,
        _ if replaced_kind(input, node).is_some() => {
            inset_of(input, node, &style, parent).is_none()
        }
        DisplayClass::Block | DisplayClass::ListItem => true,
        DisplayClass::Inline => doc
            .node(node)
            .children
            .iter()
            .any(|child| breaks_line(input, *child, &style)),
    }
}

/// Whether there's a block-level element somewhere in an inline one.
pub(crate) fn has_block_inside(input: &BoxTreeInput, node: NodeId) -> bool {
    let doc = input.doc;
    doc.descendants(node).filter(|id| *id != node).any(|id| {
        matches!(&doc.node(id).data, NodeData::Element(_))
            && doc.primary_styles(id).is_some_and(|s| {
                !matches!(display_of(&s), DisplayClass::Inline | DisplayClass::None)
            })
    })
}

/// An image or a formula that belongs in its line: not floated, with text
/// beside it, and an image no taller than a few lines.
fn inset_of(
    input: &BoxTreeInput,
    node: NodeId,
    style: &ComputedValues,
    parent: &ComputedValues,
) -> Option<Inset> {
    use crate::paginate::image_size;
    let kind = replaced_kind(input, node)?;
    let is_inline =
        style.get_box().display.outside() == style::values::specified::box_::DisplayOutside::Inline;
    if style.get_box().float.is_floating() || !is_inline {
        return None;
    }
    let tag = crate::dom::node_tag(node);
    match kind {
        ReplacedKind::Rule => None,
        ReplacedKind::Image => {
            let size = natural_size(input, node)?;
            let line = crate::style_to_attrs::line_height_px(parent);
            // A share of the page's width can't be known here, and makes it large.
            let (width, height) = image_size(style, &size, None, f32::INFINITY)?;
            (height <= line * 2.5 && width <= line * 12.0 && has_text_beside(input, node))
                .then_some(Inset {
                    width,
                    over: height,
                    under: 0.0,
                    kind: InsetKind::Image { tag },
                })
        }
        #[cfg(feature = "mathml")]
        ReplacedKind::Math => {
            let math = input.math.get(tag)?;
            (!math.is_block && has_text_beside(input, node)).then(|| Inset {
                width: math.width,
                over: math.ascent,
                under: math.descent,
                kind: InsetKind::Math(math.clone()),
            })
        }
    }
}

/// Whether an element's lines have text in them too. What's in a block
/// beside it is in lines of its own.
fn has_text_beside(input: &BoxTreeInput, node: NodeId) -> bool {
    let doc = input.doc;
    let is_inline = |id: NodeId| {
        doc.primary_styles(id)
            .is_some_and(|s| display_of(&s) == DisplayClass::Inline)
    };
    let mut block = node;
    while let Some(parent) = doc.node(block).parent {
        block = parent;
        if !is_inline(block) {
            break;
        }
    }
    let mut left: Vec<NodeId> = doc.node(block).children.clone();
    while let Some(id) = left.pop() {
        // What a drawing or a formula says itself isn't beside it.
        if id == node {
            continue;
        }
        match &doc.node(id).data {
            NodeData::Text(text) if text.chars().any(|c| !c.is_whitespace()) => return true,
            NodeData::Element(_) if is_inline(id) => {
                left.extend(doc.node(id).children.iter().copied())
            }
            _ => {}
        }
    }
    false
}

fn natural_size(input: &BoxTreeInput, node: NodeId) -> Option<ImageSize> {
    let (width, height) = input.images.dims(crate::dom::node_tag(node))?;
    let asked = |name: &str| match &input.doc.node(node).data {
        NodeData::Element(el) => {
            let value = el
                .attrs
                .iter()
                .find(|(q, _)| &*q.local == name)
                .map(|(_, v)| v.trim())?;
            value
                .trim_end_matches("px")
                .parse::<f32>()
                .ok()
                .filter(|v| *v > 0.0)
        }
        _ => None,
    };
    let asked = (asked("width"), asked("height"));
    Some(ImageSize {
        width,
        height,
        asked,
    })
}

/// The first box that isn't floated.
fn first_in_flow(children: &mut [BlockBox]) -> Option<&mut BlockBox> {
    children
        .iter_mut()
        .find(|c| c.anonymous || !c.style.get_box().float.is_floating())
}

/// Gives a block's first letter its own style, and its own box if it floats
/// beside the lines that follow.
fn with_first_letter(
    kind: BlockKind,
    node: NodeId,
    style: &ServoArc<ComputedValues>,
    letter: ServoArc<ComputedValues>,
) -> BlockKind {
    let is_floating = letter.get_box().float.is_floating();
    let split = |inline: &mut InlineContent| {
        let (text, offsets) = inline.take_first_letter()?;
        let mut taken = InlineContent::default();
        crate::text_style::push_styled(&mut taken, &text, &offsets, &letter, 0.0);
        if is_floating {
            return Some(taken);
        }
        inline.runs.splice(0..0, taken.runs);
        None
    };
    let plain =
        |inline: InlineContent, style: &ServoArc<ComputedValues>, anonymous: bool| BlockBox {
            node,
            style: style.clone(),
            frag: FragStyle::default(),
            anonymous,
            indent_first: anonymous,
            marker: None,
            kind: BlockKind::Inline(inline),
        };
    match kind {
        BlockKind::Inline(mut inline) => match split(&mut inline) {
            Some(first) => BlockKind::Container(vec![
                plain(first, &letter, false),
                plain(inline, style, true),
            ]),
            None => BlockKind::Inline(inline),
        },
        BlockKind::Container(mut children) => {
            let at = children
                .iter()
                .position(|c| c.anonymous || !c.style.get_box().float.is_floating());
            if let Some(at) = at.filter(|at| children[*at].anonymous) {
                if let BlockKind::Inline(inline) = &mut children[at].kind {
                    if let Some(first) = split(inline) {
                        children.insert(at, plain(first, &letter, false));
                    }
                }
            }
            BlockKind::Container(children)
        }
        other => other,
    }
}

/// Puts a list item's marker on the box with its first line.
fn mark(block: &mut BlockBox, marker: Marker) {
    match &mut block.kind {
        BlockKind::Container(children) => {
            if let Some(first) = first_in_flow(children) {
                mark(first, marker);
            }
        }
        BlockKind::Inline(_) if block.marker.is_none() => block.marker = Some(marker),
        _ => {}
    }
}

/// Walk `node`'s children building block children, wrapping inline runs
/// between them into anonymous blocks.
fn collect_container(
    input: &BoxTreeInput,
    node: NodeId,
    inherited_style: &ServoArc<ComputedValues>,
    rise: f32,
    children: &mut Vec<BlockBox>,
    pending_inline: &mut InlineContent,
    anon_node: NodeId,
) {
    let doc = input.doc;
    for child in &doc.node(node).children {
        match &doc.node(*child).data {
            NodeData::Text(text) => {
                crate::text_style::append(
                    pending_inline,
                    text,
                    input.locator.get(child).copied().unwrap_or(0),
                    inherited_style,
                    rise,
                );
            }
            NodeData::Element(_) => {
                let Some(style) = doc.primary_styles(*child) else {
                    continue;
                };
                let is_block = breaks_line(input, *child, inherited_style);
                if is_block && replaced_kind(input, *child).is_some() {
                    if let Some(replaced) = replaced_block(input, *child, &style) {
                        flush_anonymous(
                            input,
                            children,
                            pending_inline,
                            anon_node,
                            inherited_style,
                        );
                        children.push(replaced);
                        continue;
                    }
                }
                match display_of(&style) {
                    DisplayClass::None => {}
                    // An inline element with a block in it: what's before,
                    // the block, and what's after, each in its style.
                    DisplayClass::Inline if is_block => {
                        let rise = rise + crate::text_style::rise_px(&style, inherited_style, None);
                        push_generated(pending_inline, input, *child, PseudoElement::Before);
                        collect_container(
                            input,
                            *child,
                            &style,
                            rise,
                            children,
                            pending_inline,
                            anon_node,
                        );
                        push_generated(pending_inline, input, *child, PseudoElement::After);
                    }
                    DisplayClass::Inline => {
                        collect_inline_element(
                            input,
                            *child,
                            inherited_style,
                            style,
                            rise,
                            pending_inline,
                        );
                    }
                    DisplayClass::Block | DisplayClass::ListItem => {
                        flush_anonymous(
                            input,
                            children,
                            pending_inline,
                            anon_node,
                            inherited_style,
                        );
                        children.push(build_block(input, *child, style));
                    }
                }
            }
            _ => {}
        }
    }
}

fn flush_anonymous(
    input: &BoxTreeInput,
    children: &mut Vec<BlockBox>,
    pending: &mut InlineContent,
    node: NodeId,
    style: &ServoArc<ComputedValues>,
) {
    let mut inline = std::mem::take(pending);
    inline.trim_trailing_space();
    if inline.is_empty_or_space() {
        return;
    }
    // Anonymous boxes carry no fragmentation style of their own, but the
    // inherited hyphenation setting of the wrapping element still applies.
    if input.frag.get(&node).is_some_and(|f| f.hyphens_auto) {
        crate::hyphenate::apply(&mut inline);
    }
    children.push(BlockBox {
        node,
        style: style.clone(),
        frag: FragStyle::default(),
        anonymous: true,
        indent_first: false,
        marker: None,
        kind: BlockKind::Inline(inline),
    });
}

/// Collect the inline content of `node` (its children, not itself).
pub(crate) fn collect_inline(
    input: &BoxTreeInput,
    node: NodeId,
    style: &ServoArc<ComputedValues>,
    rise: f32,
    out: &mut InlineContent,
) {
    let doc = input.doc;
    for child in &doc.node(node).children {
        match &doc.node(*child).data {
            NodeData::Text(text) => {
                let start = input.locator.get(child).copied().unwrap_or(0);
                crate::text_style::append(out, text, start, style, rise);
            }
            NodeData::Element(_) => {
                let Some(child_style) = doc.primary_styles(*child) else {
                    continue;
                };
                if display_of(&child_style) != DisplayClass::None {
                    collect_inline_element(input, *child, style, child_style, rise, out);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn collect_inline_element(
    input: &BoxTreeInput,
    node: NodeId,
    parent: &ServoArc<ComputedValues>,
    style: ServoArc<ComputedValues>,
    rise: f32,
    out: &mut InlineContent,
) {
    let offset = input.locator.get(&node).copied().unwrap_or(0);
    if input
        .doc
        .is_html_element(node, &markup5ever::local_name!("br"))
    {
        // Forced line break: encoded as '\n', which cosmic-text treats as a
        // hard line boundary within the buffer.
        out.runs
            .push(InlineRun::generated("\n".into(), offset, style));
        return;
    }
    if let Some(inset) = inset_of(input, node, &style, parent) {
        let height = matches!(inset.kind, InsetKind::Image { .. }).then_some(inset.over);
        let rise = rise + crate::text_style::rise_px(&style, parent, height);
        // A no-break space, stretched to its width when it's shaped.
        out.runs.push(InlineRun {
            rise,
            inset: Some(inset),
            ..InlineRun::generated("\u{A0}".into(), offset, style)
        });
        return;
    }
    let rise = rise + crate::text_style::rise_px(&style, parent, None);
    push_generated(out, input, node, PseudoElement::Before);
    collect_inline(input, node, &style, rise, out);
    push_generated(out, input, node, PseudoElement::After);
}

/// `::before`/`::after` generated content: string, `attr()`, and quote
/// items (with proper nesting depth, tracked in document order across the
/// box-tree walk). `counter()`/`counters()` need document counter scopes
/// and `url()` images are not text — both are skipped (documented).
/// Generated chars carry their element's locator offset, like list
/// markers — they are presentation, not source text.
fn push_generated(
    out: &mut InlineContent,
    input: &BoxTreeInput,
    node: NodeId,
    pseudo: PseudoElement,
) {
    let Some(style) = input.doc.pseudo_styles(node, pseudo) else {
        return;
    };
    use style::values::generics::counters::{Content, ContentItem};
    let Content::Items(items) = &style.get_counters().content else {
        return;
    };
    let mut text = String::new();
    for item in items.items.iter() {
        match item {
            ContentItem::String(s) => text.push_str(s),
            ContentItem::Attr(attr) => {
                if let NodeData::Element(el) = &input.doc.node(node).data {
                    let name: &str = &attr.attribute;
                    match el.attrs.iter().find(|(q, _)| &*q.local == name) {
                        Some((_, value)) => text.push_str(value),
                        None => text.push_str(&attr.fallback),
                    }
                }
            }
            ContentItem::OpenQuote => {
                let depth = input.quote_depth.get();
                text.push_str(&quote_mark(&style, depth, true));
                input.quote_depth.set(depth + 1);
            }
            ContentItem::CloseQuote => {
                let depth = input.quote_depth.get().saturating_sub(1);
                input.quote_depth.set(depth);
                text.push_str(&quote_mark(&style, depth, false));
            }
            ContentItem::NoOpenQuote => input.quote_depth.set(input.quote_depth.get() + 1),
            ContentItem::NoCloseQuote => input
                .quote_depth
                .set(input.quote_depth.get().saturating_sub(1)),
            _ => {}
        }
    }
    if text.is_empty() {
        return;
    }
    let offset = input.locator.get(&node).copied().unwrap_or(0);
    let offsets = vec![offset; text.chars().count()];
    crate::text_style::push_styled(out, &text, &offsets, &style, 0.0);
}

/// The quote mark for `open-quote`/`close-quote` at `depth`: from the
/// computed `quotes` list, or English typographic quotes for `auto`.
/// Deeper nesting than the list provides repeats the last pair.
fn quote_mark(style: &ComputedValues, depth: usize, open: bool) -> String {
    use style::values::specified::list::Quotes;
    match &style.get_list().quotes {
        Quotes::QuoteList(list) => match list.0.iter().count() {
            0 => String::new(),
            n => {
                let pair = &list.0[depth.min(n - 1)];
                if open {
                    pair.opening.to_string()
                } else {
                    pair.closing.to_string()
                }
            }
        },
        Quotes::Auto => {
            let pairs = [("\u{201C}", "\u{201D}"), ("\u{2018}", "\u{2019}")];
            let (o, c) = pairs[depth.min(1)];
            (if open { o } else { c }).to_string()
        }
    }
}

/// A list item's marker: a bullet, its number, or nothing with
/// `list-style: none`.
fn marker_of(
    input: &BoxTreeInput,
    node: NodeId,
    style: &ServoArc<ComputedValues>,
) -> Option<Marker> {
    use style::counter_style::CounterStyle;
    use style::properties::longhands::list_style_position::computed_value::T as Position;
    let doc = input.doc;
    let parent = doc.node(node).parent;
    let attr = |id: NodeId, name: &str| match &doc.node(id).data {
        NodeData::Element(el) => el
            .attrs
            .iter()
            .find(|(q, _)| &*q.local == name)
            .map(|(_, v)| v.trim().to_string()),
        _ => None,
    };
    let ordered = parent.filter(|p| doc.is_html_element(*p, &markup5ever::local_name!("ol")));
    let list = style.get_list();
    let kind = match &list.list_style_type.0 {
        CounterStyle::None => return None,
        CounterStyle::String(text) => {
            return Some(marker(
                text.to_string(),
                input,
                node,
                style,
                list.list_style_position == Position::Inside,
            ))
        }
        CounterStyle::Name(name) => name.0.to_string(),
        _ => String::new(),
    };
    // `<ol type="a">` is a stylesheet's `lower-alpha`, unless one says more.
    let kind = match ordered
        .and_then(|ol| attr(ol, "type"))
        .filter(|_| kind == "decimal")
        .as_deref()
    {
        Some("a") => "lower-alpha".to_string(),
        Some("A") => "upper-alpha".to_string(),
        Some("i") => "lower-roman".to_string(),
        Some("I") => "upper-roman".to_string(),
        _ => kind,
    };
    let number = || {
        let mut number = ordered
            .and_then(|ol| attr(ol, "start")?.parse().ok())
            .unwrap_or(1);
        for sibling in parent.iter().flat_map(|p| doc.node(*p).children.iter()) {
            let is_item = matches!(&doc.node(*sibling).data, NodeData::Element(_))
                && doc
                    .primary_styles(*sibling)
                    .is_some_and(|s| display_of(&s) == DisplayClass::ListItem);
            if !is_item {
                continue;
            }
            number = attr(*sibling, "value")
                .and_then(|v| v.parse().ok())
                .unwrap_or(number);
            if *sibling == node {
                break;
            }
            number += 1;
        }
        number
    };
    let text = match kind.as_str() {
        "disc" => "\u{2022}\u{2002}".to_string(),
        "circle" => "\u{25E6}\u{2002}".to_string(),
        "square" => "\u{25AA}\u{2002}".to_string(),
        "decimal-leading-zero" => format!("{:02}.\u{A0}", number()),
        "lower-alpha" | "lower-latin" => format!("{}.\u{A0}", alphabetic(number())),
        "upper-alpha" | "upper-latin" => format!("{}.\u{A0}", alphabetic(number()).to_uppercase()),
        "lower-roman" => format!("{}.\u{A0}", roman(number())),
        "upper-roman" => format!("{}.\u{A0}", roman(number()).to_uppercase()),
        _ if ordered.is_some() || kind == "decimal" => format!("{}.\u{A0}", number()),
        _ => "\u{2022}\u{2002}".to_string(),
    };
    Some(marker(
        text,
        input,
        node,
        style,
        list.list_style_position == Position::Inside,
    ))
}

fn marker(
    text: String,
    input: &BoxTreeInput,
    node: NodeId,
    style: &ServoArc<ComputedValues>,
    is_inside: bool,
) -> Marker {
    let offset = input.locator.get(&node).copied().unwrap_or(0);
    let runs = vec![InlineRun::generated(text, offset, style.clone())];
    Marker {
        content: InlineContent { runs },
        is_inside,
    }
}

/// 1 is a, 26 z and 27 aa.
fn alphabetic(mut number: i32) -> String {
    let mut out = Vec::new();
    while number > 0 {
        out.push(b'a' + ((number - 1) % 26) as u8);
        number = (number - 1) / 26;
    }
    out.iter().rev().map(|b| char::from(*b)).collect()
}

fn roman(mut number: i32) -> String {
    if !(1..4000).contains(&number) {
        return number.to_string();
    }
    let numerals = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (value, numeral) in numerals {
        while number >= value {
            out.push_str(numeral);
            number -= value;
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplacedKind {
    Image,
    Rule,
    #[cfg(feature = "mathml")]
    Math,
}

fn replaced_kind(input: &BoxTreeInput, id: NodeId) -> Option<ReplacedKind> {
    let doc = input.doc;
    // A prepared formula wins over the fallback form its node was rewritten
    // into (an `<img>` for altimg, a flattening `<math>` otherwise).
    #[cfg(feature = "mathml")]
    if input.math.contains(crate::dom::node_tag(id)) {
        return Some(ReplacedKind::Math);
    }
    if doc.is_html_element(id, &markup5ever::local_name!("img")) {
        Some(ReplacedKind::Image)
    } else if doc.is_html_element(id, &markup5ever::local_name!("hr")) {
        Some(ReplacedKind::Rule)
    } else if crate::dom::is_svg_root(doc, id)
        && input.images.dims(crate::dom::node_tag(id)).is_some()
    {
        // An inline `<svg>` is replaced only once rasterized; without an
        // entry in the store it keeps flattening to its text as before.
        Some(ReplacedKind::Image)
    } else {
        None
    }
}

/// Build a replaced block for `img`/`hr`/`svg`/`math`. An image missing
/// from the store (unresolvable src, undecodable data) degrades to nothing.
fn replaced_block(
    input: &BoxTreeInput,
    node: NodeId,
    style: &ServoArc<ComputedValues>,
) -> Option<BlockBox> {
    let kind = match replaced_kind(input, node)? {
        ReplacedKind::Rule => BlockKind::Rule,
        ReplacedKind::Image => BlockKind::Image(natural_size(input, node)?),
        #[cfg(feature = "mathml")]
        ReplacedKind::Math => BlockKind::Math(input.math.get(crate::dom::node_tag(node))?.clone()),
    };
    Some(BlockBox {
        node,
        style: style.clone(),
        frag: input.frag.get(&node).copied().unwrap_or_default(),
        anonymous: false,
        indent_first: false,
        marker: None,
        kind,
    })
}
