//! Lightweight hierarchical scene graph that flattens into [`Instance`]s.
//!
//! Backends always consume a flat list of `(Arc<Mesh>, Transform, Material)`
//! instances on [`crate::Scene`]. [`Node`] lets applications organize groups
//! and nested sub-assemblies with parent-relative transforms and subtree
//! visibility, then flatten them into a scene without changing any backend.

use std::sync::Arc;

use crate::math::Transform;
use crate::mesh::Mesh;
use crate::scene::{Instance, InstanceId, Material};

/// A scene-graph node carrying a local [`Transform`], an optional mesh and
/// material, an optional [`InstanceId`], visibility, and child nodes.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    id: Option<InstanceId>,
    transform: Transform,
    mesh: Option<Arc<Mesh>>,
    material: Option<Material>,
    visible: bool,
    cast_shadows: bool,
    receive_shadows: bool,
    children: Vec<Self>,
}

impl Node {
    /// Creates an empty group node at the identity transform.
    #[must_use]
    pub const fn group() -> Self {
        Self {
            id: None,
            transform: Transform::IDENTITY,
            mesh: None,
            material: None,
            visible: true,
            cast_shadows: true,
            receive_shadows: true,
            children: Vec::new(),
        }
    }

    /// Creates a node with an owned mesh and material at the identity
    /// transform.
    #[must_use]
    pub fn mesh(mesh: Mesh, material: Material) -> Self {
        Self::shared_mesh(Arc::new(mesh), material)
    }

    /// Creates a node with a shared mesh and material at the identity
    /// transform.
    #[must_use]
    pub const fn shared_mesh(mesh: Arc<Mesh>, material: Material) -> Self {
        Self {
            id: None,
            transform: Transform::IDENTITY,
            mesh: Some(mesh),
            material: Some(material),
            visible: true,
            cast_shadows: true,
            receive_shadows: true,
            children: Vec::new(),
        }
    }

    /// Returns this node with a stable [`InstanceId`].
    #[must_use]
    pub const fn with_id(mut self, id: InstanceId) -> Self {
        self.id = Some(id);
        self
    }

    /// Returns this node with a local [`Transform`].
    #[must_use]
    pub const fn with_transform(mut self, transform: Transform) -> Self {
        self.transform = transform;
        self
    }

    /// Returns this node with visibility enabled or disabled.
    ///
    /// An invisible node hides both its own mesh and its entire subtree when
    /// flattened.
    #[must_use]
    pub const fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Returns this node with shadow casting enabled or disabled on its
    /// flattened [`Instance`].
    #[must_use]
    pub const fn with_cast_shadows(mut self, cast_shadows: bool) -> Self {
        self.cast_shadows = cast_shadows;
        self
    }

    /// Returns this node with shadow receiving enabled or disabled on its
    /// flattened [`Instance`].
    #[must_use]
    pub const fn with_receive_shadows(mut self, receive_shadows: bool) -> Self {
        self.receive_shadows = receive_shadows;
        self
    }

    /// Returns this node with one additional child.
    #[must_use]
    pub fn with_child(mut self, child: Self) -> Self {
        self.children.push(child);
        self
    }

    /// Returns this node with multiple additional children.
    #[must_use]
    pub fn with_children(mut self, children: impl IntoIterator<Item = Self>) -> Self {
        self.children.extend(children);
        self
    }

    /// Returns the stable identifier, if assigned.
    #[must_use]
    pub const fn id(&self) -> Option<InstanceId> {
        self.id
    }

    /// Sets or clears the stable identifier.
    pub const fn set_id(&mut self, id: Option<InstanceId>) {
        self.id = id;
    }

    /// Returns the local transform.
    #[must_use]
    pub const fn transform(&self) -> Transform {
        self.transform
    }

    /// Replaces the local transform.
    pub const fn set_transform(&mut self, transform: Transform) {
        self.transform = transform;
    }

    /// Returns whether this node and its subtree are visible.
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    /// Enables or disables visibility for this node and its subtree.
    pub const fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    /// Returns the attached mesh, if any.
    #[must_use]
    pub fn attached_mesh(&self) -> Option<&Arc<Mesh>> {
        self.mesh.as_ref()
    }

    /// Returns the attached material, if any.
    #[must_use]
    pub const fn material(&self) -> Option<&Material> {
        self.material.as_ref()
    }

    /// Appends a child node.
    pub fn add_child(&mut self, child: Self) {
        self.children.push(child);
    }

    /// Returns the child nodes.
    #[must_use]
    pub fn children(&self) -> &[Self] {
        &self.children
    }

    /// Returns a mutable slice of the child nodes.
    #[must_use]
    pub fn children_mut(&mut self) -> &mut [Self] {
        &mut self.children
    }

    /// Flattens this node and its visible descendants into a flat list of
    /// world-space [`Instance`]s.
    #[must_use]
    pub fn flatten(&self) -> Vec<Instance> {
        let mut instances = Vec::new();
        self.flatten_into(&mut instances);
        instances
    }

    /// Appends the flattened world-space [`Instance`]s of this node and its
    /// visible descendants to `out`.
    pub fn flatten_into(&self, out: &mut Vec<Instance>) {
        self.flatten_with_transform(Transform::IDENTITY, out);
    }

    /// Appends the flattened [`Instance`]s under `parent_transform` to `out`.
    pub fn flatten_with_transform(&self, parent_transform: Transform, out: &mut Vec<Instance>) {
        if !self.visible {
            return;
        }
        let world = parent_transform.mul_transform(self.transform);
        if let (Some(mesh), Some(material)) = (&self.mesh, &self.material) {
            let mut instance = Instance::from_shared(Arc::clone(mesh), material.clone())
                .with_transform(world)
                .with_cast_shadows(self.cast_shadows)
                .with_receive_shadows(self.receive_shadows);
            if let Some(id) = self.id {
                instance = instance.with_id(id);
            }
            out.push(instance);
        }
        for child in &self.children {
            child.flatten_with_transform(world, out);
        }
    }
}

impl Default for Node {
    fn default() -> Self {
        Self::group()
    }
}

#[cfg(test)]
mod tests {
    use super::Node;
    use crate::math::{Quat, Transform, Vec3};
    use crate::primitives;
    use crate::scene::{Color, InstanceId, Material, Scene};
    use core::f32::consts::FRAC_PI_2;

    #[test]
    fn flattens_parent_and_child_transforms_and_preserves_ids() {
        let arm = Node::group()
            .with_transform(
                Transform::from_translation(Vec3::new(2.0, 0.0, 0.0))
                    .with_rotation(Quat::from_axis_angle(Vec3::Z, FRAC_PI_2)),
            )
            .with_child(
                Node::mesh(primitives::cube(1.0), Material::new(Color::WHITE))
                    .with_id(InstanceId::new(42))
                    .with_transform(Transform::from_translation(Vec3::new(1.0, 0.0, 0.0))),
            );
        let scene = Scene::new().with_node(&arm);
        assert_eq!(scene.instances().len(), 1);
        let instance = &scene.instances()[0];
        assert_eq!(instance.id(), Some(InstanceId::new(42)));
        let pos = instance.transform().translation;
        assert!((pos.x - 2.0).abs() <= 1.0e-5);
        assert!((pos.y - 1.0).abs() <= 1.0e-5);
        assert!(pos.z.abs() <= 1.0e-5);
        assert!(scene.find_instance(InstanceId::new(42)).is_some());
    }

    #[test]
    fn invisible_parent_hides_entire_subtree() {
        let hidden = Node::group()
            .with_visible(false)
            .with_child(Node::mesh(primitives::cube(1.0), Material::default()));
        let visible = Node::mesh(primitives::cube(1.0), Material::default());
        let root = Node::group().with_child(hidden).with_child(visible);
        assert_eq!(root.flatten().len(), 1);
    }
}
