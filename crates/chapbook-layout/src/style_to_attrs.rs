//! The `ComputedValues` → cosmic-text mapping, in one place.
//!
//! Supported subset (everything else falls back, documented here):
//! family (the first in the list that's installed), weight, italic
//! (oblique ≈ italic), size, color, line height, text-align, letter-spacing.
//! Unsupported → fallback: `font-stretch` → normal; `word-spacing` → none.
//! What changes the text itself (`text-transform`, small capitals, white
//! space) is `crate::text_style`'s.

use std::collections::HashSet;

use cosmic_text::{
    Align, Attrs, Color as CosmicColor, Family, FontSystem, Metrics, Style as CosmicStyle,
    TextDecoration, UnderlineStyle, Weight,
};
use style::color::AbsoluteColor;
use style::properties::ComputedValues;
use style::values::computed::font::{GenericFontFamily, SingleFontFamily};

use chapbook_core::Rgba;

/// Font size in CSS px, clamped positive (cosmic-text asserts nonzero
/// metrics; `font-size: 0` appears in real-world book CSS).
pub fn font_size_px(style: &ComputedValues) -> f32 {
    style.get_font().font_size.used_size.0.px().max(0.5)
}

/// Used line height in CSS px for a block's inline content, clamped
/// positive (`line-height: 0` appears in the wild — decorative blocks in
/// Standard Ebooks CSS — and cosmic-text asserts against it).
pub fn line_height_px(style: &ComputedValues) -> f32 {
    use style::values::generics::font::LineHeight;
    let font_size = font_size_px(style);
    let lh = match style.get_font().line_height {
        LineHeight::Normal => font_size * 1.2,
        LineHeight::Number(n) => font_size * n.0,
        LineHeight::Length(l) => l.0.px(),
    };
    lh.max(0.5)
}

/// Computed color as non-premultiplied sRGB.
pub fn rgba(color: &AbsoluteColor) -> Rgba {
    let srgb = color.to_color_space(style::color::ColorSpace::Srgb);
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgba::new(
        c(srgb.components.0),
        c(srgb.components.1),
        c(srgb.components.2),
        c(srgb.alpha),
    )
}

pub fn text_color(style: &ComputedValues) -> Rgba {
    rgba(&style.get_inherited_text().color)
}

/// The families a font system has, lowercased.
pub struct Installed(HashSet<String>);

impl Installed {
    pub fn of(fonts: &FontSystem) -> Installed {
        let families = fonts.db().faces().flat_map(|f| f.families.iter());
        Installed(families.map(|(name, _)| name.to_lowercase()).collect())
    }

    /// The first family of a list that's there, as CSS has it. When none is,
    /// a sans-serif the book names is still better answered by another than
    /// by a serif.
    fn choose<'a>(&self, style: &'a ComputedValues) -> Family<'a> {
        const SANS: [&str; 12] = [
            "arial",
            "helvetica",
            "verdana",
            "tahoma",
            "trebuchet",
            "calibri",
            "futura",
            "gill sans",
            "myriad",
            "sans",
            "avenir",
            "frutiger",
        ];
        const MONO: [&str; 5] = ["courier", "consolas", "monaco", "mono", "menlo"];
        let like = style
            .get_font()
            .font_family
            .families
            .iter()
            .find_map(|family| {
                let SingleFontFamily::FamilyName(name) = family else {
                    return None;
                };
                let name = name.name.to_lowercase();
                let is_like = |known: &[&str]| known.iter().any(|k| name.contains(k));
                match () {
                    _ if is_like(&MONO) => Some(Family::Monospace),
                    _ if is_like(&SANS) => Some(Family::SansSerif),
                    _ => None,
                }
            });
        for family in style.get_font().font_family.families.iter() {
            match family {
                SingleFontFamily::FamilyName(name) => {
                    if self.0.contains(&name.name.to_lowercase()) {
                        return Family::Name(&name.name);
                    }
                }
                SingleFontFamily::Generic(generic) => match generic {
                    GenericFontFamily::SansSerif | GenericFontFamily::SystemUi => {
                        return Family::SansSerif
                    }
                    GenericFontFamily::Monospace => return Family::Monospace,
                    GenericFontFamily::Cursive => return Family::Cursive,
                    GenericFontFamily::Fantasy => return Family::Fantasy,
                    GenericFontFamily::Serif => return Family::Serif,
                    _ => {}
                },
            }
        }
        like.unwrap_or(Family::Serif)
    }
}

/// cosmic-text `Attrs` for a styled inline run. `metadata` is the span index
/// the layout uses to map glyphs back to their source run. A run in a line of
/// another size says its own, times `scale`; the line is never lower for it
/// than `strut`, its block's line height.
pub fn attrs_for<'a>(
    style: &'a ComputedValues,
    metadata: usize,
    scale: f32,
    strut: f32,
    installed: &Installed,
) -> Attrs<'a> {
    let font = style.get_font();
    let family = installed.choose(style);

    let weight = Weight(font.font_weight.value().round() as u16);
    let style_flag = if font.font_style == style::values::computed::font::FontStyle::NORMAL {
        CosmicStyle::Normal
    } else {
        CosmicStyle::Italic
    };
    let color = text_color(style);

    let mut attrs = Attrs::new()
        .family(family)
        .weight(weight)
        .style(style_flag)
        .color(CosmicColor::rgba(color.r, color.g, color.b, color.a))
        .metadata(metadata)
        .metrics(Metrics {
            font_size: (font_size_px(style) * scale).max(0.5),
            line_height: line_height_px(style).max(strut),
        });

    // text-decoration-line → cosmic-text decorations (underline offsets and
    // thickness come from the font at shaping time).
    use style::values::specified::text::TextDecorationLine;
    let deco = style.get_text().text_decoration_line;
    let mut td = TextDecoration::new();
    if deco.contains(TextDecorationLine::UNDERLINE) {
        td.underline = UnderlineStyle::Single;
    }
    if deco.contains(TextDecorationLine::LINE_THROUGH) {
        td.strikethrough = true;
    }
    attrs.text_decoration = td;

    // letter-spacing: computed px → cosmic-text EM-unit tracking.
    let tracking_px = letter_spacing_px(style);
    if tracking_px != 0.0 {
        let size = font_size_px(style);
        attrs.letter_spacing_opt = Some(cosmic_text::LetterSpacing(tracking_px / size));
    }
    attrs
}

fn letter_spacing_px(style: &ComputedValues) -> f32 {
    // Computed letter-spacing is a LengthPercentage; percentages are
    // font-size-relative and resolved against it.
    let font_size = app_units::Au::from_f64_px(font_size_px(style) as f64);
    style
        .get_inherited_text()
        .letter_spacing
        .0
        .to_used_value(font_size)
        .to_f64_px() as f32
}

/// Buffer alignment from computed text-align, resolved against the inline
/// base direction.
///
/// `start` and `end` are *logical*, so they depend on `direction` — and
/// `start` is the initial value, which means getting this wrong left every
/// Hebrew and Arabic paragraph in the corpus flush against the wrong
/// margin. It did: `Start` used to map unconditionally to `Align::Left`.
///
/// One narrower thing this still does not fix. cosmic-text resolves the
/// bidi *base level* per line from the first strong character, and 0.19
/// offers no way to state it, so a paragraph declared `dir="rtl"` whose
/// first word is Latin reorders as if it were LTR while aligning right.
/// Declared direction wins the alignment; the reordering is still a guess.
/// `bidi_base_level_comes_from_the_text_not_the_declaration` in
/// `tests/bidi.rs` pins that as known behaviour rather than a surprise.
pub fn align_for(style: &ComputedValues) -> Option<Align> {
    use style::properties::longhands::direction::computed_value::T as Direction;
    use style::values::computed::text::TextAlign;

    let rtl = style.clone_direction() == Direction::Rtl;
    match style.clone_text_align() {
        TextAlign::Left | TextAlign::MozLeft => Some(Align::Left),
        TextAlign::Right | TextAlign::MozRight => Some(Align::Right),
        TextAlign::Start if rtl => Some(Align::Right),
        TextAlign::Start => Some(Align::Left),
        TextAlign::End if rtl => Some(Align::Left),
        TextAlign::End => Some(Align::Right),
        TextAlign::Center | TextAlign::MozCenter => Some(Align::Center),
        TextAlign::Justify => Some(Align::Justified),
    }
}
