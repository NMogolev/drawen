//! Drawen Style Sheets: a typed, CSS-inspired cascade for retained widgets.
//!
//! The implementation is split into a parser, a selector engine, typed
//! declaration values, the resolved style payload, and the theme adapter so
//! each concern can grow without turning one file into a monolith.

mod error;
mod parser;
mod selector;
mod style;
mod theme;
mod value;
mod variables;

#[cfg(test)]
mod tests;

pub use error::DssError;
pub use selector::{Ancestors, ChildPosition, PseudoClass, Selector, StyleTarget};
pub use style::{
    AnimationDirection, AnimationFillMode, AnimationIterations, AnimationStyle, DssStyle,
    DssTokens, Keyframe, Keyframes, TransformStyle, TransitionStyle,
};
pub use theme::DssTheme;

use std::{collections::HashMap, str::FromStr, sync::Arc};

use parser::ParsedRule;
use variables::CustomProperties;

/// Rule index bucketed by the rightmost compound's most selective key
/// (`id > first class > type > universal`), plus a separate `:root` bucket.
///
/// Every rule lives in exactly one bucket as `(cascade_rank, rule_index)`, so
/// resolving a target only inspects rules that could plausibly match and never
/// visits the same rule twice.
#[derive(Clone, Debug, Default, PartialEq)]
struct RuleIndex {
    root: Vec<(usize, usize)>,
    by_id: HashMap<String, Vec<(usize, usize)>>,
    by_class: HashMap<String, Vec<(usize, usize)>>,
    by_type: HashMap<String, Vec<(usize, usize)>>,
    universal: Vec<(usize, usize)>,
    is_empty: bool,
}

impl RuleIndex {
    fn from_cascade(cascade: &[usize], rules: &[StyleRule]) -> Self {
        let mut index = Self {
            is_empty: cascade.is_empty(),
            ..Self::default()
        };
        for (rank, &rule_index) in cascade.iter().enumerate() {
            let selector = &rules[rule_index].selector;
            if selector.is_root {
                index.root.push((rank, rule_index));
            } else if let Some(subject) = selector.compounds.last() {
                if let Some(id) = &subject.id {
                    index
                        .by_id
                        .entry(id.clone())
                        .or_default()
                        .push((rank, rule_index));
                } else if let Some(class) = subject.classes.first() {
                    index
                        .by_class
                        .entry(class.clone())
                        .or_default()
                        .push((rank, rule_index));
                } else if let Some(type_name) = &subject.type_name {
                    index
                        .by_type
                        .entry(type_name.clone())
                        .or_default()
                        .push((rank, rule_index));
                } else {
                    index.universal.push((rank, rule_index));
                }
            } else {
                index.universal.push((rank, rule_index));
            }
        }
        index
    }

    fn collect_candidates(&self, target: &StyleTarget, out: &mut Vec<(usize, usize)>) {
        out.clear();
        if self.is_empty {
            return;
        }
        if target.is_root {
            out.extend_from_slice(&self.root);
            return;
        }
        out.extend_from_slice(&self.universal);
        if let Some(type_name) = &target.type_name
            && let Some(bucket) = self.by_type.get(type_name)
        {
            out.extend_from_slice(bucket);
        }
        if let Some(id) = &target.id
            && let Some(bucket) = self.by_id.get(id)
        {
            out.extend_from_slice(bucket);
        }
        for class in &target.classes {
            if let Some(bucket) = self.by_class.get(class) {
                out.extend_from_slice(bucket);
            }
        }
        out.sort_unstable_by_key(|&(rank, _)| rank);
    }
}

/// A parsed DSS stylesheet.
///
/// DSS uses a deliberately small CSS-compatible subset for UI styling. It
/// supports type, id, class, and state selectors; descendant and child
/// combinators; structural pseudo-classes; `:not()`/`:is()`; custom properties
/// with `var()`; `calc()`; `!important`; the `:root` rule; typed visual
/// properties; and size properties that the runtime folds into the constraints
/// it offers a child.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleSheet {
    rules: Vec<StyleRule>,
    /// Named `@keyframes` animation sequences declared in this stylesheet.
    keyframes: HashMap<String, Arc<Keyframes>>,
    /// Indexed normal-layer rules ordered by `(specificity, source order)`.
    normal_index: RuleIndex,
    /// Indexed `!important` rules applied after every normal declaration.
    important_index: RuleIndex,
    /// True when any rule uses `:first-child`, `:last-child`, `:only-child`, or
    /// `:nth-child`.
    uses_structural_pseudo_classes: bool,
    /// True when any rule references `:disabled`, `:checked`, or `:selected`.
    uses_semantic_states: bool,
}

impl StyleSheet {
    /// Parses a stylesheet from UTF-8 DSS source.
    ///
    /// Unknown properties, unsupported selector syntax, and invalid values are
    /// rejected rather than silently ignored. This keeps stylesheet mistakes
    /// visible while DSS remains a typed subset of CSS.
    ///
    /// # Errors
    ///
    /// Returns [`DssError`] when `source` is not valid DSS.
    pub fn parse(source: &str) -> Result<Self, DssError> {
        let parsed = parser::Parser::new(source).parse_sheet()?;
        let properties = collect_custom_properties(&parsed.rules);

        let mut keyframes = HashMap::with_capacity(parsed.keyframes.len());
        for block in parsed.keyframes {
            let mut frames: Vec<Keyframe> = Vec::with_capacity(block.frames.len());
            for raw_frame in block.frames {
                let mut frame_style = DssStyle::default();
                for declaration in raw_frame.declarations {
                    if declaration.property.starts_with("--") {
                        continue;
                    }
                    let value = variables::substitute(
                        &declaration.value,
                        &properties,
                        declaration.position,
                    )?;
                    value::set_property(
                        &mut frame_style,
                        &declaration.property,
                        value.trim(),
                        declaration.position,
                    )?;
                }
                if let Some(existing) = frames
                    .iter_mut()
                    .find(|f| (f.offset - raw_frame.offset).abs() <= f32::EPSILON)
                {
                    existing.style.apply(&frame_style);
                } else {
                    frames.push(Keyframe {
                        offset: raw_frame.offset,
                        style: frame_style,
                    });
                }
            }
            frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
            keyframes.insert(
                block.name.clone(),
                Arc::new(Keyframes {
                    name: block.name,
                    frames,
                }),
            );
        }

        let mut rules = Vec::with_capacity(parsed.rules.len());
        for rule in parsed.rules {
            let mut style = DssStyle::default();
            let mut important = DssStyle::default();
            for declaration in rule.declarations {
                if declaration.property.starts_with("--") {
                    if declaration.property.len() == 2 {
                        return Err(DssError::new(
                            declaration.position,
                            "custom properties require a name after `--`",
                        ));
                    }
                    continue;
                }
                let value =
                    variables::substitute(&declaration.value, &properties, declaration.position)?;
                let target = if declaration.important {
                    &mut important
                } else {
                    &mut style
                };
                value::set_property(
                    target,
                    &declaration.property,
                    value.trim(),
                    declaration.position,
                )?;
                if declaration.property == "animation"
                    && let Some(animation) = target.animation.as_mut()
                    && !animation.name.is_empty()
                {
                    let Some(resolved) = keyframes.get(&animation.name) else {
                        return Err(DssError::new(
                            declaration.position,
                            format!("unknown `@keyframes` name `{}`", animation.name),
                        ));
                    };
                    animation.keyframes = Some(Arc::clone(resolved));
                }
            }
            rules.push(StyleRule {
                selector: rule.selector,
                style,
                important,
            });
        }
        let mut stylesheet = Self {
            rules,
            keyframes,
            normal_index: RuleIndex::default(),
            important_index: RuleIndex::default(),
            uses_structural_pseudo_classes: false,
            uses_semantic_states: false,
        };
        stylesheet.rebuild_cascade();
        Ok(stylesheet)
    }

    /// Returns the stylesheet rules in source order.
    #[must_use]
    pub fn rules(&self) -> &[StyleRule] {
        &self.rules
    }

    /// Returns a named `@keyframes` definition from this stylesheet, if present.
    #[must_use]
    pub fn keyframes(&self, name: &str) -> Option<&Arc<Keyframes>> {
        self.keyframes.get(name)
    }

    /// Returns whether any rule in this stylesheet uses structural
    /// pseudo-classes (`:first-child`, `:last-child`, `:only-child`,
    /// `:nth-child`).
    #[must_use]
    pub const fn uses_structural_pseudo_classes(&self) -> bool {
        self.uses_structural_pseudo_classes
    }

    /// Returns whether any rule in this stylesheet references semantic states
    /// (`:disabled`, `:checked`, `:selected`).
    #[must_use]
    pub const fn uses_semantic_states(&self) -> bool {
        self.uses_semantic_states
    }

    /// Resolves all matching rules for `target` using CSS specificity and
    /// source order.
    ///
    /// The returned style is sparse: a missing value means that no matching
    /// rule supplied it. Widgets can therefore use a local value, the resolved
    /// DSS value, or their semantic theme default in that order.
    #[must_use]
    pub fn resolve(&self, target: &StyleTarget) -> DssStyle {
        let mut resolved = DssStyle::default();
        let mut candidates = Vec::new();
        self.normal_index
            .collect_candidates(target, &mut candidates);
        for &(_, index) in &candidates {
            let rule = &self.rules[index];
            if rule.selector.matches(target) {
                resolved.apply(&rule.style);
            }
        }
        // `!important` declarations form a second cascade layer: no normal
        // declaration can override them, regardless of specificity.
        if !self.important_index.is_empty {
            self.important_index
                .collect_candidates(target, &mut candidates);
            for &(_, index) in &candidates {
                let rule = &self.rules[index];
                if rule.selector.matches(target) {
                    resolved.apply(&rule.important);
                }
            }
        }
        resolved
    }

    fn rebuild_cascade(&mut self) {
        let mut normal = Vec::new();
        let mut important = Vec::new();
        let mut uses_structural = false;
        let mut uses_semantic = false;
        for (index, rule) in self.rules.iter().enumerate() {
            uses_structural |= rule.selector.uses_structural_pseudo_classes();
            uses_semantic |= rule.selector.uses_semantic_states();
            if !rule.style.is_empty() {
                normal.push(index);
            }
            if !rule.important.is_empty() {
                important.push(index);
            }
        }
        let sort = |cascade: &mut Vec<usize>, rules: &[StyleRule]| {
            cascade.sort_by_key(|index| {
                let rule = &rules[*index];
                (rule.selector.specificity(), *index)
            });
        };
        sort(&mut normal, &self.rules);
        sort(&mut important, &self.rules);
        self.normal_index = RuleIndex::from_cascade(&normal, &self.rules);
        self.important_index = RuleIndex::from_cascade(&important, &self.rules);
        self.uses_structural_pseudo_classes = uses_structural;
        self.uses_semantic_states = uses_semantic;
    }

    /// Resolves the sheet into a [`Theme`](crate::Theme) while preserving
    /// missing values from `fallback`.
    ///
    /// `:root` supplies global semantic values. Control-specific selectors are
    /// resolved per node by the runtime and are intentionally not mapped onto
    /// the semantic theme.
    #[must_use]
    pub fn theme<T: crate::Theme>(&self, fallback: T) -> DssTheme<T> {
        DssTheme::new(fallback, self)
    }
}

impl FromStr for StyleSheet {
    type Err = DssError;

    fn from_str(source: &str) -> Result<Self, Self::Err> {
        Self::parse(source)
    }
}

/// A single selector and declaration block from a [`StyleSheet`].
#[derive(Clone, Debug, PartialEq)]
pub struct StyleRule {
    selector: Selector,
    style: DssStyle,
    important: DssStyle,
}

impl StyleRule {
    /// Returns the selector that identifies matching targets.
    #[must_use]
    pub const fn selector(&self) -> &Selector {
        &self.selector
    }

    /// Returns the normal declarations defined by this rule.
    #[must_use]
    pub const fn style(&self) -> &DssStyle {
        &self.style
    }

    /// Returns the declarations this rule marked `!important`.
    ///
    /// The runtime applies this layer after every normal declaration, so it is
    /// exposed mainly for tooling that inspects a parsed stylesheet.
    #[must_use]
    pub const fn important_style(&self) -> &DssStyle {
        &self.important
    }
}

/// Collects custom properties into a global token map in source order.
///
/// DSS custom properties are stylesheet tokens, not per-selector values: every
/// definition contributes to the same map and later definitions win. This is a
/// deliberate simplification over browser CSS that keeps the typed resolution
/// path free of per-node variable environments.
fn collect_custom_properties(rules: &[ParsedRule]) -> CustomProperties {
    let mut properties = HashMap::new();
    for rule in rules {
        for declaration in &rule.declarations {
            if declaration.property.starts_with("--") && declaration.property.len() > 2 {
                properties.insert(declaration.property.clone(), declaration.value.clone());
            }
        }
    }
    properties
}
