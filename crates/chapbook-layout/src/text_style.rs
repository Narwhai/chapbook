//! Text as its style has it: white space kept or collapsed, letters transformed, small capitals made
//! of capitals, and how far `vertical-align` raises it. All of it happens before shaping and keeps a
//! locator offset per character, so positions still mean the same text.

use style::properties::ComputedValues;
use style::servo_arc::Arc as ServoArc;
use style::values::computed::LengthPercentage;

use crate::boxtree::{InlineContent, InlineRun};
use crate::style_to_attrs::{font_size_px, line_height_px};

/// How large a capital stands in for a small one.
const SMALL_CAP: f32 = 0.78;

/// Appends a text node's content: `white-space` decides what is kept, `text-transform` and
/// `font-variant-caps` how it looks. `start` is the locator offset of its first character.
pub(crate) fn append(
    out: &mut InlineContent,
    text: &str,
    start: u32,
    style: &ServoArc<ComputedValues>,
    rise: f32,
) {
    use style::properties::longhands::white_space_collapse::computed_value::T as Space;
    let space = style.get_inherited_text().clone_white_space_collapse();
    let keeps_spaces = matches!(space, Space::Preserve | Space::BreakSpaces);
    let keeps_lines = keeps_spaces || space == Space::PreserveBreaks;
    let mut kept = String::new();
    let mut offsets = Vec::new();
    let mut last_space = out.ends_with_space();
    for (ch, offset) in text.chars().zip(start..) {
        let mut push = |ch: char| {
            kept.push(ch);
            offsets.push(offset);
        };
        match ch {
            '\r' if keeps_lines => {}
            '\n' if keeps_lines => {
                push('\n');
                last_space = true;
            }
            '\t' if keeps_spaces => (0..4).for_each(|_| push('\u{A0}')),
            // The shaper drops the plain spaces a line ends or starts with.
            ' ' if keeps_spaces => push('\u{A0}'),
            ' ' | '\t' | '\n' | '\r' | '\x0C' => {
                if !last_space {
                    push(' ');
                }
                last_space = true;
            }
            ch => {
                push(ch);
                last_space = false;
            }
        }
    }
    push_styled(out, &kept, &offsets, style, rise);
}

/// Appends characters that are already what the page shows, but for case and small capitals.
pub(crate) fn push_styled(
    out: &mut InlineContent,
    text: &str,
    offsets: &[u32],
    style: &ServoArc<ComputedValues>,
    rise: f32,
) {
    use style::properties::longhands::font_variant_caps::computed_value::T as Caps;
    use style::values::specified::text::TextTransform;
    let transform = style.get_inherited_text().text_transform;
    let is_small_caps = style.get_font().font_variant_caps == Caps::SmallCaps;
    // In a word already, when its beginning has another style.
    let mut in_word = out.ends_in_word();
    let mut runs: Vec<InlineRun> = Vec::new();
    for (ch, &offset) in text.chars().zip(offsets) {
        let starts_word = ch.is_alphanumeric() && !in_word;
        in_word = ch.is_alphanumeric() || (in_word && matches!(ch, '\'' | '\u{2019}' | '\u{AD}'));
        let is_upper = transform.contains(TextTransform::UPPERCASE)
            || (transform.contains(TextTransform::CAPITALIZE) && starts_word);
        let shown: String = match () {
            _ if is_upper => ch.to_uppercase().collect(),
            _ if transform.contains(TextTransform::LOWERCASE) => ch.to_lowercase().collect(),
            _ => ch.to_string(),
        };
        for ch in shown.chars() {
            let is_small = is_small_caps && ch.is_lowercase();
            let scale = if is_small { SMALL_CAP } else { 1.0 };
            let run = match runs.last_mut() {
                Some(run) if run.scale == scale || ch == ' ' => run,
                _ => {
                    runs.push(InlineRun {
                        scale,
                        rise,
                        ..InlineRun::new(style.clone())
                    });
                    runs.last_mut().expect("just pushed")
                }
            };
            let mut push = |ch: char| {
                run.text.push(ch);
                run.offsets.push(offset);
            };
            if is_small {
                ch.to_uppercase().for_each(&mut push)
            } else {
                push(ch)
            }
        }
    }
    out.runs.append(&mut runs);
}

/// How far `vertical-align` raises an inline box over its parent's baseline, in CSS px. An image has
/// a `height`; text goes by its font size.
pub(crate) fn rise_px(style: &ComputedValues, parent: &ComputedValues, height: Option<f32>) -> f32 {
    use style::values::generics::box_::{BaselineShift, BaselineShiftKeyword as Shift};
    use style::values::specified::box_::AlignmentBaseline;
    // What fonts mostly have over and under the baseline, of their size.
    const OVER: f32 = 0.75;
    const UNDER: f32 = 0.22;
    let (own, outer) = (font_size_px(style), font_size_px(parent));
    let (over, under) = height.map_or((own * OVER, own * UNDER), |h| (h, 0.0));
    let to_top = outer * OVER - over;
    let to_bottom = under - outer * UNDER;
    // Half the height of an "x" over the baseline is where the middle is.
    let to_middle = outer * 0.25 - (over - under) / 2.0;
    let shift = match &style.get_box().baseline_shift {
        BaselineShift::Keyword(Shift::Super) => outer / 3.0,
        BaselineShift::Keyword(Shift::Sub) => -outer / 5.0,
        BaselineShift::Keyword(Shift::Top) => to_top,
        BaselineShift::Keyword(Shift::Bottom) => to_bottom,
        BaselineShift::Keyword(Shift::Center) => to_middle,
        BaselineShift::Length(length) => used(length, line_height_px(style)),
    };
    shift
        + match style.get_box().alignment_baseline {
            AlignmentBaseline::Middle => to_middle,
            AlignmentBaseline::TextTop => to_top,
            AlignmentBaseline::TextBottom => to_bottom,
            _ => 0.0,
        }
}

fn used(length: &LengthPercentage, of: f32) -> f32 {
    length
        .to_used_value(app_units::Au::from_f64_px(f64::from(of)))
        .to_f64_px() as f32
}
