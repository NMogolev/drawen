use std::time::Duration;

use drawen_core::{Color, CornerRadii, Insets};
use drawen_render::{Easing, FontFamily, FontSize, FontStyle, FontWeight};

use crate::{
    Border, FocusStyle, LightTheme, PseudoClass, StyleSheet, StyleTarget, Theme, TransitionStyle,
};

use super::DssStyle;

fn resolve(source: &str, target: &StyleTarget) -> DssStyle {
    StyleSheet::parse(source)
        .expect("test stylesheet is valid")
        .resolve(target)
}

#[test]
fn resolves_the_most_specific_matching_declarations() {
    let stylesheet = StyleSheet::parse(
        r"
            * { color: #111; font-size: 13px; }
            button { background: #224466; padding: 4px 8px; }
            .primary { background: #336699; }
            #save.primary:hover { background: rgba(12, 34, 56, 0.5); }
        ",
    )
    .expect("valid DSS");
    let target = StyleTarget::new("button")
        .with_id("save")
        .with_class("primary")
        .with_state(PseudoClass::Hover);

    let style = stylesheet.resolve(&target);
    assert_eq!(style.foreground, Some(Color::rgba8(17, 17, 17, 255)));
    assert_eq!(style.background, Some(Color::rgba8(12, 34, 56, 128)));
    assert_eq!(style.padding, Some(Insets::new(4.0, 8.0, 4.0, 8.0)));
    assert_eq!(style.font_size, Some(FontSize::pixels(13.0)));
}

#[test]
fn source_order_breaks_specificity_ties() {
    let target = StyleTarget::new("button")
        .with_class("primary")
        .with_class("wide");
    let style = resolve(
        r"
            button.primary { background: #111111; }
            button.wide { background: #222222; }
        ",
        &target,
    );
    assert_eq!(style.background, Some(Color::rgba8(34, 34, 34, 255)));
}

#[test]
fn border_radius_accepts_the_css_shorthand() {
    let target = StyleTarget::new("box");
    let uniform = resolve("box { border-radius: 6px; }", &target);
    assert_eq!(uniform.corner_radius, Some(CornerRadii::all(6.0)));

    // Two values pair the diagonals; three copy the horizontal pair.
    let two = resolve("box { border-radius: 8px 2px; }", &target);
    assert_eq!(
        two.corner_radius,
        Some(CornerRadii::new(8.0, 2.0, 8.0, 2.0))
    );
    let three = resolve("box { border-radius: 8px 2px 4px; }", &target);
    assert_eq!(
        three.corner_radius,
        Some(CornerRadii::new(8.0, 2.0, 4.0, 2.0))
    );
    let four = resolve("box { border-radius: 8px 0 0 8px; }", &target);
    assert_eq!(
        four.corner_radius,
        Some(CornerRadii::new(8.0, 0.0, 0.0, 8.0))
    );

    // Each part is a full length, so `calc()` with inner spaces survives.
    let calc = resolve("box { border-radius: calc(2px * 3) 0; }", &target);
    assert_eq!(
        calc.corner_radius,
        Some(CornerRadii::new(6.0, 0.0, 6.0, 0.0))
    );
}

#[test]
fn root_per_corner_radius_collapses_to_the_largest_theme_corner() {
    let stylesheet =
        StyleSheet::parse(":root { border-radius: 2px 10px 4px 6px; }").expect("valid DSS");
    let theme = stylesheet.theme(LightTheme);
    assert!((theme.corner_radius() - 10.0).abs() < f32::EPSILON);
}

#[test]
fn border_radius_rejects_five_lengths_and_negative_values() {
    assert!(StyleSheet::parse("box { border-radius: 1px 2px 3px 4px 5px; }").is_err());
    assert!(StyleSheet::parse("box { border-radius: -2px; }").is_err());
    assert!(StyleSheet::parse("box { border-radius: 4px -1px; }").is_err());
}

#[test]
fn root_supplies_theme_tokens_without_rewriting_control_values() {
    let stylesheet = StyleSheet::parse(
        r"
            :root {
                background: #101820;
                color: #f1f3f5;
                accent-color: #2edcb3;
                gap: 12px;
                font-size: 15px;
                border-radius: 6px;
            }
            button { background: #243447; padding: 6px 10px; }
            button:hover { background: #34516b; }
            button:pressed { background: #182838; }
        ",
    )
    .expect("valid DSS");
    let theme = stylesheet.theme(LightTheme);
    let button = stylesheet.resolve(&StyleTarget::new("button"));
    let hovered = stylesheet.resolve(&StyleTarget::new("button").with_state(PseudoClass::Hover));
    let pressed = stylesheet.resolve(&StyleTarget::new("button").with_state(PseudoClass::Pressed));

    assert_eq!(theme.background(), Color::rgba8(16, 24, 32, 255));
    assert_eq!(theme.foreground(), Color::rgba8(241, 243, 245, 255));
    assert_eq!(theme.accent(), Color::rgba8(46, 220, 179, 255));
    assert!((theme.spacing() - 12.0).abs() < f32::EPSILON);
    assert!((theme.font_size() - 15.0).abs() < f32::EPSILON);
    assert!((theme.corner_radius() - 6.0).abs() < f32::EPSILON);
    // Control selectors are node styles, not global theme overrides.
    assert_eq!(theme.control_background(), LightTheme.control_background());
    assert_eq!(button.background, Some(Color::rgba8(36, 52, 71, 255)));
    assert_eq!(hovered.background, Some(Color::rgba8(52, 81, 107, 255)));
    assert_eq!(pressed.background, Some(Color::rgba8(24, 40, 56, 255)));
    assert_eq!(button.padding, Some(Insets::new(6.0, 10.0, 6.0, 10.0)));
}

#[test]
fn root_token_properties_forward_into_the_theme() {
    let stylesheet = StyleSheet::parse(
        r"
            :root {
                surface-color: #101418;
                raised-color: #1c2230;
                shadow-color: rgba(4, 8, 20, 0.6);
                scrim-color: rgba(0, 0, 0, 0.55);
                selection-color: rgba(46, 220, 179, 0.3);
                muted-color: #8a93a6;
                disabled-color: #5a6272;
                accent-foreground-color: #06121f;
                focus-ring-color: #7ee0c8;
                control-color: #232a38;
                control-hover-color: #2c3547;
                control-pressed-color: #1a2130;
                success-color: #34d399;
                warning-color: #fbbf24;
                danger-color: #f87171;
                control-padding: 6px 14px;
                animation-duration: 180ms;
            }
        ",
    )
    .expect("valid DSS");
    let theme = stylesheet.theme(LightTheme);

    assert_eq!(theme.surface(), Color::rgba8(16, 20, 24, 255));
    assert_eq!(theme.raised_surface(), Color::rgba8(28, 34, 48, 255));
    assert_eq!(theme.shadow(), Color::rgba8(4, 8, 20, 153));
    assert_eq!(theme.scrim(), Color::rgba8(0, 0, 0, 140));
    assert_eq!(theme.selection(), Color::rgba8(46, 220, 179, 77));
    assert_eq!(theme.muted_foreground(), Color::rgba8(138, 147, 166, 255));
    assert_eq!(theme.disabled_foreground(), Color::rgba8(90, 98, 114, 255));
    assert_eq!(theme.accent_foreground(), Color::rgba8(6, 18, 31, 255));
    assert_eq!(theme.focus_ring(), Color::rgba8(126, 224, 200, 255));
    assert_eq!(theme.control_background(), Color::rgba8(35, 42, 56, 255));
    assert_eq!(
        theme.control_hover_background(),
        Color::rgba8(44, 53, 71, 255)
    );
    assert_eq!(
        theme.control_pressed_background(),
        Color::rgba8(26, 33, 48, 255)
    );
    assert_eq!(theme.success(), Color::rgba8(52, 211, 153, 255));
    assert_eq!(theme.warning(), Color::rgba8(251, 191, 36, 255));
    assert_eq!(theme.danger(), Color::rgba8(248, 113, 113, 255));
    assert_eq!(theme.control_padding(), Insets::new(6.0, 14.0, 6.0, 14.0));
    assert_eq!(theme.animation_duration(), Duration::from_millis(180));
}

#[test]
fn token_scales_derive_from_root_base_values() {
    let stylesheet = StyleSheet::parse(
        r"
            :root {
                gap: 16px;
                border-radius: 4px;
                font-size: 16px;
                animation-duration: 0.2s;
            }
        ",
    )
    .expect("valid DSS");
    let theme = stylesheet.theme(LightTheme);

    assert!((theme.spacing_xs() - 8.0).abs() < f32::EPSILON);
    assert!((theme.spacing_sm() - 16.0).abs() < f32::EPSILON);
    assert!((theme.spacing_md() - 24.0).abs() < f32::EPSILON);
    assert!((theme.spacing_lg() - 32.0).abs() < f32::EPSILON);
    assert!((theme.spacing_xl() - 48.0).abs() < f32::EPSILON);
    assert!((theme.corner_radius_sm() - 2.0).abs() < f32::EPSILON);
    assert!((theme.corner_radius_md() - 4.0).abs() < f32::EPSILON);
    assert!((theme.corner_radius_lg() - 6.0).abs() < f32::EPSILON);
    assert!((theme.corner_radius_xl() - 8.0).abs() < f32::EPSILON);
    assert!((theme.font_size_sm() - 14.0).abs() < f32::EPSILON);
    assert!((theme.font_size_md() - 16.0).abs() < f32::EPSILON);
    assert!((theme.font_size_lg() - 18.0).abs() < f32::EPSILON);
    assert!((theme.font_size_xl() - 22.0).abs() < f32::EPSILON);
    assert!((theme.font_size_xxl() - 26.0).abs() < f32::EPSILON);
    assert!((theme.letter_spacing_wide() - 0.8).abs() < 1e-6);
    assert_eq!(theme.motion_fast(), Duration::from_millis(100));
    assert_eq!(theme.motion_normal(), Duration::from_millis(200));
    assert_eq!(theme.motion_slow(), Duration::from_millis(400));
}

#[test]
fn focus_style_cascades_per_node_and_feeds_the_root_default() {
    let stylesheet = StyleSheet::parse(
        r"
            :root { focus-style: bar; }
            button { focus-style: underline; }
            button:disabled { focus-style: none; }
        ",
    )
    .expect("valid DSS");
    assert_eq!(stylesheet.theme(LightTheme).focus_style(), FocusStyle::Bar);
    assert_eq!(
        resolve(
            "button { focus-style: underline; } button:disabled { focus-style: none; }",
            &StyleTarget::new("button")
        )
        .focus_style,
        Some(FocusStyle::Underline)
    );
    assert_eq!(
        resolve(
            "button { focus-style: underline; } button:disabled { focus-style: none; }",
            &StyleTarget::new("button").with_state(PseudoClass::Disabled)
        )
        .focus_style,
        Some(FocusStyle::None)
    );
    // Without a declaration the node keeps no opinion of its own.
    assert_eq!(
        resolve("button { color: #111; }", &StyleTarget::new("button")).focus_style,
        None
    );
}

#[test]
fn focus_style_border_is_a_valid_keyword() {
    assert_eq!(
        resolve(
            "code-view { focus-style: border; }",
            &StyleTarget::new("code-view")
        )
        .focus_style,
        Some(FocusStyle::Border)
    );
}

#[test]
fn invalid_focus_style_is_an_error() {
    let error = StyleSheet::parse("button { focus-style: glow; }").expect_err("invalid keyword");
    assert!(error.to_string().contains("focus-style"));
}

#[test]
fn explicit_tokens_win_over_derived_root_values() {
    let stylesheet = StyleSheet::parse(
        r"
            :root {
                background: #101820;
                accent-color: #2edcb3;
                surface-color: #20242c;
                selection-color: #123456;
                focus-ring-color: #abcdef;
            }
        ",
    )
    .expect("valid DSS");
    let theme = stylesheet.theme(LightTheme);
    assert_eq!(theme.surface(), Color::rgba8(32, 36, 44, 255));
    assert_eq!(theme.selection(), Color::rgba8(18, 52, 86, 255));
    assert_eq!(theme.focus_ring(), Color::rgba8(171, 205, 239, 255));

    // Without explicit tokens the historic derivations still apply.
    let derived = StyleSheet::parse(
        r"
            :root { background: #101820; accent-color: #2edcb3; }
        ",
    )
    .expect("valid DSS")
    .theme(LightTheme);
    assert_eq!(derived.surface(), Color::rgba8(16, 24, 32, 255));
    assert_eq!(
        derived.selection(),
        Color::rgba8(46, 220, 179, 255).with_alpha(0.24)
    );
    assert_eq!(derived.focus_ring(), Color::rgba8(46, 220, 179, 255));
}

#[test]
fn token_group_allocates_only_when_declared_and_merges_across_rules() {
    let plain = resolve("button { background: #111; }", &StyleTarget::new("button"));
    assert!(plain.tokens.is_none());

    let root = resolve(
        r"
            :root { shadow-color: #000000; }
            :root { scrim-color: #111111; }
        ",
        &StyleTarget::root(),
    );
    let tokens = root.tokens.expect("token rules allocate the group");
    assert_eq!(tokens.shadow, Some(Color::rgba8(0, 0, 0, 255)));
    assert_eq!(tokens.scrim, Some(Color::rgba8(17, 17, 17, 255)));
}

#[test]
fn parses_animation_duration_units_and_rejects_invalid_values() {
    for (value, milliseconds) in [("0", 0), ("120ms", 120), ("0.2s", 200), ("1s", 1000)] {
        let theme = StyleSheet::parse(&format!(":root {{ animation-duration: {value}; }}"))
            .expect("valid duration")
            .theme(LightTheme);
        assert_eq!(
            theme.animation_duration(),
            Duration::from_millis(milliseconds),
            "value {value}"
        );
    }
    for value in ["fast", "-5ms", "10", "1.5", "ms"] {
        assert!(
            StyleSheet::parse(&format!(":root {{ animation-duration: {value}; }}")).is_err(),
            "value {value} must be rejected"
        );
    }
}

#[test]
fn parses_transition_duration_and_curve_in_either_order() {
    let expected = |duration: f32, curve: Easing| Some(TransitionStyle { duration, curve });
    for (value, transition) in [
        ("80ms", expected(80.0, Easing::SMOOTH)),
        ("0.25s", expected(250.0, Easing::SMOOTH)),
        ("0", expected(0.0, Easing::SMOOTH)),
        ("120ms smooth", expected(120.0, Easing::SMOOTH)),
        ("120ms linear", expected(120.0, Easing::LINEAR)),
        ("120ms ease", expected(120.0, Easing::EASE)),
        ("120ms ease-in", expected(120.0, Easing::EASE_IN)),
        ("ease-out 120ms", expected(120.0, Easing::EASE_OUT)),
        ("ease-in-out 120ms", expected(120.0, Easing::EASE_IN_OUT)),
        ("120ms micro", expected(120.0, Easing::MICRO)),
        ("120ms enter", expected(120.0, Easing::ENTER)),
        ("120ms exit", expected(120.0, Easing::EXIT)),
        ("120ms EASE-OUT", expected(120.0, Easing::EASE_OUT)),
        (
            "120ms cubic-bezier(0.25, 0.1, 0.25, 1)",
            expected(120.0, Easing::EASE),
        ),
    ] {
        let style = resolve(
            &format!("button {{ transition: {value}; }}"),
            &StyleTarget::new("button"),
        );
        assert_eq!(style.transition, transition, "value {value}");
    }

    // A state rule replaces the resting transition for that state only.
    let stylesheet = StyleSheet::parse(
        "button { transition: 200ms linear; } button:hover { transition: 40ms ease-out; }",
    )
    .expect("valid DSS");
    assert_eq!(
        stylesheet.resolve(&StyleTarget::new("button")).transition,
        expected(200.0, Easing::LINEAR)
    );
    assert_eq!(
        stylesheet
            .resolve(&StyleTarget::new("button").with_state(PseudoClass::Hover))
            .transition,
        expected(40.0, Easing::EASE_OUT)
    );
}

#[test]
fn rejects_invalid_transition_values() {
    for (value, message) in [
        ("100", "transition requires a duration"),
        ("ease", "transition requires a duration"),
        ("120ms 200ms", "transition takes a single duration"),
        ("ease ease-in", "transition takes a single curve"),
        ("120ms bounce", "invalid transition curve"),
        ("-120ms", "non-negative"),
        ("1e39s", "out of range"),
        ("120ms cubic-bezier(1, 2)", "four numbers"),
        ("120ms cubic-bezier(1, 2, 3, four)", "invalid number"),
    ] {
        let error = StyleSheet::parse(&format!("button {{ transition: {value}; }}"))
            .expect_err(&format!("`transition: {value}` must be rejected"));
        assert!(
            error.message().contains(message),
            "unexpected error for `transition: {value}`: {}",
            error.message()
        );
    }
}

#[test]
fn transition_opacity_and_elevation_never_inherit() {
    let root = resolve(
        ":root { transition: 120ms linear; opacity: 0.5; elevation: 4px; backdrop-blur: 12px; }",
        &StyleTarget::root(),
    );
    assert_eq!(
        root.transition,
        Some(TransitionStyle {
            duration: 120.0,
            curve: Easing::LINEAR,
        })
    );
    assert_eq!(root.opacity, Some(0.5));
    assert_eq!(root.elevation, Some(4.0));
    assert_eq!(root.backdrop_blur, Some(12.0));

    let mut child = DssStyle::default();
    child.inherit_from(&root);
    assert_eq!(child.transition, None, "transition never inherits");
    assert_eq!(child.opacity, None, "opacity never inherits");
    assert_eq!(child.elevation, None, "elevation never inherits");
    assert_eq!(child.backdrop_blur, None, "backdrop-blur never inherits");
}

#[test]
fn parses_opacity_numbers_and_percentages() {
    for (value, opacity) in [
        ("0", 0.0),
        ("0.25", 0.25),
        ("50%", 0.5),
        ("1", 1.0),
        ("12.5%", 0.125),
        // Out-of-range values clamp instead of failing, as in CSS.
        ("1.5", 1.0),
        ("150%", 1.0),
        ("-0.5", 0.0),
    ] {
        let style = resolve(
            &format!("button {{ opacity: {value}; }}"),
            &StyleTarget::new("button"),
        );
        assert_eq!(style.opacity, Some(opacity), "value {value}");
    }
    for value in ["faded", "1px", "nan", "inf", "1e400"] {
        assert!(
            StyleSheet::parse(&format!("button {{ opacity: {value}; }}")).is_err(),
            "value {value} must be rejected"
        );
    }
}

#[test]
fn parses_elevation_lengths_and_clamps_them() {
    for (value, elevation) in [
        ("0", 0.0),
        ("0px", 0.0),
        ("2px", 2.0),
        ("0.5px", 0.5),
        ("calc(1px + 3px)", 4.0),
        ("200px", 64.0),
        ("1e30px", 64.0),
    ] {
        let style = resolve(
            &format!("button {{ elevation: {value}; }}"),
            &StyleTarget::new("button"),
        );
        assert_eq!(style.elevation, Some(elevation), "value {value}");
    }
    for value in [
        "-2",
        "-2px",
        "calc(-2px)",
        "2",
        "high",
        "2em",
        "nan",
        "1e39px",
    ] {
        assert!(
            StyleSheet::parse(&format!("button {{ elevation: {value}; }}")).is_err(),
            "value {value} must be rejected"
        );
    }
}

#[test]
fn parses_backdrop_blur_and_backdrop_filter() {
    for (declaration, expected) in [
        ("backdrop-blur: none", 0.0),
        ("backdrop-blur: 0", 0.0),
        ("backdrop-blur: 0px", 0.0),
        ("backdrop-blur: 12px", 12.0),
        ("backdrop-blur: calc(4px + 8px)", 12.0),
        ("backdrop-blur: 500px", 256.0),
        ("backdrop-filter: none", 0.0),
        ("backdrop-filter: blur(0)", 0.0),
        ("backdrop-filter: blur(16px)", 16.0),
        ("backdrop-filter: BLUR(calc(2px * 5))", 10.0),
        ("backdrop-filter: blur(999px)", 256.0),
    ] {
        let style = resolve(
            &format!("box {{ {declaration}; }}"),
            &StyleTarget::new("box"),
        );
        assert_eq!(style.backdrop_blur, Some(expected), "{declaration}");
    }
    for declaration in [
        "backdrop-blur: -4px",
        "backdrop-blur: 12",
        "backdrop-blur: blur(12px)",
        "backdrop-filter: 12px",
        "backdrop-filter: blur(-4px)",
        "backdrop-filter: blur(12)",
        "backdrop-filter: saturate(-0.5)",
        "backdrop-filter: brightness(-10%)",
        "backdrop-filter: invert(1)",
        "backdrop-filter: blur(8px) hue-rotate(90deg)",
    ] {
        assert!(
            StyleSheet::parse(&format!("box {{ {declaration}; }}")).is_err(),
            "`{declaration}` must be rejected"
        );
    }

    let chained = resolve(
        "box { backdrop-filter: blur(12px) saturate(140%) brightness(1.1); }",
        &StyleTarget::new("box"),
    );
    assert_eq!(chained.backdrop_blur, Some(12.0));
    assert!((chained.backdrop_saturation.unwrap() - 1.4).abs() < 1e-5);
    assert!((chained.backdrop_brightness.unwrap() - 1.1).abs() < 1e-5);

    let color_only = resolve(
        "box { backdrop-filter: saturate(1.5) brightness(90%); }",
        &StyleTarget::new("box"),
    );
    assert_eq!(color_only.backdrop_blur, Some(0.0));
    assert!((color_only.backdrop_saturation.unwrap() - 1.5).abs() < 1e-5);
    assert!((color_only.backdrop_brightness.unwrap() - 0.9).abs() < 1e-5);

    // `backdrop-filter: none` resets blur, saturation, and brightness in the cascade.
    let reset = resolve(
        "box { backdrop-filter: blur(10px) saturate(1.6) brightness(1.2); } box.plain { backdrop-filter: none; }",
        &StyleTarget::new("box").with_class("plain"),
    );
    assert_eq!(reset.backdrop_blur, Some(0.0));
    assert_eq!(reset.backdrop_saturation, Some(1.0));
    assert_eq!(reset.backdrop_brightness, Some(1.0));

    let theme = StyleSheet::parse(":root { backdrop-filter: blur(14px); }")
        .expect("valid DSS")
        .theme(LightTheme);
    assert_eq!(theme.backdrop_blur(), 14.0);
    let plain = StyleSheet::parse("").expect("valid DSS").theme(LightTheme);
    assert_eq!(plain.backdrop_blur(), 0.0);
}

#[test]
fn theme_motion_curve_follows_the_fallback_and_shadow_follows_the_token() {
    let empty = StyleSheet::parse("").expect("empty sheet is valid");
    let theme = empty.theme(LightTheme);
    assert_eq!(theme.motion_curve(), LightTheme.motion_curve());
    assert_eq!(theme.shadow_color(), LightTheme.shadow_color());

    // `transition` styles nodes, not the theme: a root rule never changes
    // the theme curve, while the shadow token feeds the shadow color.
    let theme = StyleSheet::parse(":root { transition: 400ms linear; shadow-color: #ff0000; }")
        .expect("valid DSS")
        .theme(LightTheme);
    assert_eq!(theme.motion_curve(), LightTheme.motion_curve());
    assert_eq!(theme.animation_duration(), LightTheme.animation_duration());
    assert_eq!(theme.shadow_color(), Color::rgb(1.0, 0.0, 0.0));
}

#[test]
fn muted_and_disabled_follow_root_color_without_explicit_tokens() {
    let theme = StyleSheet::parse(":root { color: #ff0000; }")
        .expect("valid DSS")
        .theme(LightTheme);
    assert_eq!(theme.muted_foreground(), Color::rgba(1.0, 0.0, 0.0, 0.7));
    assert_eq!(theme.disabled_foreground(), theme.muted_foreground());

    let plain = StyleSheet::parse("").expect("valid DSS").theme(LightTheme);
    assert_eq!(plain.muted_foreground(), LightTheme.muted_foreground());
    assert_eq!(
        plain.disabled_foreground(),
        LightTheme.disabled_foreground()
    );
}

#[test]
fn supports_comments_and_comma_separated_selectors() {
    let stylesheet = StyleSheet::parse(
        "/* shared state */ button:hover, .preview { border: 2px solid #abcdef; }",
    )
    .expect("valid DSS");
    let hover = stylesheet.resolve(&StyleTarget::new("button").with_state(PseudoClass::Hover));
    let preview = stylesheet.resolve(&StyleTarget::new("image").with_class("preview"));

    assert_eq!(hover.border, preview.border);
    assert!((hover.border.expect("border declaration").width - 2.0).abs() < f32::EPSILON);
}

#[test]
fn parses_border_colors_that_contain_spaces() {
    let style = resolve(
        "button { border: 2px solid rgba(12, 34, 56, 0.5); }",
        &StyleTarget::new("button"),
    );
    assert_eq!(
        style.border,
        Some(Border::new(2.0, Color::rgba8(12, 34, 56, 128)))
    );
}

#[test]
fn parses_all_documented_color_forms() {
    let cases = [
        ("transparent", Color::TRANSPARENT),
        ("black", Color::BLACK),
        ("white", Color::WHITE),
        ("#abc", Color::rgba8(0xaa, 0xbb, 0xcc, 255)),
        ("#abcd", Color::rgba8(0xaa, 0xbb, 0xcc, 0xdd)),
        ("#a1b2c3", Color::rgba8(0xa1, 0xb2, 0xc3, 255)),
        ("#a1b2c3d4", Color::rgba8(0xa1, 0xb2, 0xc3, 0xd4)),
        ("rgb(1, 2, 3)", Color::rgba8(1, 2, 3, 255)),
        ("rgb( 1 , 2 , 3 )", Color::rgba8(1, 2, 3, 255)),
        ("rgba(1, 2, 3, 0.5)", Color::rgba8(1, 2, 3, 128)),
        ("rgba(1, 2, 3, 50%)", Color::rgba8(1, 2, 3, 128)),
        ("rgba(1, 2, 3, 0)", Color::rgba8(1, 2, 3, 0)),
    ];
    for (source, expected) in cases {
        let style = resolve(
            &format!("button {{ background: {source}; }}"),
            &StyleTarget::new("button"),
        );
        assert_eq!(style.background, Some(expected), "color `{source}`");
    }
}

#[test]
fn parses_all_padding_shorthands() {
    let cases = [
        ("1px", Insets::all(1.0)),
        ("1px 2px", Insets::new(1.0, 2.0, 1.0, 2.0)),
        ("1px 2px 3px", Insets::new(1.0, 2.0, 3.0, 2.0)),
        ("1px 2px 3px 4px", Insets::new(1.0, 2.0, 3.0, 4.0)),
        ("0", Insets::all(0.0)),
    ];
    for (source, expected) in cases {
        let style = resolve(
            &format!("button {{ padding: {source}; }}"),
            &StyleTarget::new("button"),
        );
        assert_eq!(style.padding, Some(expected), "padding `{source}`");
    }
}

#[test]
fn parses_font_family_size_weight_and_style() {
    let style = resolve(
        r#"button {
            font-family: "Ubuntu", 'Noto Sans', sans-serif;
            font-size: 18px;
            font-weight: 700;
            font-style: oblique;
        }"#,
        &StyleTarget::new("button"),
    );

    assert_eq!(
        style.font_families.as_deref(),
        Some(
            [
                FontFamily::new("Ubuntu"),
                FontFamily::new("Noto Sans"),
                FontFamily::new("sans-serif"),
            ]
            .as_slice()
        )
    );
    assert_eq!(style.font_size, Some(FontSize::pixels(18.0)));
    assert_eq!(style.font_weight, Some(FontWeight::BOLD));
    assert_eq!(style.font_style, Some(FontStyle::Oblique));
}

#[test]
fn resolves_point_sizes_and_font_weight_keywords() {
    let style = resolve(
        "text { font-size: 12pt; font-weight: normal; font-style: normal; }",
        &StyleTarget::new("text"),
    );
    assert_eq!(style.font_size, Some(FontSize::points(12.0)));
    assert!((style.font_size_pixels(96.0).expect("size") - 16.0).abs() < f32::EPSILON);
    assert_eq!(style.font_weight, Some(FontWeight::NORMAL));
    assert_eq!(style.font_style, Some(FontStyle::Normal));

    let bold = resolve("text { font-weight: bold; }", &StyleTarget::new("text"));
    assert_eq!(bold.font_weight, Some(FontWeight::BOLD));
}

#[test]
fn font_properties_inherit_from_parent_styles() {
    let root = resolve(
        ":root { font-family: Root; font-size: 10px; font-weight: 300; font-style: italic; }",
        &StyleTarget::root(),
    );
    let mut child = DssStyle::default();
    child.inherit_from(&root);

    assert_eq!(child.font_families, root.font_families);
    assert_eq!(child.font_size, root.font_size);
    assert_eq!(child.font_weight, root.font_weight);
    assert_eq!(child.font_style, root.font_style);
}

#[test]
fn rejects_invalid_font_values() {
    for (property, value) in [
        ("font-size", "12"),
        ("font-size", "-1px"),
        ("font-size", "large"),
        ("font-weight", "950"),
        ("font-weight", "heavy"),
        ("font-style", "slanted"),
        ("font-family", "\"\""),
        ("font-family", "Ubuntu,,Sans"),
    ] {
        let source = format!("button {{ {property}: {value}; }}");
        let error = StyleSheet::parse(&source)
            .expect_err(&format!("`{property}: {value}` must be rejected"));
        assert!(
            error.message().contains("font"),
            "unexpected error for `{property}: {value}`: {}",
            error.message()
        );
    }
}

#[test]
fn accepts_crlf_and_unicode_comments() {
    let style = resolve(
        "/* привет 🦀 */\r\nbutton {\r\n  background: #102030;\r\n}\r\n",
        &StyleTarget::new("button"),
    );
    assert_eq!(style.background, Some(Color::rgba8(16, 32, 48, 255)));
}

#[test]
fn rejects_unknown_properties_and_invalid_values() {
    let error = StyleSheet::parse("button { float: left; }").expect_err("property is unsupported");
    assert!(error.message().contains("unsupported property `float`"));
    assert_eq!(error.position(), 16);

    let error = StyleSheet::parse("button { padding: -1px; }").expect_err("negative padding");
    assert!(error.message().contains("non-negative"));

    let error = StyleSheet::parse("button { padding: 1px 2px 3px 4px 5px; }")
        .expect_err("five padding values are invalid");
    assert!(error.message().contains("between one and four"));
}

#[test]
fn rejects_universal_selectors_followed_by_a_type_name() {
    let error = StyleSheet::parse("*button { background: #000; }")
        .expect_err("`*button` is not a type selector");
    assert!(error.message().contains("unsupported selector syntax"));

    assert!(StyleSheet::parse("*.primary { background: #000; }").is_ok());
    assert!(StyleSheet::parse("#id.primary:hover { background: #000; }").is_ok());
}

#[test]
fn reports_the_position_of_selector_errors() {
    let error = StyleSheet::parse("button { background: #000; }\n:not { color: #fff; }")
        .expect_err("bare functional pseudo-class");
    assert!(error.message().contains("unsupported pseudo-class `:not`"));
    assert_eq!(error.position(), 30);
}

#[test]
fn custom_pseudo_classes_parse_and_match_application_states() {
    let stylesheet = StyleSheet::parse(
        r"
            field { border: 1px solid #cccccc; }
            field:invalid { border: 1px solid #ff0000; }
            field:dirty:invalid { background: #fff0f0; }
        ",
    )
    .expect("custom states are valid selectors");
    let plain = stylesheet.resolve(&StyleTarget::new("field"));
    let invalid =
        stylesheet.resolve(&StyleTarget::new("field").with_state(PseudoClass::custom("invalid")));
    let both = stylesheet.resolve(
        &StyleTarget::new("field")
            .with_state(PseudoClass::custom("dirty"))
            .with_state(PseudoClass::custom("invalid")),
    );

    assert_eq!(
        plain.border,
        Some(Border::new(1.0, Color::rgba8(204, 204, 204, 255)))
    );
    assert_eq!(
        invalid.border,
        Some(Border::new(1.0, Color::rgba8(255, 0, 0, 255)))
    );
    assert_eq!(both.background, Some(Color::rgba8(255, 240, 240, 255)));
    assert_eq!(PseudoClass::custom("Invalid").name(), "invalid");
}

#[test]
fn custom_pseudo_class_names_are_case_insensitive() {
    let style = resolve(
        "field:INVALID { color: #ff0000; }",
        &StyleTarget::new("field").with_state(PseudoClass::custom("Invalid")),
    );
    assert_eq!(style.foreground, Some(Color::rgba8(255, 0, 0, 255)));
}

#[test]
fn custom_states_work_inside_not_and_count_as_class_specificity() {
    let source = r"
        button { color: #111111; }
        button:not(:dirty) { color: #222222; }
        button:dirty { color: #aa0000; }
    ";
    let dirty = resolve(
        source,
        &StyleTarget::new("button").with_state(PseudoClass::custom("dirty")),
    );
    let clean = resolve(source, &StyleTarget::new("button"));
    assert_eq!(dirty.foreground, Some(Color::rgba8(170, 0, 0, 255)));
    assert_eq!(clean.foreground, Some(Color::rgba8(34, 34, 34, 255)));
}

#[test]
fn reserved_pseudo_class_names_stay_errors_when_bare() {
    for source in [
        "div:root { color: #000; }",
        "button:not { color: #000; }",
        "button:is { color: #000; }",
        "button:nth-child { color: #000; }",
    ] {
        assert!(
            StyleSheet::parse(source).is_err(),
            "`{source}` must be rejected"
        );
    }
}

#[test]
fn empty_sheet_and_universal_selectors_are_valid() {
    assert_eq!(StyleSheet::parse("").expect("empty sheet").rules(), []);
    let style = resolve(
        "* { color: #010203; }",
        &StyleTarget::empty().with_class("anything"),
    );
    assert_eq!(style.foreground, Some(Color::rgba8(1, 2, 3, 255)));
}

fn nested_target() -> StyleTarget {
    let stack = StyleTarget::new("stack");
    let card = StyleTarget::new("box")
        .with_class("card")
        .with_child_position(0, 2)
        .with_parent(&stack);
    StyleTarget::new("button")
        .with_class("primary")
        .with_child_position(1, 2)
        .with_parent(&card)
}

#[test]
fn matches_descendant_and_child_combinators() {
    let target = nested_target();
    let cases = [
        ("button", true),
        ("box button", true),
        ("stack button", true),
        ("stack > button", false),
        ("box > button", true),
        ("stack > box > button", true),
        ("#missing button", false),
        ("stack > box > button.primary", true),
        ("stack > box > button.danger", false),
        ("box .primary", true),
    ];
    for (source, expected) in cases {
        let stylesheet = StyleSheet::parse(&format!("{source} {{ color: #010203; }}"))
            .unwrap_or_else(|error| panic!("`{source}` must parse: {error}"));
        let matched = stylesheet.resolve(&target).foreground.is_some();
        assert_eq!(matched, expected, "selector `{source}`");
    }
}

#[test]
fn matches_structural_pseudo_classes() {
    let first = StyleTarget::new("button").with_child_position(0, 3);
    let middle = StyleTarget::new("button").with_child_position(1, 3);
    let last = StyleTarget::new("button").with_child_position(2, 3);
    let only = StyleTarget::new("button").with_child_position(0, 1);
    let detached = StyleTarget::new("button");
    let cases = [
        (":first-child", &[true, false, false, true, false]),
        (":last-child", &[false, false, true, true, false]),
        (":only-child", &[false, false, false, true, false]),
        (":nth-child(2)", &[false, true, false, false, false]),
        (":nth-child(odd)", &[true, false, true, true, false]),
        (":nth-child(even)", &[false, true, false, false, false]),
        (":nth-child(2n+1)", &[true, false, true, true, false]),
        (":nth-child(-n+2)", &[true, true, false, true, false]),
    ];
    for (source, expected) in cases {
        let stylesheet = StyleSheet::parse(&format!("button{source} {{ color: #010203; }}"))
            .unwrap_or_else(|error| panic!("`{source}` must parse: {error}"));
        for (target, expected) in [&first, &middle, &last, &only, &detached]
            .into_iter()
            .zip(expected)
        {
            assert_eq!(
                stylesheet.resolve(target).foreground.is_some(),
                *expected,
                "selector `{source}`"
            );
        }
    }
}

#[test]
fn matches_negation_and_matches_any_pseudo_classes() {
    let danger = StyleTarget::new("button").with_class("danger");
    let primary = StyleTarget::new("button").with_class("primary");

    let style = StyleSheet::parse(
        r"
            button:not(.danger) { color: #010101; }
            button:is(.primary, .secondary) { background: #020202; }
            button:not(.danger, .primary) { border-radius: 3px; }
        ",
    )
    .expect("valid DSS");

    assert_eq!(
        style.resolve(&primary).foreground,
        Some(Color::rgba8(1, 1, 1, 255))
    );
    assert_eq!(
        style.resolve(&primary).background,
        Some(Color::rgba8(2, 2, 2, 255))
    );
    assert_eq!(style.resolve(&primary).corner_radius, None);
    assert_eq!(
        style.resolve(&danger).background,
        None,
        ":is() must not match an unrelated class"
    );
}

#[test]
fn combinator_rules_keep_css_specificity_and_source_order() {
    let target = nested_target();
    let style = resolve(
        r"
            button { background: #111111; }
            box button { background: #222222; }
            .card .primary { background: #333333; }
            stack > box > button.primary { background: #444444; }
        ",
        &target,
    );
    // `.card .primary` has two class components and outranks the later rule,
    // which only has one class and three type components. Combinators do not
    // change specificity; their compounds add to it like any other selector.
    assert_eq!(style.background, Some(Color::rgba8(0x33, 0x33, 0x33, 255)));
}

#[test]
fn expands_custom_properties_and_fallbacks() {
    let style = resolve(
        r"
            :root {
                --space: 6px;
                --brand: #224466;
                --alpha: rgba(1, 2, 3, 0.5);
            }
            button {
                padding: var(--space) calc(var(--space) * 2);
                background: var(--brand);
                color: var(--undefined, #abcdef);
                border-radius: var(--undefined, 3px);
                gap: var(--space);
                border: var(--space) solid var(--alpha);
            }
        ",
        &StyleTarget::new("button"),
    );

    assert_eq!(style.padding, Some(Insets::new(6.0, 12.0, 6.0, 12.0)));
    assert_eq!(style.background, Some(Color::rgba8(34, 68, 102, 255)));
    assert_eq!(style.foreground, Some(Color::rgba8(0xab, 0xcd, 0xef, 255)));
    assert_eq!(style.corner_radius, Some(CornerRadii::all(3.0)));
    assert_eq!(style.spacing, Some(6.0));
    assert_eq!(
        style.border,
        Some(Border::new(6.0, Color::rgba8(1, 2, 3, 128)))
    );
}

#[test]
fn later_custom_property_definitions_win() {
    let style = resolve(
        ":root { --tone: #111111; } :root { --tone: #222222; } button { color: var(--tone); }",
        &StyleTarget::new("button"),
    );
    assert_eq!(style.foreground, Some(Color::rgba8(34, 34, 34, 255)));
}

#[test]
fn rejects_broken_custom_properties() {
    let error = StyleSheet::parse(":root { --tone: #111; } button { color: var(--missing); }")
        .expect_err("undefined custom property must fail");
    assert!(error.message().contains("undefined custom property"));

    let error =
        StyleSheet::parse(":root { --a: var(--b); --b: var(--a); } button { color: var(--a); }")
            .expect_err("cycles must fail");
    assert!(error.message().contains("32 levels"));

    let error = StyleSheet::parse("button { color: var(red); }")
        .expect_err("var() needs a custom property name");
    assert!(error.message().contains("custom property name"));
}

#[test]
fn important_declarations_override_specificity() {
    let stylesheet = StyleSheet::parse(
        r"
            button { color: #111111 !important; background: #222222 !important; }
            #save { color: #333333; background: #444444; }
            #save { background: #555555 !important; }
        ",
    )
    .expect("valid DSS");
    let style = stylesheet.resolve(&StyleTarget::new("button").with_id("save"));

    assert_eq!(style.foreground, Some(Color::rgba8(0x11, 0x11, 0x11, 255)));
    assert_eq!(style.background, Some(Color::rgba8(0x55, 0x55, 0x55, 255)));
}

#[test]
fn parses_named_hsl_and_modern_rgb_colors() {
    let cases = [
        ("rebeccapurple", Color::rgba8(0x66, 0x33, 0x99, 255)),
        ("OrangeRed", Color::rgba8(0xff, 0x45, 0x00, 255)),
        ("hsl(120, 100%, 25%)", Color::rgba8(0, 128, 0, 255)),
        ("hsl(0deg 100% 50%)", Color::rgba8(255, 0, 0, 255)),
        ("hsla(240, 100%, 50%, 0.5)", Color::rgba8(0, 0, 255, 128)),
        ("rgb(255 0 0 / 50%)", Color::rgba8(255, 0, 0, 128)),
        ("rgb(100% 0% 0%)", Color::rgba8(255, 0, 0, 255)),
        ("rgb(0 0 0 / 0.25)", Color::rgba8(0, 0, 0, 64)),
    ];
    for (source, expected) in cases {
        let style = resolve(
            &format!("button {{ background: {source}; }}"),
            &StyleTarget::new("button"),
        );
        assert_eq!(style.background, Some(expected), "color `{source}`");
    }
}

#[test]
fn evaluates_calc_expressions() {
    let style = resolve(
        r"
            button {
                padding: calc(2px * 3) calc((10px + 5px) / 3);
                gap: calc(2 * 4px);
                font-size: calc(12px + 2px);
            }
        ",
        &StyleTarget::new("button"),
    );

    assert_eq!(style.padding, Some(Insets::new(6.0, 5.0, 6.0, 5.0)));
    assert_eq!(style.spacing, Some(8.0));
    assert_eq!(style.font_size, Some(FontSize::pixels(14.0)));
}

#[test]
fn parses_size_properties() {
    let style = resolve(
        r"
            .dialog {
                width: 320px;
                height: calc(200px + 20px);
                min-width: 240px;
                min-height: 120px;
                max-width: 480px;
                max-height: 360px;
            }
        ",
        &StyleTarget::empty().with_class("dialog"),
    );

    assert_eq!(style.width, Some(320.0));
    assert_eq!(style.height, Some(220.0));
    assert_eq!(style.min_width, Some(240.0));
    assert_eq!(style.min_height, Some(120.0));
    assert_eq!(style.max_width, Some(480.0));
    assert_eq!(style.max_height, Some(360.0));
}

#[test]
fn rejects_unsupported_calc_and_color_syntax() {
    for source in [
        "button { padding: calc(100% - 4px); }",
        "button { padding: calc(1px / 0); }",
        "button { padding: calc(4em); }",
        "button { background: hsl(0, 50, 50); }",
        "button { background: rgb(1 2); }",
        "button { background: rgb(1, 2, 3, 4, 5); }",
    ] {
        assert!(
            StyleSheet::parse(source).is_err(),
            "`{source}` must be rejected"
        );
    }
}

#[test]
fn rejects_malformed_extended_selectors() {
    for source in [
        "button > { color: #000; }",
        "button:not() { color: #000; }",
        "button:not(.a > .b) { color: #000; }",
        "button:nth-child(foo) { color: #000; }",
        "button:nth-child() { color: #000; }",
        "button:unknown() { color: #000; }",
        "box > > button { color: #000; }",
    ] {
        let error = StyleSheet::parse(source).expect_err(&format!("`{source}` must be rejected"));
        assert!(!error.message().is_empty(), "`{source}` has a message");
    }
}

#[test]
fn random_utf8_source_never_panics() {
    const ALPHABET: &[char] = &[
        'a', 'Z', '0', '-', '_', '.', '#', ':', '*', '{', '}', ';', ',', '(', ')', '%', '#', ' ',
        '\t', '\r', '\n', '/', '\\', '"', '🦀', 'я', 'é',
    ];
    let alphabet_len = u32::try_from(ALPHABET.len()).expect("alphabet fits u32");
    let mut state = 0x1234_5678_u32;
    for _ in 0..2000 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let length = usize::try_from(state % 64).expect("modulo fits usize");
        let mut source = String::new();
        for _ in 0..length {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let index = usize::try_from(state % alphabet_len).expect("modulo fits usize");
            source.push(ALPHABET[index]);
        }
        let result = std::panic::catch_unwind(|| StyleSheet::parse(&source));
        assert!(result.is_ok(), "parser panicked on source {source:?}");
    }
}

#[test]
fn parses_linear_and_radial_gradients_with_oklab_and_cascade() {
    use drawen_render::{GradientKind, GradientSpace};

    let linear = resolve(
        "box { background: linear-gradient(180deg in oklab, rgba(255, 255, 255, 0.2), #000000 75%, #112233); }",
        &StyleTarget::new("box"),
    );
    assert_eq!(linear.background, None);
    let g = linear.background_gradient.expect("linear gradient");
    assert_eq!(g.space(), GradientSpace::Oklab);
    assert_eq!(g.kind(), GradientKind::Linear { angle: 90.0 });
    assert_eq!(g.stops().len(), 3);
    assert!((g.stops()[0].offset - 0.0).abs() < 1e-5);
    assert!((g.stops()[1].offset - 0.75).abs() < 1e-5);
    assert!((g.stops()[2].offset - 1.0).abs() < 1e-5);

    let to_right = resolve(
        "box { background: linear-gradient(to right, #ff0000, #00ff00, #0000ff); }",
        &StyleTarget::new("box"),
    );
    let g = to_right.background_gradient.expect("to right gradient");
    assert_eq!(g.kind(), GradientKind::Linear { angle: 0.0 });
    assert!((g.stops()[1].offset - 0.5).abs() < 1e-5);

    let radial = resolve(
        "box { background: radial-gradient(circle 80% at 30% 20% in oklab, #ffffff, transparent); }",
        &StyleTarget::new("box"),
    );
    let g = radial.background_gradient.expect("radial gradient");
    assert_eq!(g.space(), GradientSpace::Oklab);
    match g.kind() {
        GradientKind::Radial { center, radius } => {
            assert!((center.0 - 0.3).abs() < 1e-5);
            assert!((center.1 - 0.2).abs() < 1e-5);
            assert!((radius - 0.8).abs() < 1e-5);
        }
        other @ GradientKind::Linear { .. } => {
            panic!("expected radial gradient, got {other:?}")
        }
    }

    // Cascade: solid background overrides gradient and vice versa.
    let solid_wins = resolve(
        "box { background: linear-gradient(#fff, #000); } box.flat { background: #123456; }",
        &StyleTarget::new("box").with_class("flat"),
    );
    assert_eq!(
        solid_wins.background,
        Some(Color::rgba8(0x12, 0x34, 0x56, 255))
    );
    assert_eq!(solid_wins.background_gradient, None);

    let grad_wins = resolve(
        "box { background: #123456; } box.lit { background: linear-gradient(to top, #000, #fff); }",
        &StyleTarget::new("box").with_class("lit"),
    );
    assert_eq!(grad_wins.background, None);
    assert!(grad_wins.background_gradient.is_some());

    for bad in [
        "background: linear-gradient(#fff)",
        "background: linear-gradient(to sideways, #fff, #000)",
        "background: linear-gradient(180deg in lab, #fff, #000)",
        "background: radial-gradient(#fff)",
        "background: radial-gradient(0% at 50% 50%, #fff, #000)",
    ] {
        assert!(
            StyleSheet::parse(&format!("box {{ {bad}; }}")).is_err(),
            "`{bad}` must be rejected"
        );
    }
}

#[test]
fn parses_per_side_borders_and_cascades_with_shorthand() {
    let style = resolve(
        r"
            .panel {
                border: 1px solid rgba(255, 255, 255, 0.1);
                border-top: 1px solid rgba(255, 255, 255, 0.3);
                border-bottom: 2px solid #000000;
            }
        ",
        &StyleTarget::new("box").with_class("panel"),
    );
    let sides = style.resolved_border_sides().expect("border sides");
    assert_eq!(
        sides.top,
        Some(Border::new(1.0, Color::rgba8(255, 255, 255, 77)))
    );
    assert_eq!(
        sides.right,
        Some(Border::new(1.0, Color::rgba8(255, 255, 255, 26)))
    );
    assert_eq!(
        sides.left,
        Some(Border::new(1.0, Color::rgba8(255, 255, 255, 26)))
    );
    assert_eq!(
        sides.bottom,
        Some(Border::new(2.0, Color::rgba8(0, 0, 0, 255)))
    );
    assert!(sides.uniform().is_none());

    let divider = resolve(
        ".tab { border-bottom: 2px solid #3366ff; }",
        &StyleTarget::new("box").with_class("tab"),
    );
    assert_eq!(divider.border, None);
    let sides = divider.resolved_border_sides().expect("bottom border");
    assert_eq!(sides.top, None);
    assert_eq!(
        sides.bottom,
        Some(Border::new(2.0, Color::rgba8(0x33, 0x66, 0xff, 255)))
    );

    // `border: none` clears earlier per-side borders.
    let cleared = resolve(
        ".tab { border-top: 1px solid #fff; } .tab.flat { border: none; }",
        &StyleTarget::new("box").with_class("tab").with_class("flat"),
    );
    assert_eq!(
        cleared.resolved_border_sides().unwrap().uniform(),
        Some(Border::NONE)
    );
}

#[test]
fn parses_box_shadows_including_inset_colored_and_multilayer() {
    use crate::BoxShadow;

    let style = resolve(
        r"
            .window {
                box-shadow:
                    0 8px 24px rgba(0, 0, 0, 0.4),
                    0 0 12px 2px #6366f1,
                    inset 0 1px 0 rgba(255, 255, 255, 0.25),
                    -2px -4px 6px -1px #ff0000;
            }
        ",
        &StyleTarget::new("box").with_class("window"),
    );
    let shadows = style.box_shadows.as_deref().expect("box shadows");
    assert_eq!(shadows.len(), 4);
    assert_eq!(
        shadows[0],
        BoxShadow::outer(0.0, 8.0, 24.0, 0.0, Color::rgba8(0, 0, 0, 102))
    );
    assert_eq!(
        shadows[1],
        BoxShadow::outer(0.0, 0.0, 12.0, 2.0, Color::rgba8(0x63, 0x66, 0xf1, 255))
    );
    assert_eq!(
        shadows[2],
        BoxShadow::inner(0.0, 1.0, 0.0, 0.0, Color::rgba8(255, 255, 255, 64))
    );
    assert_eq!(
        shadows[3],
        BoxShadow::outer(-2.0, -4.0, 6.0, -1.0, Color::rgba8(255, 0, 0, 255))
    );

    let none = resolve(
        ".window { box-shadow: 0 4px 8px #000; } .window.flat { box-shadow: none; }",
        &StyleTarget::new("box")
            .with_class("window")
            .with_class("flat"),
    );
    assert_eq!(none.box_shadows.as_deref(), Some(&[][..]));

    for bad in [
        "box-shadow: 4px #000",
        "box-shadow: 0 4px -2px #000",
        "box-shadow: inset inset 0 1px #fff",
        "box-shadow: 0 1px 2px 3px 4px #000",
        "box-shadow: 0 1px #fff #000",
    ] {
        assert!(
            StyleSheet::parse(&format!("box {{ {bad}; }}")).is_err(),
            "`{bad}` must be rejected"
        );
    }
}

#[test]
fn parses_squircle_and_liquid_glass_properties() {
    let style = resolve(
        r"
            .glass {
                border-radius: 16px;
                border-squircle: 4.5;
                backdrop-filter: blur(18px) saturate(1.4) brightness(1.05);
                backdrop-refraction: 10px;
                backdrop-chromatic: 1.5px;
            }
        ",
        &StyleTarget::new("box").with_class("glass"),
    );
    assert_eq!(style.corner_squircle, Some(4.5));
    let corners = style.shape_corners_or(0.0);
    assert_eq!(corners.radii, CornerRadii::all(16.0));
    assert_eq!(corners.squircle, 4.5);

    let filter = style.backdrop_filter();
    assert_eq!(filter.blur, 18.0);
    assert!((filter.saturation - 1.4).abs() < 1e-5);
    assert!((filter.brightness - 1.05).abs() < 1e-5);
    assert_eq!(filter.refraction, 10.0);
    assert_eq!(filter.chromatic, 1.5);

    assert_eq!(
        resolve("box { border-squircle: round; }", &StyleTarget::new("box")).corner_squircle,
        Some(2.0)
    );
    assert_eq!(
        resolve(
            "box { border-squircle: squircle; }",
            &StyleTarget::new("box")
        )
        .corner_squircle,
        Some(4.0)
    );
    assert_eq!(
        resolve("box { border-squircle: 20; }", &StyleTarget::new("box")).corner_squircle,
        Some(8.0)
    );
    assert_eq!(
        resolve(
            "box { backdrop-refraction: none; backdrop-chromatic: none; }",
            &StyleTarget::new("box")
        )
        .backdrop_refraction,
        Some(0.0)
    );

    for bad in [
        "border-squircle: 1.5",
        "border-squircle: -3",
        "border-squircle: 4px",
        "backdrop-refraction: -2px",
        "backdrop-chromatic: -1px",
    ] {
        assert!(
            StyleSheet::parse(&format!("box {{ {bad}; }}")).is_err(),
            "`{bad}` must be rejected"
        );
    }
}

#[test]
fn parses_transform_and_transform_origin() {
    use super::TransformStyle;

    let style = resolve(
        r"
            .dock-icon {
                transform: translate(-4px, 8px) translateY(-2px) scale(1.2) scaleX(0.5) rotate(45deg);
                transform-origin: left bottom;
            }
        ",
        &StyleTarget::new("box").with_class("dock-icon"),
    );
    let tr = style.transform.expect("transform");
    assert!((tr.translate_x - (-4.0)).abs() < 1e-5);
    assert!((tr.translate_y - 6.0).abs() < 1e-5);
    assert!((tr.scale_x - 0.6).abs() < 1e-5);
    assert!((tr.scale_y - 1.2).abs() < 1e-5);
    assert!((tr.rotate_deg - 45.0).abs() < 1e-5);
    assert_eq!(style.transform_origin, Some((0.0, 1.0)));

    let reset = resolve(
        "box { transform: scale(0.95); } box.idle { transform: none; }",
        &StyleTarget::new("box").with_class("idle"),
    );
    assert_eq!(reset.transform, Some(TransformStyle::IDENTITY));

    for bad in [
        "transform: translate(10)",
        "transform: scale(1, 2, 3)",
        "transform: rotate(90px)",
        "transform: skew(10deg)",
        "transform-origin: 10% 20% 30%",
    ] {
        assert!(
            StyleSheet::parse(&format!("box {{ {bad}; }}")).is_err(),
            "`{bad}` must be rejected"
        );
    }
}

#[test]
fn parses_keyframes_and_animation_declarations() {
    use super::{AnimationDirection, AnimationFillMode, AnimationIterations};

    let sheet = StyleSheet::parse(
        r"
            :root { --peak: 1.08; }
            .urgent {
                animation: pulse 1.2s ease-in-out 100ms infinite alternate both;
            }
            .urgent.quiet {
                animation: none;
            }
            @keyframes pulse {
                0%, 100% { opacity: 0.6; transform: scale(0.96); }
                50% { opacity: 1; transform: scale(1.08); }
            }
        ",
    )
    .expect("valid keyframes stylesheet");

    let kf = sheet.keyframes("pulse").expect("pulse keyframes");
    assert_eq!(kf.frames.len(), 3);
    assert!((kf.frames[0].offset - 0.0).abs() < 1e-5);
    assert!((kf.frames[1].offset - 0.5).abs() < 1e-5);
    assert!((kf.frames[2].offset - 1.0).abs() < 1e-5);

    let urgent = sheet.resolve(&StyleTarget::new("box").with_class("urgent"));
    let anim = urgent.animation.expect("animation");
    assert_eq!(anim.name, "pulse");
    assert!(anim.keyframes.is_some());
    assert!((anim.duration_ms - 1200.0).abs() < 1e-3);
    assert!((anim.delay_ms - 100.0).abs() < 1e-3);
    assert_eq!(anim.curve, Easing::EASE_IN_OUT);
    assert_eq!(anim.iterations, AnimationIterations::Infinite);
    assert_eq!(anim.direction, AnimationDirection::Alternate);
    assert_eq!(anim.fill_mode, AnimationFillMode::Both);

    let quiet = sheet.resolve(
        &StyleTarget::new("box")
            .with_class("urgent")
            .with_class("quiet"),
    );
    assert!(quiet.animation.expect("none animation").is_none());

    for bad in [
        "box { animation: missing 200ms; }",
        "@media screen { box { opacity: 1; } }",
        "@keyframes empty { }",
        "@keyframes bad { 150% { opacity: 1; } }",
        "@keyframes p { from { opacity: 0; } to { opacity: 1; } } box { animation: p; }",
    ] {
        assert!(StyleSheet::parse(bad).is_err(), "`{bad}` must be rejected");
    }
}

#[test]
fn scoped_custom_properties_override_locally_and_inherit() {
    let sheet = StyleSheet::parse(
        r"
            :root { --accent: #3b82f6; --surface: #111111; }
            .dock { --accent: #22c55e; }
            .urgent { --accent: #ef4444; }
            button { background: var(--accent); color: var(--surface); }
        ",
    )
    .expect("valid scoped vars");
    assert!(sheet.uses_scoped_custom_properties());

    let plain = sheet.resolve(&StyleTarget::new("button"));
    assert_eq!(plain.background, Some(Color::rgba8(0x3b, 0x82, 0xf6, 255)));

    let urgent = sheet.resolve(&StyleTarget::new("button").with_class("urgent"));
    assert_eq!(urgent.background, Some(Color::rgba8(0xef, 0x44, 0x44, 255)));

    // Inheriting `.dock`'s scoped `--accent` into a child `button`:
    let dock = sheet.resolve(&StyleTarget::new("box").with_class("dock"));
    let child = sheet.resolve_with_context(
        &StyleTarget::new("button"),
        &super::MediaContext::default(),
        dock.custom_properties.as_deref(),
    );
    assert_eq!(child.background, Some(Color::rgba8(0x22, 0xc5, 0x5e, 255)));
    assert_eq!(child.foreground, Some(Color::rgba8(0x11, 0x11, 0x11, 255)));
}

#[test]
fn parses_and_evaluates_media_queries() {
    use super::{MediaColorScheme, MediaContext};

    let sheet = StyleSheet::parse(
        r"
            :root { --surface: #101014; }
            .panel { background: var(--surface); width: 240px; transition: 150ms; }
            @media (prefers-color-scheme: light) {
                :root { --surface: #f4f6f8; }
            }
            @media (prefers-reduced-motion: reduce) {
                .panel { transition: 0ms; }
            }
            @media (max-width: 720px) and (prefers-color-scheme: dark) {
                .panel { width: 64px; }
            }
        ",
    )
    .expect("valid @media stylesheet");
    assert!(sheet.uses_media_queries());
    assert!(sheet.uses_viewport_media_queries());

    let dark = MediaContext {
        color_scheme: MediaColorScheme::Dark,
        reduced_motion: false,
        viewport_width: Some(1200.0),
    };
    let light = MediaContext {
        color_scheme: MediaColorScheme::Light,
        reduced_motion: true,
        viewport_width: Some(1200.0),
    };
    let compact_dark = MediaContext {
        color_scheme: MediaColorScheme::Dark,
        reduced_motion: false,
        viewport_width: Some(640.0),
    };

    let target = StyleTarget::new("box").with_class("panel");
    let s_dark = sheet.resolve_with_media(&target, &dark);
    assert_eq!(s_dark.background, Some(Color::rgba8(0x10, 0x10, 0x14, 255)));
    assert_eq!(s_dark.width, Some(240.0));
    assert_eq!(s_dark.transition.expect("transition").duration, 150.0);

    let s_light = sheet.resolve_with_media(&target, &light);
    assert_eq!(
        s_light.background,
        Some(Color::rgba8(0xf4, 0xf6, 0xf8, 255))
    );
    assert_eq!(s_light.transition.expect("transition").duration, 0.0);

    let s_compact = sheet.resolve_with_media(&target, &compact_dark);
    assert_eq!(s_compact.width, Some(64.0));

    for bad in [
        "@media { box { opacity: 1; } }",
        "@media (prefers-color-scheme: sepia) { box { opacity: 1; } }",
        "@media (prefers-reduced-motion: maybe) { box { opacity: 1; } }",
        "@media (min-height: 400px) { box { opacity: 1; } }",
    ] {
        assert!(StyleSheet::parse(bad).is_err(), "`{bad}` must be rejected");
    }
}

#[test]
fn parses_typography_and_margin_properties_with_inheritance() {
    use drawen_render::{LineHeight, Tracking};

    let sheet = StyleSheet::parse(
        r"
            :root {
                line-height: 1.5;
                letter-spacing: 0.5px;
                tracking: wide;
                cap-height-centering: true;
                grid-snap: true;
            }
            .item {
                margin: 4px 8px;
                margin-bottom: 12px;
                line-height: 22px;
                letter-spacing: -0.25px;
                tracking: tight;
            }
        ",
    )
    .expect("valid typography & margin");

    let root = sheet.resolve(&StyleTarget::root());
    assert_eq!(root.line_height, Some(LineHeight::Factor(1.5)));
    assert_eq!(root.letter_spacing, Some(0.5));
    assert_eq!(root.tracking, Some(Tracking::Wide));
    assert_eq!(root.cap_height_centering, Some(true));
    assert_eq!(root.grid_snap, Some(true));

    let mut child = sheet.resolve(&StyleTarget::new("text"));
    child.inherit_from(&root);
    assert_eq!(child.line_height, Some(LineHeight::Factor(1.5)));
    assert_eq!(child.tracking, Some(Tracking::Wide));
    assert_eq!(child.cap_height_centering, Some(true));
    assert_eq!(child.grid_snap, Some(true));

    let item = sheet.resolve(&StyleTarget::new("box").with_class("item"));
    assert_eq!(item.margin, Some(Insets::new(4.0, 8.0, 12.0, 8.0)));
    assert_eq!(item.line_height, Some(LineHeight::Pixels(22.0)));
    assert_eq!(item.letter_spacing, Some(-0.25));
    assert_eq!(item.tracking, Some(Tracking::Tight));
}
