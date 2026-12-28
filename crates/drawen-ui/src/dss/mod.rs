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
    DssTokens, Keyframe, Keyframes, MediaColorScheme, MediaCondition, MediaContext, TransformStyle,
    TransitionStyle,
};
pub use theme::DssTheme;

use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::Arc,
};

use parser::{ParsedRule, RawDeclaration};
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
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleSheet {
    rules: Vec<StyleRule>,
    /// Named `@keyframes` animation sequences declared in this stylesheet.
    keyframes: HashMap<String, Arc<Keyframes>>,
    /// Unconditional `:root` custom properties used as the default variable
    /// scope for every node.
    root_vars: CustomProperties,
    /// Indexed normal-layer rules ordered by `(specificity, source order)`.
    normal_index: RuleIndex,
    /// Indexed `!important` rules applied after every normal declaration.
    important_index: RuleIndex,
    /// True when any rule uses `:first-child`, `:last-child`, `:only-child`, or
    /// `:nth-child`.
    uses_structural_pseudo_classes: bool,
    /// True when any rule references `:disabled`, `:checked`, or `:selected`.
    uses_semantic_states: bool,
    /// True when any rule is guarded by `@media`.
    uses_media_queries: bool,
    /// True when any `@media` rule checks `min-width` or `max-width`.
    uses_viewport_media_queries: bool,
    /// True when any non-`:root` or `@media`-guarded rule defines `--*`.
    uses_scoped_custom_properties: bool,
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
    #[allow(clippy::too_many_lines)]
    pub fn parse(source: &str) -> Result<Self, DssError> {
        let parsed = parser::Parser::new(source).parse_sheet()?;
        let (all_properties, root_vars, dynamic_vars) = collect_custom_properties(&parsed.rules);
        let uses_scoped_custom_properties = !dynamic_vars.is_empty();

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
                        &all_properties,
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
            let mut deferred = Vec::new();
            let mut deferred_important = Vec::new();
            let is_scoped_rule = !rule.selector.is_root || !rule.media.is_empty();
            for declaration in rule.declarations {
                if declaration.property.starts_with("--") {
                    if declaration.property.len() == 2 {
                        return Err(DssError::new(
                            declaration.position,
                            "custom properties require a name after `--`",
                        ));
                    }
                    if is_scoped_rule {
                        let target = if declaration.important {
                            &mut important
                        } else {
                            &mut style
                        };
                        target
                            .custom_properties
                            .get_or_insert_with(Box::<HashMap<String, String>>::default)
                            .insert(declaration.property, declaration.value);
                    }
                    continue;
                }
                let needs_defer =
                    uses_scoped_custom_properties && declaration.value.contains("var(");
                let value = variables::substitute(
                    &declaration.value,
                    &all_properties,
                    declaration.position,
                )?;
                let mut check_style = DssStyle::default();
                let target = if needs_defer {
                    &mut check_style
                } else if declaration.important {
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
                if needs_defer {
                    if declaration.important {
                        deferred_important.push(declaration);
                    } else {
                        deferred.push(declaration);
                    }
                }
            }
            rules.push(StyleRule {
                selector: rule.selector,
                media: rule.media,
                style,
                important,
                deferred,
                deferred_important,
            });
        }
        let mut stylesheet = Self {
            rules,
            keyframes,
            root_vars,
            normal_index: RuleIndex::default(),
            important_index: RuleIndex::default(),
            uses_structural_pseudo_classes: false,
            uses_semantic_states: false,
            uses_media_queries: false,
            uses_viewport_media_queries: false,
            uses_scoped_custom_properties,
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

    /// Returns whether any rule in this stylesheet is guarded by `@media`.
    #[must_use]
    pub const fn uses_media_queries(&self) -> bool {
        self.uses_media_queries
    }

    /// Returns whether any `@media` rule checks `min-width` or `max-width`.
    #[must_use]
    pub const fn uses_viewport_media_queries(&self) -> bool {
        self.uses_viewport_media_queries
    }

    /// Returns whether any non-`:root` or `@media`-guarded rule declares a
    /// `--*` custom property.
    #[must_use]
    pub const fn uses_scoped_custom_properties(&self) -> bool {
        self.uses_scoped_custom_properties
    }

    /// Resolves all matching rules for `target` using CSS specificity and
    /// source order under the default [`MediaContext`].
    #[must_use]
    pub fn resolve(&self, target: &StyleTarget) -> DssStyle {
        self.resolve_with_context(target, &MediaContext::default(), None)
    }

    /// Resolves all matching rules for `target` under `media`.
    #[must_use]
    pub fn resolve_with_media(&self, target: &StyleTarget, media: &MediaContext) -> DssStyle {
        self.resolve_with_context(target, media, None)
    }

    /// Resolves all matching rules for `target` under `media` with optional
    /// scoped `--*` custom properties inherited from the parent node.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn resolve_with_context(
        &self,
        target: &StyleTarget,
        media: &MediaContext,
        inherited_vars: Option<&HashMap<String, String>>,
    ) -> DssStyle {
        let mut resolved = DssStyle::default();
        let mut candidates = Vec::new();
        let mut deferred_normal: Vec<&RawDeclaration> = Vec::new();
        let mut deferred_important: Vec<&RawDeclaration> = Vec::new();

        self.normal_index
            .collect_candidates(target, &mut candidates);
        for &(_, index) in &candidates {
            let rule = &self.rules[index];
            if !rule.media.is_empty() && !media.matches_all(&rule.media) {
                continue;
            }
            if rule.selector.matches(target) {
                resolved.apply(&rule.style);
                if !rule.deferred.is_empty() {
                    deferred_normal.extend(rule.deferred.iter());
                }
            }
        }
        // `!important` declarations form a second cascade layer: no normal
        // declaration can override them, regardless of specificity.
        if !self.important_index.is_empty {
            self.important_index
                .collect_candidates(target, &mut candidates);
            for &(_, index) in &candidates {
                let rule = &self.rules[index];
                if !rule.media.is_empty() && !media.matches_all(&rule.media) {
                    continue;
                }
                if rule.selector.matches(target) {
                    resolved.apply(&rule.important);
                    if !rule.deferred_important.is_empty() {
                        deferred_important.extend(rule.deferred_important.iter());
                    }
                }
            }
        }

        if !deferred_normal.is_empty() || !deferred_important.is_empty() {
            let mut vars = self.root_vars.clone();
            if self.uses_media_queries && !target.is_root {
                for &(_, index) in &self.normal_index.root {
                    let rule = &self.rules[index];
                    if !rule.media.is_empty()
                        && media.matches_all(&rule.media)
                        && let Some(root_media_vars) = &rule.style.custom_properties
                    {
                        for (k, v) in root_media_vars.as_ref() {
                            vars.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            if let Some(parent_vars) = inherited_vars {
                for (k, v) in parent_vars {
                    vars.insert(k.clone(), v.clone());
                }
            }
            if let Some(own_vars) = &resolved.custom_properties {
                for (k, v) in own_vars.as_ref() {
                    vars.insert(k.clone(), v.clone());
                }
            }
            for decl in deferred_normal.into_iter().chain(deferred_important) {
                if let Ok(expanded) = variables::substitute(&decl.value, &vars, decl.position) {
                    let _ = value::set_property(
                        &mut resolved,
                        &decl.property,
                        expanded.trim(),
                        decl.position,
                    );
                    if decl.property == "animation"
                        && let Some(animation) = resolved.animation.as_mut()
                        && !animation.name.is_empty()
                        && let Some(kf) = self.keyframes.get(&animation.name)
                    {
                        animation.keyframes = Some(Arc::clone(kf));
                    }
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
        let mut uses_media = false;
        let mut uses_viewport_media = false;
        for (index, rule) in self.rules.iter().enumerate() {
            uses_structural |= rule.selector.uses_structural_pseudo_classes();
            uses_semantic |= rule.selector.uses_semantic_states();
            if !rule.media.is_empty() {
                uses_media = true;
                if rule
                    .media
                    .iter()
                    .any(|c| matches!(c, MediaCondition::MinWidth(_) | MediaCondition::MaxWidth(_)))
                {
                    uses_viewport_media = true;
                }
            }
            if !rule.style.is_empty() || !rule.deferred.is_empty() {
                normal.push(index);
            }
            if !rule.important.is_empty() || !rule.deferred_important.is_empty() {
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
        self.uses_media_queries = uses_media;
        self.uses_viewport_media_queries = uses_viewport_media;
    }

    /// Resolves the sheet into a [`Theme`](crate::Theme) while preserving
    /// missing values from `fallback`.
    #[must_use]
    pub fn theme<T: crate::Theme>(&self, fallback: T) -> DssTheme<T> {
        DssTheme::new(fallback, self)
    }

    /// Resolves the sheet into a [`Theme`](crate::Theme) under an explicit
    /// [`MediaContext`].
    #[must_use]
    pub fn theme_with_media<T: crate::Theme>(
        &self,
        fallback: T,
        media: MediaContext,
    ) -> DssTheme<T> {
        DssTheme::with_media(fallback, self, media)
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
    media: Vec<MediaCondition>,
    style: DssStyle,
    important: DssStyle,
    deferred: Vec<RawDeclaration>,
    deferred_important: Vec<RawDeclaration>,
}

impl StyleRule {
    /// Returns the selector that identifies matching targets.
    #[must_use]
    pub const fn selector(&self) -> &Selector {
        &self.selector
    }

    /// Returns the `@media` conditions guarding this rule (empty if unconditional).
    #[must_use]
    pub fn media(&self) -> &[MediaCondition] {
        &self.media
    }

    /// Returns the normal declarations defined by this rule.
    #[must_use]
    pub const fn style(&self) -> &DssStyle {
        &self.style
    }

    /// Returns the declarations this rule marked `!important`.
    #[must_use]
    pub const fn important_style(&self) -> &DssStyle {
        &self.important
    }
}

/// Collects custom properties into:
/// - `all`: every `--*` declaration (for parse-time `var()` validation)
/// - `root_vars`: unconditional `:root` definitions
/// - `dynamic_vars`: `--*` names overridden in any non-`:root` or `@media` rule
fn collect_custom_properties(
    rules: &[ParsedRule],
) -> (CustomProperties, CustomProperties, HashSet<String>) {
    let mut all = HashMap::new();
    let mut root_vars = HashMap::new();
    let mut dynamic_vars = HashSet::new();
    for rule in rules {
        let is_unconditional_root = rule.selector.is_root && rule.media.is_empty();
        for declaration in &rule.declarations {
            if declaration.property.starts_with("--") && declaration.property.len() > 2 {
                all.insert(declaration.property.clone(), declaration.value.clone());
                if is_unconditional_root {
                    root_vars.insert(declaration.property.clone(), declaration.value.clone());
                } else {
                    dynamic_vars.insert(declaration.property.clone());
                }
            }
        }
    }
    (all, root_vars, dynamic_vars)
}
