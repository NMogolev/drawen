use std::sync::Arc;
use std::time::Duration;

use drawen_core::{Color, CornerRadii, Insets};
use drawen_render::{
    Easing, FontFamily, FontSize, FontStyle, FontWeight, Gradient, GradientSpace, GradientStop,
    LineHeight, Tracking,
};

use crate::{Border, BorderSides, BoxShadow, FocusStyle};

use super::DssError;
use super::style::{
    AnimationDirection, AnimationFillMode, AnimationIterations, AnimationStyle, DssStyle,
    DssTokens, TransformStyle, TransitionStyle,
};

/// Largest drop-shadow height DSS `elevation` accepts, in logical pixels.
const MAX_ELEVATION: f32 = 64.0;

/// Largest Kawase blur radius DSS `backdrop-blur` / `backdrop-filter: blur()`
/// accepts, in logical pixels. Matches `2^BACKDROP_MAX_PASSES` at 1x scale so
/// every visually distinct pass count remains reachable while bounding extreme
/// inputs.
const MAX_BACKDROP_BLUR: f32 = 256.0;

/// Largest linear-light multiplier accepted by `backdrop-filter: saturate()`
/// and `brightness()`.
const MAX_BACKDROP_FILTER_FACTOR: f32 = 4.0;

/// Largest liquid-glass rim refraction displacement, in logical pixels.
const MAX_BACKDROP_REFRACTION: f32 = 64.0;

/// Largest liquid-glass chromatic dispersion offset, in logical pixels.
const MAX_BACKDROP_CHROMATIC: f32 = 32.0;

/// Largest Lp superellipse corner exponent accepted by `border-squircle`.
const MAX_SQUIRCLE: f32 = 8.0;

/// Returns the rule's theme-token group, allocating it on first use.
fn tokens_mut(style: &mut DssStyle) -> &mut DssTokens {
    style.tokens.get_or_insert_with(Box::<DssTokens>::default)
}

#[allow(clippy::too_many_lines)]
pub(super) fn set_property(
    style: &mut DssStyle,
    property: &str,
    value: &str,
    position: usize,
) -> Result<(), DssError> {
    match property {
        "background" => parse_background(style, value, position)?,
        "background-color" => {
            style.background = Some(parse_color(value, position)?);
            style.background_gradient = None;
        }
        "background-image" => parse_background_image(style, value, position)?,
        "color" => style.foreground = Some(parse_color(value, position)?),
        "accent-color" => style.accent = Some(parse_color(value, position)?),
        "border" => {
            let border = parse_border(value, position)?;
            style.border = Some(border);
            style.border_sides = Some(BorderSides::all(border));
        }
        "border-top" => {
            style.border_sides.get_or_insert_default().top = Some(parse_border(value, position)?);
        }
        "border-right" => {
            style.border_sides.get_or_insert_default().right = Some(parse_border(value, position)?);
        }
        "border-bottom" => {
            style.border_sides.get_or_insert_default().bottom =
                Some(parse_border(value, position)?);
        }
        "border-left" => {
            style.border_sides.get_or_insert_default().left = Some(parse_border(value, position)?);
        }
        "padding" => style.padding = Some(parse_padding(value, position)?),
        "margin" => style.margin = Some(parse_padding(value, position)?),
        "margin-top" => {
            style.margin.get_or_insert(Insets::ZERO).top = parse_length(value, position)?;
        }
        "margin-right" => {
            style.margin.get_or_insert(Insets::ZERO).right = parse_length(value, position)?;
        }
        "margin-bottom" => {
            style.margin.get_or_insert(Insets::ZERO).bottom = parse_length(value, position)?;
        }
        "margin-left" => {
            style.margin.get_or_insert(Insets::ZERO).left = parse_length(value, position)?;
        }
        "gap" => style.spacing = Some(parse_length(value, position)?),
        "font-family" => style.font_families = Some(parse_font_families(value, position)?),
        "font-size" => style.font_size = Some(parse_font_size(value, position)?),
        "font-weight" => style.font_weight = Some(parse_font_weight(value, position)?),
        "font-style" => style.font_style = Some(parse_font_style(value, position)?),
        "line-height" => style.line_height = Some(parse_line_height(value, position)?),
        "letter-spacing" => style.letter_spacing = Some(parse_letter_spacing(value, position)?),
        "tracking" => style.tracking = Some(parse_tracking(value, position)?),
        "cap-height-centering" => {
            style.cap_height_centering =
                Some(parse_bool_flag(value, position, "cap-height-centering")?);
        }
        "grid-snap" => {
            style.grid_snap = Some(parse_bool_flag(value, position, "grid-snap")?);
        }
        "border-radius" => style.corner_radius = Some(parse_corner_radii(value, position)?),
        "border-squircle" => style.corner_squircle = Some(parse_squircle(value, position)?),
        "focus-style" => style.focus_style = Some(parse_focus_style(value, position)?),
        "width" => style.width = Some(parse_length(value, position)?),
        "height" => style.height = Some(parse_length(value, position)?),
        "min-width" => style.min_width = Some(parse_length(value, position)?),
        "min-height" => style.min_height = Some(parse_length(value, position)?),
        "max-width" => style.max_width = Some(parse_length(value, position)?),
        "max-height" => style.max_height = Some(parse_length(value, position)?),
        "surface-color" => tokens_mut(style).surface = Some(parse_color(value, position)?),
        "raised-color" => tokens_mut(style).raised_surface = Some(parse_color(value, position)?),
        "shadow-color" => tokens_mut(style).shadow = Some(parse_color(value, position)?),
        "scrim-color" => tokens_mut(style).scrim = Some(parse_color(value, position)?),
        "selection-color" => tokens_mut(style).selection = Some(parse_color(value, position)?),
        "muted-color" => tokens_mut(style).muted_foreground = Some(parse_color(value, position)?),
        "disabled-color" => {
            tokens_mut(style).disabled_foreground = Some(parse_color(value, position)?);
        }
        "accent-foreground-color" => {
            tokens_mut(style).accent_foreground = Some(parse_color(value, position)?);
        }
        "focus-ring-color" => tokens_mut(style).focus_ring = Some(parse_color(value, position)?),
        "control-color" => {
            tokens_mut(style).control_background = Some(parse_color(value, position)?);
        }
        "control-hover-color" => {
            tokens_mut(style).control_hover_background = Some(parse_color(value, position)?);
        }
        "control-pressed-color" => {
            tokens_mut(style).control_pressed_background = Some(parse_color(value, position)?);
        }
        "success-color" => tokens_mut(style).success = Some(parse_color(value, position)?),
        "warning-color" => tokens_mut(style).warning = Some(parse_color(value, position)?),
        "danger-color" => tokens_mut(style).danger = Some(parse_color(value, position)?),
        "control-padding" => {
            tokens_mut(style).control_padding = Some(parse_padding(value, position)?);
        }
        "animation-duration" => {
            tokens_mut(style).animation_duration =
                Some(parse_duration_for(value, position, "animation-duration")?);
        }
        "transition" => style.transition = Some(parse_transition(value, position)?),
        "transform" => style.transform = Some(parse_transform(value, position)?),
        "transform-origin" => {
            style.transform_origin = Some(parse_transform_origin(value, position)?);
        }
        "animation" => style.animation = Some(parse_animation(value, position)?),
        "opacity" => style.opacity = Some(parse_opacity(value, position)?),
        "elevation" => style.elevation = Some(parse_elevation(value, position)?),
        "box-shadow" => style.box_shadows = Some(parse_box_shadows(value, position)?),
        "backdrop-blur" => style.backdrop_blur = Some(parse_backdrop_blur(value, position)?),
        "backdrop-filter" => parse_backdrop_filter(style, value, position)?,
        "backdrop-refraction" => {
            style.backdrop_refraction = Some(parse_backdrop_glass_param(
                value,
                position,
                MAX_BACKDROP_REFRACTION,
            )?);
        }
        "backdrop-chromatic" => {
            style.backdrop_chromatic = Some(parse_backdrop_glass_param(
                value,
                position,
                MAX_BACKDROP_CHROMATIC,
            )?);
        }
        _ => {
            return Err(DssError::new(
                position,
                format!("unsupported property `{property}`"),
            ));
        }
    }
    Ok(())
}

pub(super) fn parse_color(value: &str, position: usize) -> Result<Color, DssError> {
    let value = value.trim();
    if let Some(color) = named_color(value) {
        return Ok(color);
    }
    if let Some(hex) = value.strip_prefix('#') {
        return parse_hex_color(hex, position);
    }
    if let Some(arguments) =
        function_arguments(value, "rgb").or_else(|| function_arguments(value, "rgba"))
    {
        return parse_rgb_color(arguments, position);
    }
    if let Some(arguments) =
        function_arguments(value, "hsl").or_else(|| function_arguments(value, "hsla"))
    {
        return parse_hsl_color(arguments, position);
    }
    Err(DssError::new(position, format!("invalid color `{value}`")))
}

/// Returns the CSS named color table entry for `value`.
fn named_color(value: &str) -> Option<Color> {
    if value.eq_ignore_ascii_case("transparent") {
        return Some(Color::TRANSPARENT);
    }
    NAMED_COLORS
        .iter()
        .find(|(name, _)| value.eq_ignore_ascii_case(name))
        .map(|(_, rgb)| {
            let channel =
                |shift: u32| u8::try_from((rgb >> shift) & 0xff).expect("table channels are bytes");
            Color::rgba8(channel(16), channel(8), channel(0), 255)
        })
}

/// CSS Color Level 4 named colors, without the `transparent` keyword.
#[allow(clippy::unreadable_literal)]
const NAMED_COLORS: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("grey", 0x808080),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

/// Returns the argument text of a single-argument CSS function.
pub(super) fn function_arguments<'a>(value: &'a str, name: &str) -> Option<&'a str> {
    let value = value.trim();
    if !value.ends_with(')') {
        return None;
    }
    let open = value.find('(')?;
    if !value[..open].trim().eq_ignore_ascii_case(name) {
        return None;
    }
    Some(&value[open + 1..value.len() - 1])
}

fn parse_rgb_color(arguments: &str, position: usize) -> Result<Color, DssError> {
    let (channels, alpha) = split_color_arguments(arguments, position)?;
    let red = parse_rgb_channel(channels[0], position)?;
    let green = parse_rgb_channel(channels[1], position)?;
    let blue = parse_rgb_channel(channels[2], position)?;
    let alpha = match alpha {
        Some(alpha) => parse_alpha(alpha, position)?,
        None => 255,
    };
    Ok(Color::rgba8(red, green, blue, alpha))
}

fn parse_hsl_color(arguments: &str, position: usize) -> Result<Color, DssError> {
    let (channels, alpha) = split_color_arguments(arguments, position)?;
    let hue = parse_hue(channels[0], position)?;
    let saturation = parse_percentage(channels[1], position)?;
    let lightness = parse_percentage(channels[2], position)?;
    let (red, green, blue) = hsl_to_rgb(hue, saturation, lightness);
    let alpha = match alpha {
        Some(alpha) => parse_alpha(alpha, position)?,
        None => 255,
    };
    Ok(Color::rgba8(red, green, blue, alpha))
}

/// Splits `r, g, b[, a]` or the modern `r g b [/ a]` argument syntax.
fn split_color_arguments(
    arguments: &str,
    position: usize,
) -> Result<(Vec<&str>, Option<&str>), DssError> {
    if arguments.contains(',') {
        let parts: Vec<&str> = arguments.split(',').map(str::trim).collect();
        return match parts.as_slice() {
            [red, green, blue] => Ok((vec![red, green, blue], None)),
            [red, green, blue, alpha] => Ok((vec![red, green, blue], Some(alpha))),
            _ => Err(DssError::new(
                position,
                "color functions require three channels and an optional alpha",
            )),
        };
    }

    let mut channels = Vec::new();
    let mut alpha = None;
    let mut after_slash = false;
    for token in arguments.split_whitespace() {
        if token == "/" {
            if after_slash {
                return Err(DssError::new(position, "color alpha may only be set once"));
            }
            after_slash = true;
            continue;
        }
        if let Some((before, after)) = token.split_once('/') {
            if !before.is_empty() {
                if after_slash {
                    return Err(DssError::new(position, "color alpha may only be set once"));
                }
                channels.push(before);
            }
            if after_slash && alpha.is_some() {
                return Err(DssError::new(position, "color alpha may only be set once"));
            }
            after_slash = true;
            if !after.is_empty() {
                alpha = Some(after);
            }
            continue;
        }
        if after_slash {
            if alpha.is_some() {
                return Err(DssError::new(position, "color alpha may only be set once"));
            }
            alpha = Some(token);
        } else {
            channels.push(token);
        }
    }

    if channels.len() != 3 {
        return Err(DssError::new(
            position,
            "color functions require three channels and an optional alpha",
        ));
    }
    if after_slash && alpha.is_none() {
        return Err(DssError::new(
            position,
            "expected an alpha channel after `/`",
        ));
    }
    Ok((channels, alpha))
}

fn parse_rgb_channel(value: &str, position: usize) -> Result<u8, DssError> {
    if let Some(percent) = value.strip_suffix('%') {
        let percent = percent
            .parse::<f32>()
            .map_err(|_| DssError::new(position, format!("invalid color channel `{value}`")))?;
        if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
            return Err(DssError::new(
                position,
                "color percentages must be between 0% and 100%",
            ));
        }
        return Ok(channel(percent / 100.0));
    }
    value
        .parse::<u8>()
        .map_err(|_| DssError::new(position, format!("invalid color channel `{value}`")))
}

fn parse_hue(value: &str, position: usize) -> Result<f32, DssError> {
    let number = value
        .strip_suffix("deg")
        .or_else(|| value.strip_suffix("DEG"))
        .unwrap_or(value)
        .trim();
    let hue = number
        .parse::<f32>()
        .map_err(|_| DssError::new(position, format!("invalid hue `{value}`")))?;
    if !hue.is_finite() {
        return Err(DssError::new(position, format!("invalid hue `{value}`")));
    }
    Ok(hue)
}

fn parse_percentage(value: &str, position: usize) -> Result<f32, DssError> {
    let Some(percent) = value.strip_suffix('%') else {
        return Err(DssError::new(
            position,
            format!("expected a percentage, found `{value}`"),
        ));
    };
    let percent = percent
        .parse::<f32>()
        .map_err(|_| DssError::new(position, format!("invalid percentage `{value}`")))?;
    if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        return Err(DssError::new(
            position,
            "percentages must be between 0% and 100%",
        ));
    }
    Ok(percent)
}

fn hsl_to_rgb(hue: f32, saturation: f32, lightness: f32) -> (u8, u8, u8) {
    let hue = hue.rem_euclid(360.0) / 60.0;
    let saturation = saturation / 100.0;
    let lightness = lightness / 100.0;
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let secondary = chroma * (1.0 - (hue.rem_euclid(2.0) - 1.0).abs());
    let offset = lightness - chroma / 2.0;
    // `hue` is in 0.0..6.0 because of `rem_euclid(360.0) / 60.0`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let sector = hue as u32;
    let (red, green, blue) = match sector {
        0 => (chroma, secondary, 0.0),
        1 => (secondary, chroma, 0.0),
        2 => (0.0, chroma, secondary),
        3 => (0.0, secondary, chroma),
        4 => (secondary, 0.0, chroma),
        _ => (chroma, 0.0, secondary),
    };
    (
        channel(red + offset),
        channel(green + offset),
        channel(blue + offset),
    )
}

fn channel(value: f32) -> u8 {
    let scaled = (value * 255.0).round().clamp(0.0, 255.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        scaled as u8
    }
}

fn parse_hex_color(hex: &str, position: usize) -> Result<Color, DssError> {
    let components = match hex.len() {
        3 => [
            duplicate_hex_digit(hex, 0, position)?,
            duplicate_hex_digit(hex, 1, position)?,
            duplicate_hex_digit(hex, 2, position)?,
            255,
        ],
        4 => [
            duplicate_hex_digit(hex, 0, position)?,
            duplicate_hex_digit(hex, 1, position)?,
            duplicate_hex_digit(hex, 2, position)?,
            duplicate_hex_digit(hex, 3, position)?,
        ],
        6 => [
            parse_hex_pair(hex, 0, position)?,
            parse_hex_pair(hex, 2, position)?,
            parse_hex_pair(hex, 4, position)?,
            255,
        ],
        8 => [
            parse_hex_pair(hex, 0, position)?,
            parse_hex_pair(hex, 2, position)?,
            parse_hex_pair(hex, 4, position)?,
            parse_hex_pair(hex, 6, position)?,
        ],
        _ => {
            return Err(DssError::new(
                position,
                "hex colors must contain 3, 4, 6, or 8 digits",
            ));
        }
    };
    Ok(Color::rgba8(
        components[0],
        components[1],
        components[2],
        components[3],
    ))
}

fn duplicate_hex_digit(hex: &str, index: usize, position: usize) -> Result<u8, DssError> {
    let digit = hex
        .as_bytes()
        .get(index)
        .copied()
        .and_then(hex_value)
        .ok_or_else(|| DssError::new(position + 1 + index, "invalid hexadecimal color digit"))?;
    Ok(digit * 17)
}

fn parse_hex_pair(hex: &str, index: usize, position: usize) -> Result<u8, DssError> {
    u8::from_str_radix(&hex[index..index + 2], 16)
        .map_err(|_| DssError::new(position + 1 + index, "invalid hexadecimal color digit"))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_alpha(value: &str, position: usize) -> Result<u8, DssError> {
    let alpha = if let Some(percent) = value.strip_suffix('%') {
        let percent = percent
            .parse::<f32>()
            .map_err(|_| DssError::new(position, format!("invalid alpha channel `{value}`")))?;
        percent / 100.0
    } else {
        value
            .parse::<f32>()
            .map_err(|_| DssError::new(position, format!("invalid alpha channel `{value}`")))?
    };
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err(DssError::new(
            position,
            "alpha channel must be between 0 and 1",
        ));
    }
    Ok(round_alpha_channel(alpha))
}

fn round_alpha_channel(alpha: f32) -> u8 {
    // `parse_alpha` admits only finite values in the inclusive 0.0..=1.0
    // range, so the rounded result is necessarily an unsigned byte.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (alpha * 255.0).round() as u8
    }
}

fn parse_border(value: &str, position: usize) -> Result<Border, DssError> {
    // Split only the first two top-level tokens. Both the width and the color
    // may contain spaces, as in `calc(1px + 1px) solid rgba(12, 34, 56, 0.5)`.
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Ok(Border::NONE);
    }
    let Some((width, rest)) = split_first_token(value) else {
        return Err(DssError::new(
            position,
            "border must be `<width> solid <color>`",
        ));
    };
    let Some((line_style, color)) = split_first_token(rest) else {
        return Err(DssError::new(
            position,
            "border must be `<width> solid <color>`",
        ));
    };
    if !line_style.eq_ignore_ascii_case("solid") {
        return Err(DssError::new(
            position,
            "only `solid` borders are supported",
        ));
    }
    let color = color.trim();
    if color.is_empty() {
        return Err(DssError::new(
            position,
            "border must be `<width> solid <color>`",
        ));
    }
    Ok(Border::new(
        parse_length(width, position)?,
        parse_color(color, position)?,
    ))
}

fn parse_padding(value: &str, position: usize) -> Result<Insets, DssError> {
    let values: Result<Vec<f32>, DssError> = split_top_level_whitespace(value)
        .into_iter()
        .map(|part| parse_length(part, position))
        .collect();
    let values = values?;
    match values.as_slice() {
        [all] => Ok(Insets::all(*all)),
        [vertical, horizontal] => Ok(Insets::new(*vertical, *horizontal, *vertical, *horizontal)),
        [top, horizontal, bottom] => Ok(Insets::new(*top, *horizontal, *bottom, *horizontal)),
        [top, right, bottom, left] => Ok(Insets::new(*top, *right, *bottom, *left)),
        _ => Err(DssError::new(
            position,
            "padding requires between one and four lengths",
        )),
    }
}

/// Parses the CSS `border-radius` shorthand: one to four lengths in
/// top-left, top-right, bottom-right, bottom-left order, with the missing
/// corners copied from their diagonal or horizontal opposite.
fn parse_corner_radii(value: &str, position: usize) -> Result<CornerRadii, DssError> {
    let values: Result<Vec<f32>, DssError> = split_top_level_whitespace(value)
        .into_iter()
        .map(|part| parse_length(part, position))
        .collect();
    let values = values?;
    match values.as_slice() {
        [all] => Ok(CornerRadii::all(*all)),
        [main_diagonal, cross_diagonal] => Ok(CornerRadii::new(
            *main_diagonal,
            *cross_diagonal,
            *main_diagonal,
            *cross_diagonal,
        )),
        [top_left, horizontal, bottom_right] => Ok(CornerRadii::new(
            *top_left,
            *horizontal,
            *bottom_right,
            *horizontal,
        )),
        [top_left, top_right, bottom_right, bottom_left] => Ok(CornerRadii::new(
            *top_left,
            *top_right,
            *bottom_right,
            *bottom_left,
        )),
        _ => Err(DssError::new(
            position,
            "border-radius requires between one and four lengths",
        )),
    }
}

fn parse_duration_for(value: &str, position: usize, property: &str) -> Result<Duration, DssError> {
    let value = value.trim();
    let (number, scale) = if let Some(number) = value.strip_suffix("ms") {
        (number, 1.0)
    } else if let Some(number) = value.strip_suffix('s') {
        (number, 1000.0)
    } else if value == "0" {
        ("0", 1.0)
    } else {
        return Err(DssError::new(
            position,
            format!("{property} must be a non-negative `ms` or `s` value"),
        ));
    };
    let number = number
        .trim()
        .parse::<f64>()
        .map_err(|_| DssError::new(position, format!("invalid duration `{value}`")))?;
    if !number.is_finite() || number < 0.0 {
        return Err(DssError::new(
            position,
            "duration must be finite and non-negative",
        ));
    }
    // Round to whole nanoseconds so `120ms` stays exactly 120ms instead of
    // drifting through a float seconds conversion.
    let nanos = (number * scale * 1_000_000.0).round();
    // 2^64 is exactly representable and is the first value beyond `u64`'s
    // range; every smaller float nanosecond count converts losslessly enough.
    if nanos >= 18_446_744_073_709_551_616.0 {
        return Err(DssError::new(
            position,
            format!("duration `{value}` is out of range"),
        ));
    }
    // `nanos` is finite, non-negative, and below 2^64 here.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(Duration::from_nanos(nanos as u64))
}

fn parse_font_families(value: &str, position: usize) -> Result<Vec<FontFamily>, DssError> {
    let mut families = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(DssError::new(
                position,
                "font-family requires non-empty family names",
            ));
        }
        let name = unquote_font_family(part);
        if name.is_empty() {
            return Err(DssError::new(
                position,
                "font-family requires non-empty family names",
            ));
        }
        families.push(FontFamily::new(name));
    }
    if families.is_empty() {
        return Err(DssError::new(
            position,
            "font-family requires at least one family name",
        ));
    }
    Ok(families)
}

fn unquote_font_family(value: &str) -> &str {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        let first = bytes[0];
        let last = bytes[value.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn parse_font_size(value: &str, position: usize) -> Result<FontSize, DssError> {
    let value = value.trim();
    if function_arguments(value, "calc").is_some() {
        return Ok(FontSize::pixels(parse_length(value, position)?));
    }
    if let Some(number) = value.strip_suffix("px") {
        return Ok(FontSize::pixels(parse_font_number(
            number.trim(),
            value,
            position,
        )?));
    }
    if let Some(number) = value.strip_suffix("pt") {
        return Ok(FontSize::points(parse_font_number(
            number.trim(),
            value,
            position,
        )?));
    }
    if value == "0" {
        return Ok(FontSize::pixels(0.0));
    }
    Err(DssError::new(
        position,
        "font-size must be a non-negative `px`, `pt`, or `calc()` length",
    ))
}

fn parse_font_number(number: &str, value: &str, position: usize) -> Result<f32, DssError> {
    let number = number
        .parse::<f32>()
        .map_err(|_| DssError::new(position, format!("invalid font length `{value}`")))?;
    if !number.is_finite() || number < 0.0 {
        return Err(DssError::new(
            position,
            "font length must be finite and non-negative",
        ));
    }
    Ok(number)
}

fn parse_font_weight(value: &str, position: usize) -> Result<FontWeight, DssError> {
    let normalized = value.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "normal" => Ok(FontWeight::NORMAL),
        "bold" => Ok(FontWeight::BOLD),
        _ => {
            let weight = normalized
                .parse::<u16>()
                .map_err(|_| DssError::new(position, format!("invalid font-weight `{value}`")))?;
            if !(100..=900).contains(&weight) {
                return Err(DssError::new(
                    position,
                    "font-weight must be `normal`, `bold`, or 100 through 900",
                ));
            }
            FontWeight::new(weight).ok_or_else(|| {
                DssError::new(position, "font-weight is outside the supported range")
            })
        }
    }
}

fn parse_font_style(value: &str, position: usize) -> Result<FontStyle, DssError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "normal" => Ok(FontStyle::Normal),
        "italic" => Ok(FontStyle::Italic),
        "oblique" => Ok(FontStyle::Oblique),
        _ => Err(DssError::new(
            position,
            format!("invalid font-style `{value}`"),
        )),
    }
}

fn parse_line_height(value: &str, position: usize) -> Result<LineHeight, DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") {
        return Ok(LineHeight::Normal);
    }
    if value.ends_with("px") || value.ends_with("PX") || function_arguments(value, "calc").is_some()
    {
        return Ok(LineHeight::Pixels(parse_length(value, position)?));
    }
    let factor = parse_unitless_number(value, value, position)?;
    if factor <= 0.0 {
        return Err(DssError::new(
            position,
            "line-height factor must be positive",
        ));
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(LineHeight::Factor(factor as f32))
}

fn parse_letter_spacing(value: &str, position: usize) -> Result<f32, DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") {
        return Ok(0.0);
    }
    parse_signed_length(value, position)
}

fn parse_tracking(value: &str, position: usize) -> Result<Tracking, DssError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "tight" => Ok(Tracking::Tight),
        "normal" => Ok(Tracking::Normal),
        "wide" => Ok(Tracking::Wide),
        _ => Err(DssError::new(
            position,
            format!("invalid tracking `{value}`; expected `tight`, `normal`, or `wide`"),
        )),
    }
}

fn parse_bool_flag(value: &str, position: usize, property: &str) -> Result<bool, DssError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" | "none" => Ok(false),
        _ => Err(DssError::new(
            position,
            format!("invalid `{property}` value `{value}`; expected `true` or `false`"),
        )),
    }
}

fn parse_focus_style(value: &str, position: usize) -> Result<FocusStyle, DssError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "ring" => Ok(FocusStyle::Ring),
        "border" => Ok(FocusStyle::Border),
        "bar" => Ok(FocusStyle::Bar),
        "underline" => Ok(FocusStyle::Underline),
        "none" => Ok(FocusStyle::None),
        _ => Err(DssError::new(
            position,
            format!("invalid focus-style `{value}`"),
        )),
    }
}

/// Splits a value on whitespace that is not inside a function's parentheses.
fn split_top_level_whitespace(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0_usize;
    let mut start = None;
    for (index, character) in value.char_indices() {
        match character {
            '(' => {
                depth += 1;
                start.get_or_insert(index);
            }
            ')' => depth = depth.saturating_sub(1),
            character if character.is_whitespace() && depth == 0 => {
                if let Some(start) = start.take() {
                    parts.push(&value[start..index]);
                }
            }
            _ => {
                start.get_or_insert(index);
            }
        }
    }
    if let Some(start) = start {
        parts.push(&value[start..]);
    }
    parts
}

/// Splits `value` at the first top-level whitespace, returning `(token, rest)`.
fn split_first_token(value: &str) -> Option<(&str, &str)> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let parts = split_top_level_whitespace(value);
    let first = parts.first()?;
    let rest = value.get(first.len()..).unwrap_or_default().trim_start();
    Some((first, rest))
}

pub(super) fn parse_length(value: &str, position: usize) -> Result<f32, DssError> {
    let value = value.trim();
    let length = if let Some(arguments) = function_arguments(value, "calc") {
        CalcParser::new(arguments, position).parse()?
    } else if let Some(number) = value.strip_suffix("px") {
        let length = number
            .trim()
            .parse::<f32>()
            .map_err(|_| DssError::new(position, format!("invalid length `{value}`")))?;
        if !length.is_finite() {
            return Err(DssError::new(position, "length must be finite"));
        }
        length
    } else if value == "0" {
        0.0
    } else {
        return Err(DssError::new(
            position,
            "non-zero lengths must use the `px` unit or `calc()`",
        ));
    };
    if !length.is_finite() || length < 0.0 {
        return Err(DssError::new(
            position,
            "length must be finite and non-negative",
        ));
    }
    Ok(length)
}

/// Parses `transition: <duration> [curve]`; the curve may also come first.
fn parse_transition(value: &str, position: usize) -> Result<TransitionStyle, DssError> {
    let mut duration_ms = None;
    let mut curve = None;
    for part in split_top_level_whitespace(value) {
        let part = part.trim();
        if is_duration_token(part) {
            if duration_ms.is_some() {
                return Err(DssError::new(
                    position,
                    "transition takes a single duration",
                ));
            }
            duration_ms = Some(parse_transition_duration(part, position)?);
        } else if part.parse::<f64>().is_ok() {
            // A unitless number is a duration that lost its unit, not a curve.
            return Err(missing_transition_duration(position));
        } else {
            if curve.is_some() {
                return Err(DssError::new(position, "transition takes a single curve"));
            }
            curve = Some(parse_easing(part, position)?);
        }
    }
    let Some(duration_ms) = duration_ms else {
        return Err(missing_transition_duration(position));
    };
    Ok(TransitionStyle {
        duration: duration_ms,
        curve: curve.unwrap_or(Easing::SMOOTH),
    })
}

/// Returns the error for a `transition` value without a duration.
fn missing_transition_duration(position: usize) -> DssError {
    DssError::new(position, "transition requires a duration in `ms` or `s`")
}

/// Returns whether `part` is spelled like a duration rather than a curve.
fn is_duration_token(part: &str) -> bool {
    part.ends_with("ms") || part.ends_with('s') || part == "0"
}

/// Parses a `transition` duration in milliseconds.
fn parse_transition_duration(part: &str, position: usize) -> Result<f32, DssError> {
    let (number, scale) = if let Some(number) = part.strip_suffix("ms") {
        (number, 1.0)
    } else if let Some(number) = part.strip_suffix('s') {
        (number, 1000.0)
    } else {
        ("0", 1.0)
    };
    let milliseconds = parse_unitless_number(number, part, position)? * scale;
    // `milliseconds` is finite and non-negative here, so the only loss the
    // narrowing can cause is overflow to infinity for an absurd duration.
    #[allow(clippy::cast_possible_truncation)]
    let milliseconds = milliseconds as f32;
    if milliseconds < 0.0 {
        return Err(DssError::new(
            position,
            "transition duration must be non-negative",
        ));
    }
    if milliseconds.is_infinite() {
        return Err(DssError::new(
            position,
            format!("transition duration `{part}` is out of range"),
        ));
    }
    Ok(milliseconds)
}

/// Parses a finite decimal number, rejecting anything that is not one.
fn parse_unitless_number(number: &str, value: &str, position: usize) -> Result<f64, DssError> {
    let number = number
        .trim()
        .parse::<f64>()
        .map_err(|_| DssError::new(position, format!("invalid number `{value}`")))?;
    if !number.is_finite() {
        return Err(DssError::new(position, format!("invalid number `{value}`")));
    }
    Ok(number)
}

/// Parses a named timing curve or a `cubic-bezier()` curve.
fn parse_easing(value: &str, position: usize) -> Result<Easing, DssError> {
    let named = [
        ("linear", Easing::LINEAR),
        ("smooth", Easing::SMOOTH),
        ("ease", Easing::EASE),
        ("ease-in", Easing::EASE_IN),
        ("ease-out", Easing::EASE_OUT),
        ("ease-in-out", Easing::EASE_IN_OUT),
        ("micro", Easing::MICRO),
        ("enter", Easing::ENTER),
        ("exit", Easing::EXIT),
    ];
    if let Some((_, curve)) = named
        .iter()
        .find(|(name, _)| value.trim().eq_ignore_ascii_case(name))
    {
        return Ok(*curve);
    }
    let Some(arguments) = function_arguments(value, "cubic-bezier") else {
        return Err(DssError::new(
            position,
            format!("invalid transition curve `{value}`"),
        ));
    };
    let points: Result<Vec<f64>, DssError> = arguments
        .split(',')
        .map(|point| parse_unitless_number(point, value, position))
        .collect();
    let points = points?;
    let [x1, y1, x2, y2]: [f64; 4] = points
        .try_into()
        .map_err(|_| DssError::new(position, "`cubic-bezier()` takes four numbers"))?;
    // The curve stores `f32`; narrowing the control points only rounds them.
    #[allow(clippy::cast_possible_truncation)]
    let curve = Easing::cubic_bezier(x1 as f32, y1 as f32, x2 as f32, y2 as f32);
    Ok(curve)
}

/// Parses `opacity: <number or percentage>`, clamped to `0.0..=1.0`.
fn parse_opacity(value: &str, position: usize) -> Result<f32, DssError> {
    let value = value.trim();
    let (number, scale) = if let Some(percent) = value.strip_suffix('%') {
        (percent, 0.01)
    } else {
        (value, 1.0)
    };
    let opacity = parse_unitless_number(number, value, position)? * scale;
    // Narrowing a clamped value only rounds it, never leaves `0.0..=1.0`.
    #[allow(clippy::cast_possible_truncation)]
    let opacity = opacity.clamp(0.0, 1.0) as f32;
    Ok(opacity)
}

/// Parses `elevation: <length>`, clamped to `0.0..=64.0` logical pixels.
fn parse_elevation(value: &str, position: usize) -> Result<f32, DssError> {
    Ok(parse_length(value, position)?.min(MAX_ELEVATION))
}

/// Parses `backdrop-blur: none | <length>`, clamped to `0.0..=256.0` logical
/// pixels.
fn parse_backdrop_blur(value: &str, position: usize) -> Result<f32, DssError> {
    if value.trim().eq_ignore_ascii_case("none") {
        return Ok(0.0);
    }
    Ok(parse_length(value, position)?.min(MAX_BACKDROP_BLUR))
}

/// Parses `backdrop-filter: none | <filter-fn>+`, supporting `blur(<length>)`,
/// `saturate(<number|percentage>)`, and `brightness(<number|percentage>)`
/// chains.
fn parse_backdrop_filter(
    style: &mut DssStyle,
    value: &str,
    position: usize,
) -> Result<(), DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        style.backdrop_blur = Some(0.0);
        style.backdrop_saturation = Some(1.0);
        style.backdrop_brightness = Some(1.0);
        return Ok(());
    }
    let tokens = split_top_level_whitespace(value);
    if tokens.is_empty() {
        return Err(DssError::new(
            position,
            "backdrop-filter must be `none` or a list of `blur()`, `saturate()`, `brightness()`",
        ));
    }
    let mut blur = 0.0_f32;
    let mut saturation = 1.0_f32;
    let mut brightness = 1.0_f32;
    for token in tokens {
        if let Some(arguments) = function_arguments(token, "blur") {
            blur = parse_length(arguments, position)?.min(MAX_BACKDROP_BLUR);
        } else if let Some(arguments) = function_arguments(token, "saturate") {
            let factor = parse_filter_factor(arguments, position, "saturate")?;
            saturation = (saturation * factor).min(MAX_BACKDROP_FILTER_FACTOR);
        } else if let Some(arguments) = function_arguments(token, "brightness") {
            let factor = parse_filter_factor(arguments, position, "brightness")?;
            brightness = (brightness * factor).min(MAX_BACKDROP_FILTER_FACTOR);
        } else {
            return Err(DssError::new(
                position,
                format!(
                    "unsupported backdrop-filter `{token}`; expected `blur()`, `saturate()`, or `brightness()`"
                ),
            ));
        }
    }
    style.backdrop_blur = Some(blur);
    style.backdrop_saturation = Some(saturation);
    style.backdrop_brightness = Some(brightness);
    Ok(())
}

/// Parses a non-negative unitless number or percentage for `saturate()` /
/// `brightness()`, clamped to `0.0..=MAX_BACKDROP_FILTER_FACTOR`.
fn parse_filter_factor(value: &str, position: usize, name: &str) -> Result<f32, DssError> {
    let value = value.trim();
    let (number, scale) = if let Some(percent) = value.strip_suffix('%') {
        (percent, 0.01)
    } else {
        (value, 1.0)
    };
    let factor = parse_unitless_number(number, value, position)? * scale;
    if factor < 0.0 {
        return Err(DssError::new(
            position,
            format!("`{name}()` requires a non-negative number or percentage"),
        ));
    }
    #[allow(clippy::cast_possible_truncation)]
    let factor = factor.min(f64::from(MAX_BACKDROP_FILTER_FACTOR)) as f32;
    Ok(factor)
}

/// Parses `backdrop-refraction` / `backdrop-chromatic`: `none | <length>`,
/// clamped to `0.0..=max`.
fn parse_backdrop_glass_param(value: &str, position: usize, max: f32) -> Result<f32, DssError> {
    if value.trim().eq_ignore_ascii_case("none") {
        return Ok(0.0);
    }
    Ok(parse_length(value, position)?.min(max))
}

/// Parses `border-squircle: round | squircle | <number>` (clamped to
/// `2.0..=8.0`).
fn parse_squircle(value: &str, position: usize) -> Result<f32, DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("round") {
        return Ok(2.0);
    }
    if value.eq_ignore_ascii_case("squircle") {
        return Ok(4.0);
    }
    let exponent = parse_unitless_number(value, value, position)?;
    if exponent < 2.0 {
        return Err(DssError::new(
            position,
            "border-squircle must be `round`, `squircle`, or a number >= 2",
        ));
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(exponent.min(f64::from(MAX_SQUIRCLE)) as f32)
}

/// Splits a value on commas that are not inside parentheses.
fn split_top_level_commas(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0_usize;
    for (index, character) in value.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(value[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(value[start..].trim());
    parts
}

/// Parses `background`: solid color, `linear-gradient(...)`, or
/// `radial-gradient(...)`.
fn parse_background(style: &mut DssStyle, value: &str, position: usize) -> Result<(), DssError> {
    let value = value.trim();
    if let Some(arguments) = function_arguments(value, "linear-gradient") {
        style.background_gradient = Some(Arc::new(parse_linear_gradient(arguments, position)?));
        style.background = None;
        return Ok(());
    }
    if let Some(arguments) = function_arguments(value, "radial-gradient") {
        style.background_gradient = Some(Arc::new(parse_radial_gradient(arguments, position)?));
        style.background = None;
        return Ok(());
    }
    style.background = Some(parse_color(value, position)?);
    style.background_gradient = None;
    Ok(())
}

/// Parses `background-image: none | linear-gradient(...) | radial-gradient(...)`.
fn parse_background_image(
    style: &mut DssStyle,
    value: &str,
    position: usize,
) -> Result<(), DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        style.background_gradient = None;
        return Ok(());
    }
    if let Some(arguments) = function_arguments(value, "linear-gradient") {
        style.background_gradient = Some(Arc::new(parse_linear_gradient(arguments, position)?));
        return Ok(());
    }
    if let Some(arguments) = function_arguments(value, "radial-gradient") {
        style.background_gradient = Some(Arc::new(parse_radial_gradient(arguments, position)?));
        return Ok(());
    }
    Err(DssError::new(
        position,
        "background-image must be `none`, `linear-gradient(...)`, or `radial-gradient(...)`",
    ))
}

/// Parses `linear-gradient([<angle> | to <side-or-corner>] [in srgb|oklab], <stop>, <stop>+)`.
///
/// CSS angles measure clockwise from north (`0deg` = `to top`, `180deg` =
/// `to bottom`, the default), while [`Gradient::linear`] measures clockwise
/// from the positive x-axis (`0` = left-to-right, `90` = top-to-bottom).
fn parse_linear_gradient(arguments: &str, position: usize) -> Result<Gradient, DssError> {
    let parts = split_top_level_commas(arguments);
    if parts.len() < 2 {
        return Err(DssError::new(
            position,
            "linear-gradient() requires at least two color stops",
        ));
    }
    let mut css_angle = 180.0_f32;
    let mut space = GradientSpace::Srgb;
    let stop_slice =
        if let Some((parsed_angle, parsed_space)) = try_parse_linear_prelude(parts[0], position)? {
            if let Some(angle) = parsed_angle {
                css_angle = angle;
            }
            if let Some(s) = parsed_space {
                space = s;
            }
            &parts[1..]
        } else {
            &parts[..]
        };
    let stops = parse_gradient_stops(stop_slice, position)?;
    let drawen_angle = (css_angle - 90.0).rem_euclid(360.0);
    Ok(Gradient::linear(drawen_angle, stops).with_space(space))
}

type LinearPrelude = (Option<f32>, Option<GradientSpace>);

/// Attempts to parse the optional first argument of `linear-gradient(...)`:
/// an angle or `to <direction>`, and/or `in srgb | in oklab`.
/// Returns `Ok(None)` when `token` looks like a color stop instead.
fn try_parse_linear_prelude(
    token: &str,
    position: usize,
) -> Result<Option<LinearPrelude>, DssError> {
    let tokens = split_top_level_whitespace(token);
    if tokens.is_empty() {
        return Err(DssError::new(
            position,
            "empty argument in linear-gradient()",
        ));
    }
    // Extract optional `in <space>` clause from the tokens.
    let (rest, space) = extract_gradient_space(&tokens, position)?;
    if rest.is_empty() {
        return Ok(Some((None, space)));
    }
    if rest[0].eq_ignore_ascii_case("to") {
        let angle = parse_linear_direction(&rest[1..], position)?;
        return Ok(Some((Some(angle), space)));
    }
    if rest.len() == 1
        && let Some(angle) = try_parse_css_angle(rest[0], position)?
    {
        return Ok(Some((Some(angle), space)));
    }
    if space.is_some() {
        return Err(DssError::new(
            position,
            format!("invalid linear-gradient direction `{token}`"),
        ));
    }
    Ok(None)
}

fn extract_gradient_space<'a>(
    tokens: &[&'a str],
    position: usize,
) -> Result<(Vec<&'a str>, Option<GradientSpace>), DssError> {
    let mut rest = Vec::with_capacity(tokens.len());
    let mut space = None;
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].eq_ignore_ascii_case("in") {
            let Some(&next) = tokens.get(index + 1) else {
                return Err(DssError::new(
                    position,
                    "expected color space (`srgb` or `oklab`) after `in`",
                ));
            };
            let parsed = if next.eq_ignore_ascii_case("oklab") {
                GradientSpace::Oklab
            } else if next.eq_ignore_ascii_case("srgb") {
                GradientSpace::Srgb
            } else {
                return Err(DssError::new(
                    position,
                    format!(
                        "unsupported gradient color space `{next}`; expected `srgb` or `oklab`"
                    ),
                ));
            };
            if space.is_some() {
                return Err(DssError::new(
                    position,
                    "gradient color space may only be specified once",
                ));
            }
            space = Some(parsed);
            index += 2;
        } else {
            rest.push(tokens[index]);
            index += 1;
        }
    }
    Ok((rest, space))
}

fn parse_linear_direction(words: &[&str], position: usize) -> Result<f32, DssError> {
    let lower: Vec<String> = words.iter().map(|w| w.to_ascii_lowercase()).collect();
    let refs: Vec<&str> = lower.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["top"] => Ok(0.0),
        ["right"] => Ok(90.0),
        ["bottom"] => Ok(180.0),
        ["left"] => Ok(270.0),
        ["top", "right"] | ["right", "top"] => Ok(45.0),
        ["bottom", "right"] | ["right", "bottom"] => Ok(135.0),
        ["bottom", "left"] | ["left", "bottom"] => Ok(225.0),
        ["top", "left"] | ["left", "top"] => Ok(315.0),
        _ => Err(DssError::new(
            position,
            "invalid linear-gradient direction after `to`",
        )),
    }
}

fn try_parse_css_angle(token: &str, position: usize) -> Result<Option<f32>, DssError> {
    let lower = token.to_ascii_lowercase();
    let (number, scale) = if let Some(num) = lower.strip_suffix("deg") {
        (num, 1.0_f64)
    } else if let Some(num) = lower.strip_suffix("rad") {
        (num, 180.0_f64 / std::f64::consts::PI)
    } else if let Some(num) = lower.strip_suffix("turn") {
        (num, 360.0_f64)
    } else if let Some(num) = lower.strip_suffix("grad") {
        (num, 0.9_f64)
    } else if lower == "0" {
        ("0", 1.0_f64)
    } else {
        return Ok(None);
    };
    let value = parse_unitless_number(number, token, position)? * scale;
    #[allow(clippy::cast_possible_truncation)]
    Ok(Some(value as f32))
}

/// Parses `radial-gradient([[circle|ellipse] [<radius%>|<extent>] [at <x> [<y>]] [in srgb|oklab],] <stop>, <stop>+)`.
fn parse_radial_gradient(arguments: &str, position: usize) -> Result<Gradient, DssError> {
    let parts = split_top_level_commas(arguments);
    if parts.len() < 2 {
        return Err(DssError::new(
            position,
            "radial-gradient() requires at least two color stops",
        ));
    }
    let mut center = (0.5_f32, 0.5_f32);
    let mut radius = 0.6_f32;
    let mut space = GradientSpace::Srgb;
    let stop_slice = if let Some((c, r, s)) = try_parse_radial_prelude(parts[0], position)? {
        if let Some(c) = c {
            center = c;
        }
        if let Some(r) = r {
            radius = r;
        }
        if let Some(s) = s {
            space = s;
        }
        &parts[1..]
    } else {
        &parts[..]
    };
    let stops = parse_gradient_stops(stop_slice, position)?;
    Ok(Gradient::radial(stops)
        .with_center(center.0, center.1)
        .with_radius(radius)
        .with_space(space))
}

type RadialPrelude = (Option<(f32, f32)>, Option<f32>, Option<GradientSpace>);

fn try_parse_radial_prelude(
    token: &str,
    position: usize,
) -> Result<Option<RadialPrelude>, DssError> {
    let tokens = split_top_level_whitespace(token);
    if tokens.is_empty() {
        return Err(DssError::new(
            position,
            "empty argument in radial-gradient()",
        ));
    }
    let (rest, space) = extract_gradient_space(&tokens, position)?;
    let looks_like_prelude = space.is_some()
        || rest.iter().any(|t| {
            t.eq_ignore_ascii_case("circle")
                || t.eq_ignore_ascii_case("ellipse")
                || t.eq_ignore_ascii_case("at")
                || t.eq_ignore_ascii_case("closest-side")
                || t.eq_ignore_ascii_case("farthest-side")
                || t.eq_ignore_ascii_case("closest-corner")
                || t.eq_ignore_ascii_case("farthest-corner")
        })
        || rest.first().is_some_and(|t| t.ends_with('%'));
    if !looks_like_prelude {
        return Ok(None);
    }

    let mut center = None;
    let mut radius = None;
    let mut index = 0;
    while index < rest.len() {
        let word = rest[index];
        if word.eq_ignore_ascii_case("circle") || word.eq_ignore_ascii_case("ellipse") {
            index += 1;
        } else if word.eq_ignore_ascii_case("closest-side")
            || word.eq_ignore_ascii_case("farthest-side")
        {
            radius = Some(0.5);
            index += 1;
        } else if word.eq_ignore_ascii_case("closest-corner")
            || word.eq_ignore_ascii_case("farthest-corner")
        {
            radius = Some(std::f32::consts::FRAC_1_SQRT_2);
            index += 1;
        } else if let Some(percent) = word.strip_suffix('%') {
            let pct = parse_unitless_number(percent, word, position)?;
            if pct <= 0.0 {
                return Err(DssError::new(
                    position,
                    "radial-gradient radius percentage must be positive",
                ));
            }
            #[allow(clippy::cast_possible_truncation)]
            {
                radius = Some((pct / 100.0) as f32);
            }
            index += 1;
        } else if word.eq_ignore_ascii_case("at") {
            let pos_tokens = &rest[index + 1..];
            if pos_tokens.is_empty() || pos_tokens.len() > 2 {
                return Err(DssError::new(
                    position,
                    "radial-gradient `at` requires one or two position values",
                ));
            }
            center = Some(parse_radial_position(pos_tokens, position)?);
            break;
        } else {
            return Err(DssError::new(
                position,
                format!("unexpected token `{word}` in radial-gradient()"),
            ));
        }
    }
    Ok(Some((center, radius, space)))
}

fn parse_radial_position(tokens: &[&str], position: usize) -> Result<(f32, f32), DssError> {
    let parse_axis = |token: &str, vertical: bool| -> Result<f32, DssError> {
        if token.eq_ignore_ascii_case("center") {
            return Ok(0.5);
        }
        if !vertical && token.eq_ignore_ascii_case("left") {
            return Ok(0.0);
        }
        if !vertical && token.eq_ignore_ascii_case("right") {
            return Ok(1.0);
        }
        if vertical && token.eq_ignore_ascii_case("top") {
            return Ok(0.0);
        }
        if vertical && token.eq_ignore_ascii_case("bottom") {
            return Ok(1.0);
        }
        Ok(parse_percentage(token, position)? / 100.0)
    };
    match tokens {
        [only] => {
            if only.eq_ignore_ascii_case("top") {
                Ok((0.5, 0.0))
            } else if only.eq_ignore_ascii_case("bottom") {
                Ok((0.5, 1.0))
            } else {
                Ok((parse_axis(only, false)?, 0.5))
            }
        }
        [first, second] => {
            if first.eq_ignore_ascii_case("top") || first.eq_ignore_ascii_case("bottom") {
                Ok((parse_axis(second, false)?, parse_axis(first, true)?))
            } else {
                Ok((parse_axis(first, false)?, parse_axis(second, true)?))
            }
        }
        _ => Err(DssError::new(
            position,
            "radial-gradient `at` requires one or two position values",
        )),
    }
}

/// Parses a list of `<color> [<percentage>]` gradient stops and fills in
/// missing offsets per CSS Images Level 3/4.
fn parse_gradient_stops(parts: &[&str], position: usize) -> Result<Vec<GradientStop>, DssError> {
    if parts.len() < 2 {
        return Err(DssError::new(
            position,
            "gradients require at least two color stops",
        ));
    }
    let mut raw: Vec<(Color, Option<f32>)> = Vec::with_capacity(parts.len());
    for part in parts {
        let tokens = split_top_level_whitespace(part);
        match tokens.as_slice() {
            [color] => raw.push((parse_color(color, position)?, None)),
            [color, offset] => {
                let pct = parse_percentage(offset, position)? / 100.0;
                raw.push((parse_color(color, position)?, Some(pct)));
            }
            _ => {
                return Err(DssError::new(
                    position,
                    format!("invalid gradient stop `{part}`"),
                ));
            }
        }
    }
    // Fill missing endpoints: first -> 0.0, last -> 1.0.
    if raw[0].1.is_none() {
        raw[0].1 = Some(0.0);
    }
    let last = raw.len() - 1;
    if raw[last].1.is_none() {
        raw[last].1 = Some(1.0);
    }
    // Evenly distribute runs of unspecified intermediate stops.
    let mut index = 0;
    while index < raw.len() {
        if raw[index].1.is_some() {
            index += 1;
            continue;
        }
        let start = index - 1;
        let mut end = index + 1;
        while end < raw.len() && raw[end].1.is_none() {
            end += 1;
        }
        let start_offset = raw[start].1.unwrap_or(0.0);
        let end_offset = raw[end].1.unwrap_or(1.0);
        let span = end - start;
        for step in 1..span {
            #[allow(clippy::cast_precision_loss)]
            let t = step as f32 / span as f32;
            raw[start + step].1 = Some(start_offset + (end_offset - start_offset) * t);
        }
        index = end + 1;
    }
    Ok(raw
        .into_iter()
        .map(|(color, offset)| GradientStop::new(offset.unwrap_or(0.0), color))
        .collect())
}

/// Parses a finite signed length (`px`, `0`, or `calc()`), allowing negative
/// values for `box-shadow` offsets and spread.
fn parse_signed_length(value: &str, position: usize) -> Result<f32, DssError> {
    let value = value.trim();
    let length = if let Some(arguments) = function_arguments(value, "calc") {
        CalcParser::new(arguments, position).parse()?
    } else if let Some(number) = value.strip_suffix("px") {
        let length = number
            .trim()
            .parse::<f32>()
            .map_err(|_| DssError::new(position, format!("invalid length `{value}`")))?;
        if !length.is_finite() {
            return Err(DssError::new(position, "length must be finite"));
        }
        length
    } else if value == "0" || value == "-0" || value == "+0" {
        0.0
    } else {
        return Err(DssError::new(
            position,
            "non-zero lengths must use the `px` unit or `calc()`",
        ));
    };
    if !length.is_finite() {
        return Err(DssError::new(position, "length must be finite"));
    }
    Ok(length)
}

/// Parses `box-shadow: none | <shadow> [, <shadow>]*`.
fn parse_box_shadows(value: &str, position: usize) -> Result<Vec<BoxShadow>, DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let parts = split_top_level_commas(value);
    let mut shadows = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() {
            return Err(DssError::new(position, "empty layer in `box-shadow`"));
        }
        shadows.push(parse_single_box_shadow(part, position)?);
    }
    Ok(shadows)
}

fn parse_single_box_shadow(value: &str, position: usize) -> Result<BoxShadow, DssError> {
    let tokens = split_top_level_whitespace(value);
    let mut inset = false;
    let mut color = None;
    let mut lengths = Vec::new();
    let mut saw_lengths = false;
    let mut lengths_closed = false;

    for token in tokens {
        if token.eq_ignore_ascii_case("inset") {
            if inset {
                return Err(DssError::new(
                    position,
                    "`inset` may only appear once per box-shadow layer",
                ));
            }
            if saw_lengths {
                lengths_closed = true;
            }
            inset = true;
        } else if looks_like_length_token(token) {
            if lengths_closed {
                return Err(DssError::new(
                    position,
                    "box-shadow lengths must be contiguous",
                ));
            }
            saw_lengths = true;
            lengths.push(parse_signed_length(token, position)?);
        } else {
            if color.is_some() {
                return Err(DssError::new(
                    position,
                    "box-shadow layer may only specify one color",
                ));
            }
            if saw_lengths {
                lengths_closed = true;
            }
            color = Some(parse_color(token, position)?);
        }
    }

    let (offset_x, offset_y, blur, spread) = match lengths.as_slice() {
        [ox, oy] => (*ox, *oy, 0.0, 0.0),
        [ox, oy, blur] => (*ox, *oy, *blur, 0.0),
        [ox, oy, blur, spread] => (*ox, *oy, *blur, *spread),
        _ => {
            return Err(DssError::new(
                position,
                "box-shadow requires 2 to 4 lengths (`<offset-x> <offset-y> [blur [spread]]`)",
            ));
        }
    };
    if blur < 0.0 {
        return Err(DssError::new(
            position,
            "box-shadow blur radius must be non-negative",
        ));
    }
    Ok(BoxShadow {
        offset_x,
        offset_y,
        blur,
        spread,
        color,
        inset,
    })
}

fn looks_like_length_token(token: &str) -> bool {
    if function_arguments(token, "calc").is_some() {
        return true;
    }
    let bytes = token.as_bytes();
    match bytes.first().copied() {
        Some(b'0'..=b'9' | b'.') => true,
        Some(b'+' | b'-') => bytes
            .get(1)
            .is_some_and(|b| b.is_ascii_digit() || *b == b'.'),
        _ => false,
    }
}

/// Parses `transform: none | <transform-fn>+`, supporting `translate()`,
/// `translateX()`, `translateY()`, `scale()`, `scaleX()`, `scaleY()`, and
/// `rotate()`.
fn parse_transform(value: &str, position: usize) -> Result<TransformStyle, DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Ok(TransformStyle::IDENTITY);
    }
    let tokens = split_top_level_whitespace(value);
    if tokens.is_empty() {
        return Err(DssError::new(
            position,
            "transform must be `none` or a list of `translate()`, `scale()`, `rotate()`",
        ));
    }
    let mut transform = TransformStyle::IDENTITY;
    for token in tokens {
        if let Some(args) = function_arguments(token, "translate") {
            let parts = split_top_level_commas(args);
            match parts.as_slice() {
                [dx] => transform.translate_x += parse_signed_length(dx, position)?,
                [dx, dy] => {
                    transform.translate_x += parse_signed_length(dx, position)?;
                    transform.translate_y += parse_signed_length(dy, position)?;
                }
                _ => {
                    return Err(DssError::new(
                        position,
                        "`translate()` takes one or two lengths",
                    ));
                }
            }
        } else if let Some(args) = function_arguments(token, "translatex") {
            transform.translate_x += parse_signed_length(args, position)?;
        } else if let Some(args) = function_arguments(token, "translatey") {
            transform.translate_y += parse_signed_length(args, position)?;
        } else if let Some(args) = function_arguments(token, "scale") {
            let parts = split_top_level_commas(args);
            match parts.as_slice() {
                [s] => {
                    let factor = parse_scale_factor(s, position)?;
                    transform.scale_x *= factor;
                    transform.scale_y *= factor;
                }
                [sx, sy] => {
                    transform.scale_x *= parse_scale_factor(sx, position)?;
                    transform.scale_y *= parse_scale_factor(sy, position)?;
                }
                _ => {
                    return Err(DssError::new(
                        position,
                        "`scale()` takes one or two numbers",
                    ));
                }
            }
        } else if let Some(args) = function_arguments(token, "scalex") {
            transform.scale_x *= parse_scale_factor(args, position)?;
        } else if let Some(args) = function_arguments(token, "scaley") {
            transform.scale_y *= parse_scale_factor(args, position)?;
        } else if let Some(args) = function_arguments(token, "rotate") {
            let Some(angle) = try_parse_css_angle(args.trim(), position)? else {
                return Err(DssError::new(
                    position,
                    format!("invalid angle `{args}` in `rotate()`"),
                ));
            };
            transform.rotate_deg += angle;
        } else {
            return Err(DssError::new(
                position,
                format!("unsupported transform `{token}`"),
            ));
        }
    }
    Ok(transform)
}

fn parse_scale_factor(value: &str, position: usize) -> Result<f32, DssError> {
    let value = value.trim();
    let (number, scale) = if let Some(percent) = value.strip_suffix('%') {
        (percent, 0.01)
    } else {
        (value, 1.0)
    };
    let factor = parse_unitless_number(number, value, position)? * scale;
    #[allow(clippy::cast_possible_truncation)]
    let factor = factor as f32;
    if !factor.is_finite() {
        return Err(DssError::new(
            position,
            format!("invalid scale factor `{value}`"),
        ));
    }
    Ok(factor)
}

/// Parses `transform-origin: <x> [<y>]` using `left`/`center`/`right`/
/// `top`/`bottom` or percentages.
fn parse_transform_origin(value: &str, position: usize) -> Result<(f32, f32), DssError> {
    let tokens = split_top_level_whitespace(value);
    if tokens.is_empty() || tokens.len() > 2 {
        return Err(DssError::new(
            position,
            "transform-origin requires one or two position values",
        ));
    }
    parse_radial_position(&tokens, position)
}

/// Parses `animation: none | <name> <duration> [curve] [delay] [iterations] [direction] [fill-mode]`.
///
/// The keyframe table is resolved in [`super::StyleSheet::parse`] once all
/// `@keyframes` blocks in the stylesheet have been collected.
#[allow(clippy::too_many_lines)]
fn parse_animation(value: &str, position: usize) -> Result<AnimationStyle, DssError> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Ok(AnimationStyle::none());
    }
    let tokens = split_top_level_whitespace(value);
    if tokens.is_empty() {
        return Err(DssError::new(
            position,
            "animation must be `none` or `<name> <duration> [...]`",
        ));
    }

    let mut name: Option<String> = None;
    let mut duration_ms: Option<f32> = None;
    let mut delay_ms: Option<f32> = None;
    let mut curve: Option<Easing> = None;
    let mut iterations: Option<AnimationIterations> = None;
    let mut direction: Option<AnimationDirection> = None;
    let mut fill_mode: Option<AnimationFillMode> = None;

    for token in tokens {
        if is_duration_token(token) {
            let ms = parse_transition_duration(token, position)?;
            if duration_ms.is_none() {
                duration_ms = Some(ms);
            } else if delay_ms.is_none() {
                delay_ms = Some(ms);
            } else {
                return Err(DssError::new(
                    position,
                    "animation accepts at most two durations (`<duration> [delay]`)",
                ));
            }
        } else if token.eq_ignore_ascii_case("infinite") {
            if iterations.is_some() {
                return Err(DssError::new(
                    position,
                    "animation iteration count may only be set once",
                ));
            }
            iterations = Some(AnimationIterations::Infinite);
        } else if token.eq_ignore_ascii_case("normal") {
            set_once(
                &mut direction,
                AnimationDirection::Normal,
                position,
                "direction",
            )?;
        } else if token.eq_ignore_ascii_case("reverse") {
            set_once(
                &mut direction,
                AnimationDirection::Reverse,
                position,
                "direction",
            )?;
        } else if token.eq_ignore_ascii_case("alternate") {
            set_once(
                &mut direction,
                AnimationDirection::Alternate,
                position,
                "direction",
            )?;
        } else if token.eq_ignore_ascii_case("alternate-reverse") {
            set_once(
                &mut direction,
                AnimationDirection::AlternateReverse,
                position,
                "direction",
            )?;
        } else if token.eq_ignore_ascii_case("forwards") {
            set_once(
                &mut fill_mode,
                AnimationFillMode::Forwards,
                position,
                "fill-mode",
            )?;
        } else if token.eq_ignore_ascii_case("backwards") {
            set_once(
                &mut fill_mode,
                AnimationFillMode::Backwards,
                position,
                "fill-mode",
            )?;
        } else if token.eq_ignore_ascii_case("both") {
            set_once(
                &mut fill_mode,
                AnimationFillMode::Both,
                position,
                "fill-mode",
            )?;
        } else if let Ok(parsed_curve) = parse_easing(token, position) {
            set_once(&mut curve, parsed_curve, position, "timing curve")?;
        } else if let Ok(count) = token.parse::<f32>() {
            if !count.is_finite() || count < 0.0 {
                return Err(DssError::new(
                    position,
                    "animation iteration count must be finite and non-negative",
                ));
            }
            set_once(
                &mut iterations,
                AnimationIterations::Count(count),
                position,
                "iteration count",
            )?;
        } else {
            if name.is_some() {
                return Err(DssError::new(
                    position,
                    format!("unexpected token `{token}` in `animation`"),
                ));
            }
            if token.eq_ignore_ascii_case("none") {
                return Err(DssError::new(
                    position,
                    "`animation: none` cannot be combined with other tokens",
                ));
            }
            name = Some(token.to_owned());
        }
    }

    let Some(name) = name else {
        return Err(DssError::new(
            position,
            "animation requires a `@keyframes` name",
        ));
    };
    let Some(duration_ms) = duration_ms else {
        return Err(DssError::new(
            position,
            "animation requires a duration in `ms` or `s`",
        ));
    };
    Ok(AnimationStyle {
        name,
        keyframes: None,
        duration_ms,
        curve: curve.unwrap_or(Easing::SMOOTH),
        delay_ms: delay_ms.unwrap_or(0.0),
        iterations: iterations.unwrap_or(AnimationIterations::Count(1.0)),
        direction: direction.unwrap_or(AnimationDirection::Normal),
        fill_mode: fill_mode.unwrap_or(AnimationFillMode::None),
    })
}

fn set_once<T>(
    slot: &mut Option<T>,
    value: T,
    position: usize,
    label: &str,
) -> Result<(), DssError> {
    if slot.is_some() {
        return Err(DssError::new(
            position,
            format!("animation {label} may only be set once"),
        ));
    }
    *slot = Some(value);
    Ok(())
}

/// Recursive-descent evaluator for `calc()` expressions in logical pixels.
///
/// Percentages and unknown units are rejected instead of guessed, because DSS
/// values are resolved before layout knows the containing size.
struct CalcParser<'a> {
    value: &'a str,
    cursor: usize,
    position: usize,
}

impl<'a> CalcParser<'a> {
    const fn new(value: &'a str, position: usize) -> Self {
        Self {
            value,
            cursor: 0,
            position,
        }
    }

    fn parse(mut self) -> Result<f32, DssError> {
        let result = self.expression()?;
        self.skip_whitespace();
        if self.cursor != self.value.len() {
            return Err(self.error("unexpected token in `calc()`"));
        }
        Ok(result)
    }

    fn expression(&mut self) -> Result<f32, DssError> {
        let mut result = self.term()?;
        loop {
            self.skip_whitespace();
            if self.consume('+') {
                result += self.term()?;
            } else if self.consume('-') {
                result -= self.term()?;
            } else {
                return Ok(result);
            }
        }
    }

    fn term(&mut self) -> Result<f32, DssError> {
        let mut result = self.factor()?;
        loop {
            self.skip_whitespace();
            if self.consume('*') {
                result *= self.factor()?;
            } else if self.consume('/') {
                let divisor = self.factor()?;
                if divisor == 0.0 {
                    return Err(self.error("division by zero in `calc()`"));
                }
                result /= divisor;
            } else {
                return Ok(result);
            }
        }
    }

    fn factor(&mut self) -> Result<f32, DssError> {
        self.skip_whitespace();
        if self.consume('(') {
            let value = self.expression()?;
            self.skip_whitespace();
            if !self.consume(')') {
                return Err(self.error("expected `)` in `calc()`"));
            }
            return Ok(value);
        }
        if self.consume('-') {
            return Ok(-self.factor()?);
        }
        if self.consume('+') {
            return self.factor();
        }
        self.number()
    }

    fn number(&mut self) -> Result<f32, DssError> {
        let start = self.cursor;
        while self
            .peek()
            .is_some_and(|character| character.is_ascii_digit() || character == '.')
        {
            self.cursor += 1;
        }
        if start == self.cursor {
            return Err(self.error("expected a number in `calc()`"));
        }
        let number = self.value[start..self.cursor]
            .parse::<f32>()
            .map_err(|_| self.error("invalid number in `calc()`"))?;
        if self.rest().starts_with("px") || self.rest().starts_with("PX") {
            self.cursor += 2;
        } else if self.rest().starts_with('%') {
            return Err(self.error("percentages are not supported in `calc()`"));
        } else if self
            .rest()
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        {
            return Err(self.error("`calc()` supports `px` lengths and unitless numbers"));
        }
        Ok(number)
    }

    fn peek(&self) -> Option<char> {
        self.value[self.cursor..].chars().next()
    }

    fn rest(&self) -> &str {
        &self.value[self.cursor..]
    }

    fn consume(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.cursor += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(character) = self.peek() {
            if character.is_whitespace() {
                self.cursor += character.len_utf8();
            } else {
                break;
            }
        }
    }

    fn error(&self, message: impl Into<String>) -> DssError {
        DssError::new(self.position, message)
    }
}
