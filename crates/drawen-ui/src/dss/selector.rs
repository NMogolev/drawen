use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

/// One compound in a DSS selector complex.
///
/// A compound is the part between combinators, such as `button.primary` or
/// `:not(.danger):hover`. Combinators connect compounds into a right-to-left
/// matching chain.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct CompoundSelector {
    pub(super) type_name: Option<String>,
    pub(super) id: Option<String>,
    pub(super) classes: Vec<String>,
    pub(super) conditions: Vec<Condition>,
}

/// A simple or functional pseudo-class condition inside a compound.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Condition {
    /// A runtime interaction or semantic state.
    State(PseudoClass),
    /// The target is the first child of its parent.
    FirstChild,
    /// The target is the last child of its parent.
    LastChild,
    /// The target is the only child of its parent.
    OnlyChild,
    /// The target's one-based child position matches `An+B`.
    NthChild(NthChild),
    /// None of the argument compounds matches the target.
    Not(Vec<CompoundSelector>),
    /// At least one of the argument compounds matches the target.
    Is(Vec<CompoundSelector>),
}

/// An `An+B` child position expression.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct NthChild {
    a: i32,
    b: i32,
}

impl NthChild {
    pub(super) const fn new(a: i32, b: i32) -> Self {
        Self { a, b }
    }

    /// Returns whether the one-based `position` satisfies `An+B`.
    fn matches(self, position: usize) -> bool {
        let Ok(position) = i32::try_from(position) else {
            return false;
        };
        if self.a == 0 {
            return position == self.b;
        }
        let difference = position - self.b;
        difference.checked_rem(self.a) == Some(0) && difference / self.a >= 0
    }
}

impl CompoundSelector {
    pub(super) fn matches(&self, target: &StyleTarget) -> bool {
        if self.is_empty() {
            return true;
        }
        if self
            .type_name
            .as_deref()
            .is_some_and(|type_name| target.type_name.as_deref() != Some(type_name))
        {
            return false;
        }
        if self
            .id
            .as_deref()
            .is_some_and(|id| target.id.as_deref() != Some(id))
        {
            return false;
        }
        if !self
            .classes
            .iter()
            .all(|class| target.classes.iter().any(|candidate| candidate == class))
        {
            return false;
        }
        self.conditions
            .iter()
            .all(|condition| condition.matches(target))
    }

    fn is_empty(&self) -> bool {
        self.type_name.is_none()
            && self.id.is_none()
            && self.classes.is_empty()
            && self.conditions.is_empty()
    }

    pub(super) fn specificity(&self) -> (usize, usize, usize) {
        let mut specificity = (
            usize::from(self.id.is_some()),
            self.classes.len(),
            usize::from(self.type_name.is_some()),
        );
        for condition in &self.conditions {
            match condition {
                Condition::State(_)
                | Condition::FirstChild
                | Condition::LastChild
                | Condition::OnlyChild
                | Condition::NthChild(_) => specificity.1 += 1,
                Condition::Not(compounds) | Condition::Is(compounds) => {
                    let inner = compounds
                        .iter()
                        .map(CompoundSelector::specificity)
                        .max()
                        .unwrap_or_default();
                    specificity = (
                        specificity.0.saturating_add(inner.0),
                        specificity.1.saturating_add(inner.1),
                        specificity.2.saturating_add(inner.2),
                    );
                }
            }
        }
        specificity
    }
}

impl Condition {
    fn matches(&self, target: &StyleTarget) -> bool {
        match self {
            Self::State(state) => target.states.contains(state),
            Self::FirstChild => target.position.is_some_and(|position| position.index == 0),
            Self::LastChild => target
                .position
                .is_some_and(|position| position.index + 1 == position.count),
            Self::OnlyChild => target.position.is_some_and(|position| position.count == 1),
            Self::NthChild(nth) => target
                .position
                .is_some_and(|position| nth.matches(position.index + 1)),
            Self::Not(compounds) => !compounds.iter().any(|compound| compound.matches(target)),
            Self::Is(compounds) => compounds.iter().any(|compound| compound.matches(target)),
        }
    }
}

/// A combinator between two compounds of a complex selector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Combinator {
    /// Whitespace: the left compound matches any ancestor.
    Descendant,
    /// `>`: the left compound matches the direct parent.
    Child,
}

/// Position of a node among the children of its parent.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ChildPosition {
    index: usize,
    count: usize,
}

impl ChildPosition {
    /// Creates a zero-based child position with the number of siblings.
    #[must_use]
    pub const fn new(index: usize, count: usize) -> Self {
        Self { index, count }
    }

    /// Returns the zero-based index among siblings.
    #[must_use]
    pub const fn index(self) -> usize {
        self.index
    }

    /// Returns the number of siblings, including this node.
    #[must_use]
    pub const fn count(self) -> usize {
        self.count
    }
}

/// A parsed DSS selector.
///
/// A selector is a chain of compounds joined by descendant or child
/// combinators. The rightmost compound matches the styled node; the remaining
/// compounds match its ancestors. For example, `toolbar > button.primary`
/// matches a primary button whose direct parent is a toolbar.
///
/// The stylesheet parser normalizes selectors, so custom tooling should treat
/// the type as an opaque matcher rather than reconstructing source text.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selector {
    pub(super) compounds: Vec<CompoundSelector>,
    pub(super) combinators: Vec<Combinator>,
    pub(super) is_root: bool,
    pub(super) specificity: (usize, usize, usize),
}

impl Selector {
    /// Returns whether this selector matches `target`.
    #[must_use]
    pub fn matches(&self, target: &StyleTarget) -> bool {
        if self.is_root {
            return target.is_root;
        }
        if target.is_root || self.compounds.is_empty() {
            return false;
        }
        let Some((last, rest)) = self.compounds.split_last() else {
            return false;
        };
        if !last.matches(target) {
            return false;
        }
        let Some(combinators) = self.combinators.get(..self.compounds.len() - 1) else {
            return false;
        };
        let mut ancestors = target.ancestors();
        for (index, combinator) in combinators.iter().enumerate().rev() {
            let compound = &rest[index];
            match combinator {
                Combinator::Child => {
                    let Some(ancestor) = ancestors.next() else {
                        return false;
                    };
                    if !compound.matches(ancestor) {
                        return false;
                    }
                }
                Combinator::Descendant => {
                    if !ancestors
                        .by_ref()
                        .any(|ancestor| compound.matches(ancestor))
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Returns the selector specificity as `(ids, classes_and_states, types)`.
    #[must_use]
    pub const fn specificity(&self) -> (usize, usize, usize) {
        self.specificity
    }

    /// Returns whether this selector uses any structural pseudo-class
    /// (`:first-child`, `:last-child`, `:only-child`, `:nth-child`).
    pub(super) fn uses_structural_pseudo_classes(&self) -> bool {
        self.compounds
            .iter()
            .any(CompoundSelector::uses_structural_pseudo_classes)
    }

    /// Returns whether this selector references semantic accessibility states
    /// (`:disabled`, `:checked`, `:selected`).
    pub(super) fn uses_semantic_states(&self) -> bool {
        self.compounds
            .iter()
            .any(CompoundSelector::uses_semantic_states)
    }
}

impl CompoundSelector {
    fn uses_structural_pseudo_classes(&self) -> bool {
        self.conditions.iter().any(|condition| match condition {
            Condition::FirstChild
            | Condition::LastChild
            | Condition::OnlyChild
            | Condition::NthChild(_) => true,
            Condition::Not(inner) | Condition::Is(inner) => inner
                .iter()
                .any(CompoundSelector::uses_structural_pseudo_classes),
            Condition::State(_) => false,
        })
    }

    fn uses_semantic_states(&self) -> bool {
        self.conditions.iter().any(|condition| match condition {
            Condition::State(
                PseudoClass::Disabled | PseudoClass::Checked | PseudoClass::Selected,
            ) => true,
            Condition::Not(inner) | Condition::Is(inner) => {
                inner.iter().any(CompoundSelector::uses_semantic_states)
            }
            _ => false,
        })
    }
}

/// Style metadata used to match a [`Selector`].
///
/// Applications will eventually assign this metadata to retained runtime
/// nodes. It is public now so custom widgets and tools can resolve a
/// [`StyleSheet`](super::StyleSheet) using the exact same matching contract.
///
/// Ancestor chains are shared behind [`Arc`]: [`Self::with_parent`] links one
/// new record onto the parent's chain in constant time, and cloning a target
/// copies only its own metadata. Hashing uses a cumulative chain digest, so
/// cache lookups do not walk the whole ancestry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleTarget {
    pub(super) is_root: bool,
    pub(super) type_name: Option<String>,
    pub(super) id: Option<String>,
    pub(super) classes: Vec<String>,
    pub(super) states: Vec<PseudoClass>,
    pub(super) position: Option<ChildPosition>,
    /// Nearest ancestor first, shared with every target built from the same
    /// parent chain.
    pub(super) ancestors: AncestorChain,
}

impl Eq for StyleTarget {}

impl Hash for StyleTarget {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.is_root.hash(state);
        self.type_name.hash(state);
        self.id.hash(state);
        self.classes.hash(state);
        self.states.hash(state);
        self.position.hash(state);
        // The chain stores a cumulative digest computed link by link, so
        // hashing a deep target stays O(1) instead of walking every ancestor.
        self.ancestors.len.hash(state);
        self.ancestors.hash.hash(state);
    }
}

/// A persistent nearest-first ancestor chain shared between style targets.
///
/// Each link stores one shallow ancestor record and the rest of the chain.
/// Siblings built with [`StyleTarget::with_parent`] share the same tail, so a
/// tree of depth `d` stores `d` links instead of `d²` copied records.
#[derive(Clone, Debug, Default)]
pub(super) struct AncestorChain {
    head: Option<Arc<AncestorLink>>,
    len: usize,
    /// Cumulative digest of every record in the chain, folded link by link.
    hash: u64,
}

impl PartialEq for AncestorChain {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len || self.hash != other.hash {
            return false;
        }
        match (&self.head, &other.head) {
            (None, None) => true,
            (Some(left), Some(right)) if Arc::ptr_eq(left, right) => true,
            (Some(_), Some(_)) => {
                // Equal digests with distinct allocations: confirm record by
                // record. Shared chains never reach this walk.
                let mut left = self.head.as_deref();
                let mut right = other.head.as_deref();
                while let (Some(a), Some(b)) = (left, right) {
                    if a.target != b.target {
                        return false;
                    }
                    left = a.next.as_deref();
                    right = b.next.as_deref();
                }
                left.is_none() && right.is_none()
            }
            _ => false,
        }
    }
}

impl Eq for AncestorChain {}

/// One shallow ancestor record plus the shared remainder of the chain.
#[derive(Debug)]
struct AncestorLink {
    target: StyleTarget,
    next: Option<Arc<Self>>,
}

/// Nearest-first iterator over the shallow ancestor records of a target.
///
/// Returned by [`StyleTarget::ancestors`]; entries describe each ancestor
/// itself and do not repeat their own ancestry.
#[derive(Debug)]
pub struct Ancestors<'a> {
    next: Option<&'a AncestorLink>,
    remaining: usize,
}

impl<'a> Iterator for Ancestors<'a> {
    type Item = &'a StyleTarget;

    fn next(&mut self) -> Option<Self::Item> {
        let link = self.next?;
        self.next = link.next.as_deref();
        self.remaining -= 1;
        Some(&link.target)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for Ancestors<'_> {
    fn len(&self) -> usize {
        self.remaining
    }
}

impl StyleTarget {
    /// Creates a target with the given application-defined type name.
    ///
    /// Type names are matched case-insensitively. Use [`Self::empty`] for a
    /// widget that deliberately has no type name and should match only
    /// universal and metadata selectors.
    #[must_use]
    pub fn new(type_name: impl Into<String>) -> Self {
        Self {
            type_name: Some(type_name.into().to_ascii_lowercase()),
            ..Self::default()
        }
    }

    /// Creates a target with no type name, id, classes, or states.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            is_root: false,
            type_name: None,
            id: None,
            classes: Vec::new(),
            states: Vec::new(),
            position: None,
            ancestors: AncestorChain {
                head: None,
                len: 0,
                hash: 0,
            },
        }
    }

    /// Returns whether this is the `:root` target.
    #[must_use]
    pub const fn is_root(&self) -> bool {
        self.is_root
    }

    /// Returns the target's type name, if any.
    #[must_use]
    pub fn type_name(&self) -> Option<&str> {
        self.type_name.as_deref()
    }

    /// Returns the target's id, if any.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Returns the target's classes in insertion order.
    #[must_use]
    pub fn classes(&self) -> &[String] {
        &self.classes
    }

    /// Returns the target's active pseudo-classes in insertion order.
    #[must_use]
    pub fn states(&self) -> &[PseudoClass] {
        &self.states
    }

    /// Returns the target's position among its siblings, if the target belongs
    /// to a retained tree.
    #[must_use]
    pub const fn child_position(&self) -> Option<ChildPosition> {
        self.position
    }

    /// Returns the nearest-first ancestor metadata usable by combinators.
    ///
    /// Ancestor entries are shallow: they describe the ancestor itself and do
    /// not repeat their own ancestry. The iterator walks the shared chain
    /// without copying it.
    #[must_use]
    pub fn ancestors(&self) -> Ancestors<'_> {
        Ancestors {
            next: self.ancestors.head.as_deref(),
            remaining: self.ancestors.len,
        }
    }

    /// Replaces the target's type name.
    #[must_use]
    pub fn with_type_name(mut self, type_name: impl Into<String>) -> Self {
        self.type_name = Some(type_name.into().to_ascii_lowercase());
        self
    }

    /// Creates the document root target matched by the `:root` selector.
    #[must_use]
    pub const fn root() -> Self {
        Self {
            is_root: true,
            type_name: None,
            id: None,
            classes: Vec::new(),
            states: Vec::new(),
            position: None,
            ancestors: AncestorChain {
                head: None,
                len: 0,
                hash: 0,
            },
        }
    }

    /// Adds an id matched by `#id` selectors.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Adds a class matched by `.class` selectors.
    #[must_use]
    pub fn with_class(mut self, class: impl Into<String>) -> Self {
        let class = class.into();
        if !self.classes.contains(&class) {
            self.classes.push(class);
        }
        self
    }

    /// Adds an active pseudo-class matched by `:state` selectors.
    #[must_use]
    pub fn with_state(mut self, state: PseudoClass) -> Self {
        if !self.states.contains(&state) {
            self.states.push(state);
        }
        self
    }

    /// Records the target's zero-based position and sibling count.
    #[must_use]
    pub const fn with_child_position(mut self, index: usize, count: usize) -> Self {
        self.position = Some(ChildPosition::new(index, count));
        self
    }

    /// Prepends `parent` to this target's ancestor chain.
    ///
    /// Retained runtimes call this while walking the tree so descendant and
    /// child selectors can match. The parent's chain is shared behind [`Arc`]
    /// and only one shallow record is added, so building a chain costs constant
    /// time per level instead of copying the whole ancestry.
    #[must_use]
    pub fn with_parent(mut self, parent: &Self) -> Self {
        let mut record = parent.clone();
        record.ancestors = AncestorChain::default();
        let mut hasher = DefaultHasher::new();
        record.hash(&mut hasher);
        let record_hash = hasher.finish();
        let mut hasher = DefaultHasher::new();
        parent.ancestors.hash.hash(&mut hasher);
        record_hash.hash(&mut hasher);
        self.ancestors = AncestorChain {
            head: Some(Arc::new(AncestorLink {
                target: record,
                next: parent.ancestors.head.clone(),
            })),
            len: parent.ancestors.len + 1,
            hash: hasher.finish(),
        };
        self
    }
}

/// Interaction and semantic state supported by DSS pseudo-class selectors.
///
/// The built-in states are driven by the runtime (`:hover`, `:focus`) or by
/// widget accessibility metadata (`:disabled`, `:checked`, `:selected`).
/// Applications define their own states — `:invalid`, `:dirty`, `:done` —
/// with [`Self::custom`]; the selector parser reads any unrecognized
/// pseudo-class name as a custom state, so `field:invalid` parses and matches
/// a target carrying `PseudoClass::custom("invalid")`.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum PseudoClass {
    /// The pointer is over the target.
    Hover,
    /// The target is currently active or pressed.
    Pressed,
    /// The target owns keyboard focus.
    Focus,
    /// The target cannot be interacted with.
    Disabled,
    /// The target is a checked toggle or mixed checkbox.
    Checked,
    /// The target is selected inside a list, tab bar, or similar container.
    Selected,
    /// An application-defined state matched by `:name`, case-insensitively.
    Custom(String),
}

impl PseudoClass {
    /// Creates an application-defined state matched by `:name`.
    ///
    /// The name is normalized to lowercase, exactly like a selector
    /// identifier, so `custom("Invalid")` matches `field:invalid`.
    #[must_use]
    pub fn custom(name: impl Into<String>) -> Self {
        Self::Custom(name.into().to_ascii_lowercase())
    }

    /// Returns the canonical `:` name used in selectors and diagnostics.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Hover => "hover",
            Self::Pressed => "pressed",
            Self::Focus => "focus",
            Self::Disabled => "disabled",
            Self::Checked => "checked",
            Self::Selected => "selected",
            Self::Custom(name) => name,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
        sync::Arc,
    };

    use super::{PseudoClass, StyleTarget};

    fn hash_of(target: &StyleTarget) -> u64 {
        let mut hasher = DefaultHasher::new();
        target.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn sibling_targets_share_the_parent_chain() {
        let stack = StyleTarget::new("stack");
        let parent = StyleTarget::new("toolbar")
            .with_class("primary")
            .with_parent(&stack);
        let first = StyleTarget::new("button").with_parent(&parent);
        let second = StyleTarget::new("button").with_parent(&parent);
        let cloned = first.clone();
        // Each target links its own shallow parent record, but the parent's
        // ancestry behind that record is one shared allocation.
        let first_tail = first
            .ancestors
            .head
            .as_ref()
            .expect("chain exists")
            .next
            .as_ref()
            .expect("parent has ancestry");
        let second_tail = second
            .ancestors
            .head
            .as_ref()
            .expect("chain exists")
            .next
            .as_ref()
            .expect("parent has ancestry");
        assert!(Arc::ptr_eq(first_tail, second_tail));
        assert!(Arc::ptr_eq(
            first.ancestors.head.as_ref().expect("chain exists"),
            cloned.ancestors.head.as_ref().expect("chain exists"),
        ));
        assert_eq!(first, second);
        assert_eq!(hash_of(&first), hash_of(&second));
    }

    #[test]
    fn deep_chains_grow_one_link_per_level() {
        let mut target = StyleTarget::new("root");
        for depth in 0..64 {
            target = StyleTarget::new(format!("level-{depth}")).with_parent(&target);
        }
        assert_eq!(target.ancestors().len(), 64);
        let names: Vec<_> = target
            .ancestors()
            .map(|ancestor| ancestor.type_name().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(names[0], "level-62");
        assert_eq!(names[63], "root");
    }

    #[test]
    fn equal_chains_built_separately_compare_and_hash_equal() {
        let build = || {
            let root = StyleTarget::new("stack");
            let card = StyleTarget::new("box")
                .with_class("card")
                .with_parent(&root);
            StyleTarget::new("button")
                .with_state(PseudoClass::Hover)
                .with_parent(&card)
        };
        let first = build();
        let second = build();
        // Distinct allocations with equal content must still compare equal.
        assert!(!Arc::ptr_eq(
            first.ancestors.head.as_ref().expect("chain exists"),
            second.ancestors.head.as_ref().expect("chain exists"),
        ));
        assert_eq!(first, second);
        assert_eq!(hash_of(&first), hash_of(&second));
        let different = StyleTarget::new("button").with_parent(&StyleTarget::new("box"));
        assert_ne!(first, different);
    }
}
