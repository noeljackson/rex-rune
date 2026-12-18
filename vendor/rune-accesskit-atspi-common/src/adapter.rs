// Copyright 2022 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

// Derived from Chromium's accessibility abstraction.
// Copyright 2017 The Chromium Authors. All rights reserved.
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE.chromium file.

use crate::{
    AdapterCallback, CacheEvent, DocumentEvent, Event, ObjectEvent, WindowEvent,
    context::{ActionHandlerNoMut, ActionHandlerWrapper, AppContext, Context},
    filters::filter,
    long_text::{content_key as long_content_key, long_text},
    node::{NodeIdOrRoot, NodeWrapper, PlatformNode, PlatformRoot},
    util::WindowBounds,
};
use accesskit::{ActionHandler, Role, TreeUpdate};
use accesskit_consumer::{FilterResult, FullNodeId, NodeRef, Tree, TreeChangeHandler, TreeState};
use atspi_common::{InterfaceSet, Politeness, State};
use std::borrow::Cow;
use std::fmt::{Debug, Formatter};
use std::{
    collections::HashSet,
    sync::{
        Arc, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};

// Rune (vendor/accesskit_atspi_common.patch): read text and selection state uniformly across
// short fields (`TextRun` children) and long fields (field-level UTF-8 byte selection), so edits
// and selection changes work and cross-threshold transitions never panic in `accesskit_consumer`.
fn node_text<'a>(node: &NodeRef<'a>) -> Option<Cow<'a, str>> {
    if node.supports_text_ranges() {
        Some(Cow::Owned(node.document_range().text()))
    } else {
        long_text(node).map(|(text, _)| Cow::Borrowed(text.0))
    }
}

fn node_selection_state(node: &NodeRef) -> Option<(Option<(usize, usize)>, Option<usize>)> {
    if node.supports_text_ranges() {
        let span = node
            .text_selection()
            .filter(|range| !range.is_degenerate())
            .map(|range| {
                (
                    range.start().to_global_usv_index(),
                    range.end().to_global_usv_index(),
                )
            });
        let focus = node
            .text_selection_focus()
            .map(|focus| focus.to_global_usv_index());
        Some((span, focus))
    } else if let Some((text, selection)) = long_text(node) {
        let key = long_content_key(node);
        let anchor = text.clamp(selection.anchor.character_index);
        let focus = text.clamp(selection.focus.character_index);
        let span = (anchor != focus).then(|| text.usv_span(anchor, focus, key));
        let focus_usv = match span {
            Some((start, end)) => Some(if focus <= anchor { start } else { end }),
            None => Some(text.usv_at_byte(focus, key)),
        };
        Some((span, focus_usv))
    } else {
        None
    }
}

struct AdapterChangeHandler<'a> {
    adapter: &'a Adapter,
    added_nodes: HashSet<FullNodeId>,
    removed_nodes: HashSet<FullNodeId>,
    checked_text_change: HashSet<FullNodeId>,
    selection_changed: HashSet<FullNodeId>,
}

impl<'a> AdapterChangeHandler<'a> {
    fn new(adapter: &'a Adapter) -> Self {
        Self {
            adapter,
            added_nodes: HashSet::new(),
            removed_nodes: HashSet::new(),
            checked_text_change: HashSet::new(),
            selection_changed: HashSet::new(),
        }
    }

    fn add_node(&mut self, node: &NodeRef) {
        let id = node.id();
        if self.added_nodes.contains(&id) {
            return;
        }
        self.added_nodes.insert(id);

        let role = node.role();
        let is_root = node.is_root();
        let wrapper = NodeWrapper(node);
        let interfaces = wrapper.interfaces();
        self.adapter.register_interfaces(node.id(), interfaces);
        self.adapter.emit_cache_added(node.id());
        if is_root && role == Role::Window {
            let adapter_index = self
                .adapter
                .context
                .read_app_context()
                .adapter_index(self.adapter.id)
                .unwrap();
            self.adapter.window_created(adapter_index, node.id());
        }

        let live = wrapper.live();
        if live != Politeness::None {
            if let Some(name) = wrapper.name() {
                self.adapter
                    .emit_object_event(node.id(), ObjectEvent::Announcement(name, live));
            }
        }
        if let Some(true) = node.is_selected() {
            self.enqueue_selection_changed_if_needed(node);
        }
    }

    // Rex Rune: a subtree entering or leaving the tree can hold nodes `filter` kept in it all
    // along, such as a focused control inside a group a scroll takes out of view. Each node is
    // added only if it was not in the old tree, and removed only if it is not in the new one.
    fn add_subtree(&mut self, old_state: &TreeState, node: &NodeRef) {
        let was_in = old_state
            .node_by_id(node.id())
            .is_some_and(|old| filter(&old) == FilterResult::Include);
        if !was_in {
            self.add_node(node);
        }
        for child in node.filtered_children(&filter) {
            self.add_subtree(old_state, &child);
        }
    }

    fn remove_node(&mut self, node: &NodeRef) {
        let id = node.id();
        if self.removed_nodes.contains(&id) {
            return;
        }
        self.removed_nodes.insert(id);

        let role = node.role();
        let is_root = node.is_root();
        let wrapper = NodeWrapper(node);
        if is_root && role == Role::Window {
            self.adapter.window_destroyed(node.id());
        }
        self.adapter
            .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Defunct, true));
        self.adapter.emit_cache_removed(node.id());
        self.adapter
            .unregister_interfaces(node.id(), wrapper.interfaces());
        if let Some(true) = node.is_selected() {
            self.enqueue_selection_changed_if_needed(node);
        }
    }

    fn remove_subtree(&mut self, new_state: &TreeState, node: &NodeRef) {
        for child in node.filtered_children(&filter) {
            self.remove_subtree(new_state, &child);
        }
        let stays = new_state
            .node_by_id(node.id())
            .is_some_and(|new| filter(&new) == FilterResult::Include);
        if !stays {
            self.remove_node(node);
        }
    }

    fn emit_text_change_if_needed_parent(&mut self, old_node: &NodeRef, new_node: &NodeRef) {
        let id = new_node.id();
        if self.checked_text_change.contains(&id) {
            return;
        }
        let (Some(old_text), Some(new_text)) = (node_text(old_node), node_text(new_node)) else {
            return;
        };
        self.checked_text_change.insert(id);
        if old_text.as_ref() == new_text.as_ref() {
            return;
        }

        let mut old_chars = old_text.chars();
        let mut new_chars = new_text.chars();
        let mut prefix_usv_count = 0;
        let mut prefix_byte_count = 0;
        loop {
            match (old_chars.next(), new_chars.next()) {
                (Some(old_char), Some(new_char)) if old_char == new_char => {
                    prefix_usv_count += 1;
                    prefix_byte_count += new_char.len_utf8();
                }
                (None, None) => return,
                _ => break,
            }
        }

        let suffix_byte_count = old_text[prefix_byte_count..]
            .chars()
            .rev()
            .zip(new_text[prefix_byte_count..].chars().rev())
            .take_while(|(old_char, new_char)| old_char == new_char)
            .fold(0, |count, (c, _)| count + c.len_utf8());

        let old_content = &old_text[prefix_byte_count..old_text.len() - suffix_byte_count];
        if let Ok(length) = old_content.chars().count().try_into() {
            if length > 0 {
                self.adapter.emit_object_event(
                    id,
                    ObjectEvent::TextRemoved {
                        start_index: prefix_usv_count,
                        length,
                        content: old_content.to_string(),
                    },
                );
            }
        }

        let new_content = &new_text[prefix_byte_count..new_text.len() - suffix_byte_count];
        if let Ok(length) = new_content.chars().count().try_into() {
            if length > 0 {
                self.adapter.emit_object_event(
                    id,
                    ObjectEvent::TextInserted {
                        start_index: prefix_usv_count,
                        length,
                        content: new_content.to_string(),
                    },
                );
            }
        }
    }

    fn emit_text_change_if_needed(&mut self, old_node: &NodeRef, new_node: &NodeRef) {
        if let Role::TextRun | Role::GenericContainer = new_node.role() {
            if let (Some(old_parent), Some(new_parent)) = (
                old_node.filtered_parent(&filter),
                new_node.filtered_parent(&filter),
            ) {
                self.emit_text_change_if_needed_parent(&old_parent, &new_parent);
            }
        } else {
            self.emit_text_change_if_needed_parent(old_node, new_node);
        }
    }

    fn emit_text_selection_change(&self, old_node: Option<&NodeRef>, new_node: &NodeRef) {
        let Some((new_span, new_focus)) = node_selection_state(new_node) else {
            return;
        };
        let Some(old_node) = old_node else {
            if new_span.is_some() {
                self.adapter
                    .emit_object_event(new_node.id(), ObjectEvent::TextSelectionChanged);
            }
            if let Some(offset) = new_focus.and_then(|offset| offset.try_into().ok()) {
                self.adapter
                    .emit_object_event(new_node.id(), ObjectEvent::CaretMoved(offset));
            }
            return;
        };
        if !old_node.is_focused() {
            return;
        }
        let same_kind = new_node.supports_text_ranges() == old_node.supports_text_ranges();
        if same_kind
            && new_node.raw_text_selection() == old_node.raw_text_selection()
            && (new_node.supports_text_ranges() || old_node.raw_value() == new_node.raw_value())
        {
            return;
        }

        let (old_span, old_focus) = node_selection_state(old_node).unwrap_or((None, None));
        if new_node.raw_text_selection().is_some()
            && (new_span != old_span || (new_span.is_some() && old_focus != new_focus))
        {
            self.adapter
                .emit_object_event(new_node.id(), ObjectEvent::TextSelectionChanged);
        }

        if old_focus != new_focus {
            if let Some(offset) = new_focus.and_then(|offset| offset.try_into().ok()) {
                self.adapter
                    .emit_object_event(new_node.id(), ObjectEvent::CaretMoved(offset));
            }
        }
    }

    fn enqueue_selection_changed_if_needed_parent(&mut self, node: NodeRef) {
        if !node.is_container_with_selectable_children() {
            return;
        }
        let id = node.id();
        if self.selection_changed.contains(&id) {
            return;
        }
        self.selection_changed.insert(id);
    }

    fn enqueue_selection_changed_if_needed(&mut self, node: &NodeRef) {
        if !node.is_item_like() {
            return;
        }
        if let Some(node) = node.selection_container(&filter) {
            self.enqueue_selection_changed_if_needed_parent(node);
        }
    }

    fn emit_selection_changed(&mut self) {
        for id in self.selection_changed.iter() {
            if self.removed_nodes.contains(id) {
                continue;
            }
            self.adapter
                .emit_object_event(*id, ObjectEvent::SelectionChanged);
        }
    }

    fn filter_changed(
        &mut self,
        old_node: &NodeRef,
        new_node: &NodeRef,
        filter_old: FilterResult,
        filter_new: FilterResult,
    ) {
        if filter_new == FilterResult::Include {
            if filter_old == FilterResult::ExcludeSubtree {
                self.add_subtree(old_node.tree_state, new_node);
            } else {
                self.add_node(new_node);
            }
        } else if filter_old == FilterResult::Include {
            if filter_new == FilterResult::ExcludeSubtree {
                self.remove_subtree(new_node.tree_state, old_node);
            } else {
                self.remove_node(old_node);
            }
        }
    }

    // Rex Rune: `filter` drops a clipping node's child that lies outside the node's bounding
    // box, so moving or resizing the node (a scroll changes its transform) can bring children
    // into the tree or take them out without any of them changing. AccessKit re-filters only
    // the nodes an update changed, so the clipped children are checked here: their old and new
    // filter results are compared through any generic containers the filter looks through.
    // As for nodes an update adds and removes, children that enter are added before the
    // clipping node announces them (`adding`), and children that leave are removed after.
    fn refilter_clipped_children(&mut self, old_node: &NodeRef, new_node: &NodeRef, adding: bool) {
        let clips = old_node.clips_children() || new_node.clips_children();
        if !clips
            || (old_node.clips_children() == new_node.clips_children()
                && old_node.raw_bounds() == new_node.raw_bounds()
                && old_node.direct_transform() == new_node.direct_transform())
        {
            return;
        }
        let mut pending: Vec<FullNodeId> = new_node.child_ids().collect();
        while let Some(id) = pending.pop() {
            let (Some(old_child), Some(new_child)) = (
                old_node.tree_state.node_by_id(id),
                new_node.tree_state.node_by_id(id),
            ) else {
                // New in this update: `node_added` filters it.
                continue;
            };
            let filter_old = filter(&old_child);
            let filter_new = filter(&new_child);
            let enters = filter_new == FilterResult::Include;
            if filter_new != filter_old && enters == adding {
                self.filter_changed(&old_child, &new_child, filter_old, filter_new);
            }
            if filter_old == FilterResult::ExcludeNode || filter_new == FilterResult::ExcludeNode {
                pending.extend(new_child.child_ids());
            }
        }
    }
}

impl TreeChangeHandler for AdapterChangeHandler<'_> {
    fn node_added(&mut self, node: &NodeRef) {
        if filter(node) == FilterResult::Include {
            self.add_node(node);
        }
    }

    fn node_updated(&mut self, old_node: &NodeRef, new_node: &NodeRef) {
        self.emit_text_change_if_needed(old_node, new_node);
        let filter_old = filter(old_node);
        let filter_new = filter(new_node);
        let refilter = filter_old != FilterResult::ExcludeSubtree
            && filter_new != FilterResult::ExcludeSubtree;
        if filter_new != filter_old {
            self.filter_changed(old_node, new_node, filter_old, filter_new);
            if refilter {
                self.refilter_clipped_children(old_node, new_node, true);
                self.refilter_clipped_children(old_node, new_node, false);
            }
            return;
        }
        if refilter {
            self.refilter_clipped_children(old_node, new_node, true);
        }
        if filter_new == FilterResult::Include {
            let old_wrapper = NodeWrapper(old_node);
            let new_wrapper = NodeWrapper(new_node);
            let old_interfaces = old_wrapper.interfaces();
            let new_interfaces = new_wrapper.interfaces();
            let kept_interfaces = old_interfaces & new_interfaces;
            self.adapter
                .unregister_interfaces(new_wrapper.id(), old_interfaces ^ kept_interfaces);
            self.adapter
                .register_interfaces(new_node.id(), new_interfaces ^ kept_interfaces);
            let bounds = *self.adapter.context.read_root_window_bounds();
            new_wrapper.notify_changes(&bounds, self.adapter, &old_wrapper);
            self.emit_text_selection_change(Some(old_node), new_node);
            if new_node.is_selected() != old_node.is_selected() {
                self.enqueue_selection_changed_if_needed(new_node);
            }
        }
        if refilter {
            self.refilter_clipped_children(old_node, new_node, false);
        }
    }

    fn focus_moved(&mut self, old_node: Option<&NodeRef>, new_node: Option<&NodeRef>) {
        if let (None, Some(new_node)) = (old_node, new_node) {
            if let Some(root_window) = root_window(new_node.tree_state) {
                self.adapter.window_activated(&NodeWrapper(&root_window));
            }
        } else if let (Some(old_node), None) = (old_node, new_node) {
            if let Some(root_window) = root_window(old_node.tree_state) {
                self.adapter.window_deactivated(&NodeWrapper(&root_window));
            }
        }
        if let Some(node) = new_node {
            self.adapter
                .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Focused, true));
            self.emit_text_selection_change(None, node);
        }
        if let Some(node) = old_node {
            self.adapter
                .emit_object_event(node.id(), ObjectEvent::StateChanged(State::Focused, false));
        }
    }

    fn node_removed(&mut self, node: &NodeRef) {
        if filter(node) == FilterResult::Include {
            self.remove_node(node);
        }
    }
}

static NEXT_ADAPTER_ID: AtomicUsize = AtomicUsize::new(0);

/// If you use this function, you must ensure that only one adapter at a time
/// has a given ID.
pub fn next_adapter_id() -> usize {
    NEXT_ADAPTER_ID.fetch_add(1, Ordering::Relaxed)
}

pub struct Adapter {
    id: usize,
    callback: Box<dyn AdapterCallback + Send + Sync>,
    context: Arc<Context>,
}

impl Debug for Adapter {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Adapter")
            .field("id", &self.id)
            .field("callback", &"AdapterCallback")
            .field("context", &self.context)
            .finish()
    }
}

impl Adapter {
    pub fn new(
        app_context: &Arc<RwLock<AppContext>>,
        callback: impl 'static + AdapterCallback + Send + Sync,
        initial_state: TreeUpdate,
        is_window_focused: bool,
        root_window_bounds: WindowBounds,
        action_handler: impl 'static + ActionHandler + Send,
    ) -> Self {
        let id = next_adapter_id();
        Self::with_id(
            id,
            app_context,
            callback,
            initial_state,
            is_window_focused,
            root_window_bounds,
            action_handler,
        )
    }

    pub fn with_id(
        id: usize,
        app_context: &Arc<RwLock<AppContext>>,
        callback: impl 'static + AdapterCallback + Send + Sync,
        initial_state: TreeUpdate,
        is_window_focused: bool,
        root_window_bounds: WindowBounds,
        action_handler: impl 'static + ActionHandler + Send,
    ) -> Self {
        Self::with_wrapped_action_handler(
            id,
            app_context,
            callback,
            initial_state,
            is_window_focused,
            root_window_bounds,
            Arc::new(ActionHandlerWrapper::new(action_handler)),
        )
    }

    /// This is an implementation detail of `accesskit_unix`, required for
    /// robust state transitions with minimal overhead.
    pub fn with_wrapped_action_handler(
        id: usize,
        app_context: &Arc<RwLock<AppContext>>,
        callback: impl 'static + AdapterCallback + Send + Sync,
        initial_state: TreeUpdate,
        is_window_focused: bool,
        root_window_bounds: WindowBounds,
        action_handler: Arc<dyn ActionHandlerNoMut + Send + Sync>,
    ) -> Self {
        let tree = Tree::new(initial_state, is_window_focused);
        let focus_id = tree.state().focus().map(|node| node.id());
        let context = Context::new(app_context, tree, action_handler, root_window_bounds);
        context.write_app_context().push_adapter(id, &context);
        let adapter = Self {
            id,
            callback: Box::new(callback),
            context,
        };
        adapter.register_tree();
        if let Some(id) = focus_id {
            adapter.emit_object_event(id, ObjectEvent::StateChanged(State::Focused, true));
        }
        adapter
    }

    fn register_tree(&self) {
        fn add_children(node: NodeRef<'_>, to_add: &mut Vec<(FullNodeId, InterfaceSet)>) {
            for child in node.filtered_children(&filter) {
                let child_id = child.id();
                let wrapper = NodeWrapper(&child);
                let interfaces = wrapper.interfaces();
                to_add.push((child_id, interfaces));
                add_children(child, to_add);
            }
        }

        let mut objects_to_add = Vec::new();

        let (adapter_index, root_id) = {
            let tree = self.context.read_tree();
            let tree_state = tree.state();
            let mut app_context = self.context.write_app_context();
            app_context.toolkit_name = Some(tree_state.toolkit_name().to_string());
            app_context.toolkit_version = tree_state.toolkit_version().map(|s| s.to_string());
            let adapter_index = app_context.adapter_index(self.id).unwrap();
            let root = tree_state.root();
            let root_id = root.id();
            let wrapper = NodeWrapper(&root);
            objects_to_add.push((root_id, wrapper.interfaces()));
            add_children(root, &mut objects_to_add);
            (adapter_index, root_id)
        };

        for (id, interfaces) in objects_to_add {
            self.register_interfaces(id, interfaces);
            if id == root_id {
                self.window_created(adapter_index, id);
            }
        }
    }

    pub fn platform_node(&self, id: FullNodeId) -> PlatformNode {
        PlatformNode::new(&self.context, self.id, id)
    }

    pub fn root_id(&self) -> FullNodeId {
        self.context.read_tree().state().root_id()
    }

    pub fn platform_root(&self) -> PlatformRoot {
        PlatformRoot::new(&self.context.app_context)
    }

    fn register_interfaces(&self, id: FullNodeId, new_interfaces: InterfaceSet) {
        self.callback.register_interfaces(self, id, new_interfaces);
    }

    fn unregister_interfaces(&self, id: FullNodeId, old_interfaces: InterfaceSet) {
        self.callback
            .unregister_interfaces(self, id, old_interfaces);
    }

    pub(crate) fn emit_object_event(&self, target: FullNodeId, event: ObjectEvent) {
        let target = NodeIdOrRoot::Node(target);
        self.callback
            .emit_event(self, Event::Object { target, event });
    }

    fn emit_root_object_event(&self, event: ObjectEvent) {
        let target = NodeIdOrRoot::Root;
        self.callback
            .emit_event(self, Event::Object { target, event });
    }

    pub(crate) fn emit_document_event(&self, target: FullNodeId, event: DocumentEvent) {
        self.callback
            .emit_event(self, Event::Document { target, event });
    }

    fn emit_cache_added(&self, target: FullNodeId) {
        self.callback
            .emit_event(self, Event::Cache(CacheEvent::Added(target)));
    }

    fn emit_cache_removed(&self, target: FullNodeId) {
        self.callback
            .emit_event(self, Event::Cache(CacheEvent::Removed(target)));
    }

    pub fn set_root_window_bounds(&mut self, new_bounds: WindowBounds) {
        let mut bounds = self.context.root_window_bounds.write().unwrap();
        *bounds = new_bounds;
    }

    pub fn update(&mut self, update: TreeUpdate) {
        let mut handler = AdapterChangeHandler::new(self);
        let mut tree = self.context.tree.write().unwrap();
        tree.update_and_process_changes(update, &mut handler);
        drop(tree);
        handler.emit_selection_changed();
    }

    pub fn update_window_focus_state(&mut self, is_focused: bool) {
        let mut handler = AdapterChangeHandler::new(self);
        let mut tree = self.context.tree.write().unwrap();
        tree.update_host_focus_state_and_process_changes(is_focused, &mut handler);
    }

    fn window_created(&self, adapter_index: usize, window: FullNodeId) {
        self.emit_root_object_event(ObjectEvent::ChildAdded(adapter_index, window));
    }

    fn window_activated(&self, window: &NodeWrapper<'_>) {
        self.callback.emit_event(
            self,
            Event::Window {
                target: window.id(),
                name: window.name().unwrap_or_default(),
                event: WindowEvent::Activated,
            },
        );
        self.emit_object_event(window.id(), ObjectEvent::StateChanged(State::Active, true));
        self.emit_root_object_event(ObjectEvent::ActiveDescendantChanged(window.id()));
    }

    fn window_deactivated(&self, window: &NodeWrapper<'_>) {
        self.callback.emit_event(
            self,
            Event::Window {
                target: window.id(),
                name: window.name().unwrap_or_default(),
                event: WindowEvent::Deactivated,
            },
        );
        self.emit_object_event(window.id(), ObjectEvent::StateChanged(State::Active, false));
    }

    fn window_destroyed(&self, window: FullNodeId) {
        self.emit_root_object_event(ObjectEvent::ChildRemoved(window));
    }

    pub fn id(&self) -> usize {
        self.id
    }

    pub fn is_window_focused(&self) -> bool {
        self.context.read_tree().state().is_host_focused()
    }

    pub fn root_window_bounds(&self) -> WindowBounds {
        *self.context.read_root_window_bounds()
    }

    /// This is an implementation detail of `accesskit_unix`, required for
    /// robust state transitions with minimal overhead.
    pub fn wrapped_action_handler(&self) -> Arc<dyn ActionHandlerNoMut + Send + Sync> {
        Arc::clone(&self.context.action_handler)
    }
}

fn root_window(current_state: &TreeState) -> Option<NodeRef<'_>> {
    const WINDOW_ROLES: &[Role] = &[Role::AlertDialog, Role::Dialog, Role::Window];
    let root = current_state.root();
    if WINDOW_ROLES.contains(&root.role()) {
        Some(root)
    } else {
        None
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let root_id = self.context.read_tree().state().root_id();
        self.window_destroyed(root_id);
        // Note: We deliberately do the following here, not in a Drop
        // implementation on context, because AppContext owns a second
        // strong reference to Context, and we need that to be released.
        self.context.write_app_context().remove_adapter(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::Adapter;
    use crate::{
        AdapterCallback, AppContext, CacheEvent, Event, InterfaceSet, NodeIdOrRoot, ObjectEvent,
        WindowBounds,
    };
    use accesskit::{
        ActionHandler, ActionRequest, Affine, Node, NodeId, Rect, Role, TreeId, TreeInfo,
        TreeUpdate,
    };
    use accesskit_consumer::FullNodeId;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum CacheOp {
        Added(FullNodeId),
        Removed(FullNodeId),
    }

    struct CapturingCallback {
        ops: Arc<Mutex<Vec<CacheOp>>>,
    }

    impl AdapterCallback for CapturingCallback {
        fn register_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
        fn unregister_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
        fn emit_event(&self, _: &Adapter, event: Event) {
            let mut ops = self.ops.lock().unwrap();
            match event {
                Event::Cache(CacheEvent::Added(id)) => ops.push(CacheOp::Added(id)),
                Event::Cache(CacheEvent::Removed(id)) => ops.push(CacheOp::Removed(id)),
                _ => {}
            }
        }
    }

    struct NoOpActionHandler;
    impl ActionHandler for NoOpActionHandler {
        fn do_action(&mut self, _request: ActionRequest) {}
    }

    fn with_children(role: Role, children: &[NodeId]) -> Node {
        let mut node = Node::new(role);
        node.set_children(children.to_vec());
        node
    }

    fn build(initial: TreeUpdate) -> (Adapter, Arc<Mutex<Vec<CacheOp>>>) {
        let ops = Arc::new(Mutex::new(Vec::new()));
        let app_context = AppContext::new(None);
        let adapter = Adapter::new(
            &app_context,
            CapturingCallback { ops: ops.clone() },
            initial,
            false,
            WindowBounds::default(),
            NoOpActionHandler,
        );
        (adapter, ops)
    }

    fn initial_tree() -> TreeUpdate {
        TreeUpdate {
            nodes: vec![
                (NodeId(0), with_children(Role::Window, &[NodeId(1)])),
                (NodeId(1), Node::new(Role::Button)),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        }
    }

    fn update(nodes: Vec<(NodeId, Node)>) -> TreeUpdate {
        TreeUpdate {
            nodes,
            tree: None,
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        }
    }

    #[test]
    fn no_cache_events_on_construction() {
        let (_adapter, ops) = build(initial_tree());
        assert!(ops.lock().unwrap().is_empty());
    }

    #[test]
    fn add_node_emits_one_added() {
        let (mut adapter, ops) = build(initial_tree());
        ops.lock().unwrap().clear();
        adapter.update(update(vec![
            (
                NodeId(0),
                with_children(Role::Window, &[NodeId(1), NodeId(2)]),
            ),
            (NodeId(2), Node::new(Role::Button)),
        ]));
        let ops = ops.lock().unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(ops[0], CacheOp::Added(_)));
    }

    #[test]
    fn remove_node_emits_removed_for_same_id() {
        let (mut adapter, ops) = build(initial_tree());
        adapter.update(update(vec![
            (
                NodeId(0),
                with_children(Role::Window, &[NodeId(1), NodeId(2)]),
            ),
            (NodeId(2), Node::new(Role::Button)),
        ]));
        let added_id = match ops.lock().unwrap().as_slice() {
            [CacheOp::Added(id)] => *id,
            other => panic!("expected exactly one Added, got {other:?}"),
        };
        ops.lock().unwrap().clear();
        adapter.update(update(vec![(
            NodeId(0),
            with_children(Role::Window, &[NodeId(1)]),
        )]));
        assert_eq!(*ops.lock().unwrap(), vec![CacheOp::Removed(added_id)]);
    }

    #[test]
    fn subtree_add_emits_added_per_node() {
        let (mut adapter, ops) = build(initial_tree());
        ops.lock().unwrap().clear();
        adapter.update(update(vec![
            (
                NodeId(0),
                with_children(Role::Window, &[NodeId(1), NodeId(2)]),
            ),
            (
                NodeId(2),
                with_children(Role::Group, &[NodeId(3), NodeId(4)]),
            ),
            (NodeId(3), Node::new(Role::Button)),
            (NodeId(4), Node::new(Role::Button)),
        ]));
        let ops = ops.lock().unwrap();
        assert_eq!(ops.len(), 3);
        assert!(ops.iter().all(|op| matches!(op, CacheOp::Added(_))));
    }

    #[test]
    fn subtree_remove_emits_removed_per_node() {
        let (mut adapter, ops) = build(initial_tree());
        adapter.update(update(vec![
            (
                NodeId(0),
                with_children(Role::Window, &[NodeId(1), NodeId(2)]),
            ),
            (
                NodeId(2),
                with_children(Role::Group, &[NodeId(3), NodeId(4)]),
            ),
            (NodeId(3), Node::new(Role::Button)),
            (NodeId(4), Node::new(Role::Button)),
        ]));
        ops.lock().unwrap().clear();
        adapter.update(update(vec![(
            NodeId(0),
            with_children(Role::Window, &[NodeId(1)]),
        )]));
        let ops = ops.lock().unwrap();
        assert_eq!(ops.len(), 3);
        assert!(ops.iter().all(|op| matches!(op, CacheOp::Removed(_))));
    }

    #[test]
    fn filter_transition_into_tree_emits_added() {
        let mut hidden = Node::new(Role::Button);
        hidden.set_hidden();
        let (mut adapter, ops) = build(TreeUpdate {
            nodes: vec![
                (
                    NodeId(0),
                    with_children(Role::Window, &[NodeId(1), NodeId(2)]),
                ),
                (NodeId(1), Node::new(Role::Button)),
                (NodeId(2), hidden),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        });
        ops.lock().unwrap().clear();
        adapter.update(update(vec![(NodeId(2), Node::new(Role::Button))]));
        let ops = ops.lock().unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(ops[0], CacheOp::Added(_)));
    }

    #[test]
    fn filter_transition_out_of_tree_emits_removed() {
        let (mut adapter, ops) = build(initial_tree());
        ops.lock().unwrap().clear();
        let mut hidden = Node::new(Role::Button);
        hidden.set_hidden();
        adapter.update(update(vec![(NodeId(1), hidden)]));
        let ops = ops.lock().unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(ops[0], CacheOp::Removed(_)));
    }

    // Rex Rune: a scroll view that clips its children, 100 high, holding rows 10..=19, each
    // 50 high, in its content space (as Rune sends them): a scroll changes only the scroll
    // view's transform and bounds, never a row.
    const ROWS: std::ops::RangeInclusive<u64> = 10..=19;

    fn row(k: u64) -> Node {
        let mut node = Node::new(Role::Button);
        node.set_label(format!("row {k}"));
        node.set_bounds(Rect::new(
            0.0,
            50.0 * (k - 10) as f64,
            100.0,
            50.0 * (k - 9) as f64,
        ));
        node
    }

    fn scroll_view(offset: f64, height: f64, children: &[NodeId]) -> Node {
        let mut node = with_children(Role::ScrollView, children);
        node.set_clips_children();
        node.set_transform(Affine::translate((0.0, -offset)));
        node.set_bounds(Rect::new(0.0, offset, 100.0, offset + height));
        node.set_scroll_y(offset);
        node
    }

    fn row_ids() -> Vec<NodeId> {
        ROWS.map(NodeId).collect()
    }

    fn scrolled_list(wrapped: bool) -> TreeUpdate {
        let mut nodes = vec![(NodeId(0), with_children(Role::Window, &[NodeId(1)]))];
        if wrapped {
            // Rows reached through a generic container, which the filter looks through.
            nodes.push((NodeId(1), scroll_view(0.0, 100.0, &[NodeId(2)])));
            nodes.push((NodeId(2), with_children(Role::GenericContainer, &row_ids())));
        } else {
            nodes.push((NodeId(1), scroll_view(0.0, 100.0, &row_ids())));
        }
        nodes.extend(ROWS.map(|k| (NodeId(k), row(k))));
        TreeUpdate {
            nodes,
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        }
    }

    fn local(id: FullNodeId) -> u64 {
        (u128::from(id) >> 64) as u64
    }

    /// The local ids added and removed, each sorted; an id added twice shows twice.
    fn split(ops: &[CacheOp]) -> (Vec<u64>, Vec<u64>) {
        let mut added: Vec<u64> = ops
            .iter()
            .filter_map(|op| match op {
                CacheOp::Added(id) => Some(local(*id)),
                CacheOp::Removed(_) => None,
            })
            .collect();
        let mut removed: Vec<u64> = ops
            .iter()
            .filter_map(|op| match op {
                CacheOp::Removed(id) => Some(local(*id)),
                CacheOp::Added(_) => None,
            })
            .collect();
        added.sort_unstable();
        removed.sort_unstable();
        (added, removed)
    }

    #[test]
    fn scrolling_a_clipping_view_adds_rows_it_brings_into_view() {
        for wrapped in [false, true] {
            let (mut adapter, ops) = build(scrolled_list(wrapped));
            let kids = if wrapped { vec![NodeId(2)] } else { row_ids() };
            // At the top, rows 10 and 11 are in view and 12 is kept as their neighbour.
            // Scrolled to 300, rows 16 and 17 are in view, with 15 and 18 beside them.
            adapter.update(update(vec![(NodeId(1), scroll_view(300.0, 100.0, &kids))]));
            let down = split(&std::mem::take(&mut *ops.lock().unwrap()));
            assert_eq!(
                down,
                (vec![15, 16, 17, 18], vec![10, 11, 12]),
                "wrapped: {wrapped}"
            );
            adapter.update(update(vec![(NodeId(1), scroll_view(0.0, 100.0, &kids))]));
            let up = split(&ops.lock().unwrap());
            assert_eq!(
                up,
                (vec![10, 11, 12], vec![15, 16, 17, 18]),
                "wrapped: {wrapped}"
            );
        }
    }

    #[test]
    fn growing_a_clipping_view_adds_rows_it_uncovers() {
        let (mut adapter, ops) = build(scrolled_list(false));
        adapter.update(update(vec![(
            NodeId(1),
            scroll_view(0.0, 200.0, &row_ids()),
        )]));
        let got = split(&ops.lock().unwrap());
        assert_eq!(got, (vec![13, 14], vec![]));
    }

    #[test]
    fn a_row_changed_in_the_same_update_as_the_scroll_is_added_once() {
        let (mut adapter, ops) = build(scrolled_list(false));
        let mut renamed = row(16);
        renamed.set_label("row 16, renamed");
        adapter.update(update(vec![
            (NodeId(16), renamed),
            (NodeId(1), scroll_view(300.0, 100.0, &row_ids())),
        ]));
        let got = split(&ops.lock().unwrap());
        assert_eq!(got, (vec![15, 16, 17, 18], vec![10, 11, 12]));
    }

    // Rex Rune: everything the adapter tells the platform, in order, to check that a row is
    // registered before its parent announces it and still registered when its parent says it
    // left (as for nodes an update adds or removes), and that what is registered is exactly
    // what `filter` includes.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Logged {
        Register(u64, u32),
        Unregister(u64, u32),
        Added(u64),
        Removed(u64),
        ChildAdded(u64, u64),
        ChildRemoved(u64, u64),
    }

    struct LoggingCallback {
        log: Arc<Mutex<Vec<Logged>>>,
    }

    impl AdapterCallback for LoggingCallback {
        fn register_interfaces(&self, _: &Adapter, id: FullNodeId, set: InterfaceSet) {
            self.log
                .lock()
                .unwrap()
                .push(Logged::Register(local(id), set.bits()));
        }
        fn unregister_interfaces(&self, _: &Adapter, id: FullNodeId, set: InterfaceSet) {
            self.log
                .lock()
                .unwrap()
                .push(Logged::Unregister(local(id), set.bits()));
        }
        fn emit_event(&self, _: &Adapter, event: Event) {
            let logged = match event {
                Event::Cache(CacheEvent::Added(id)) => Logged::Added(local(id)),
                Event::Cache(CacheEvent::Removed(id)) => Logged::Removed(local(id)),
                Event::Object {
                    target: NodeIdOrRoot::Node(parent),
                    event: ObjectEvent::ChildAdded(_, child),
                } => Logged::ChildAdded(local(parent), local(child)),
                Event::Object {
                    target: NodeIdOrRoot::Node(parent),
                    event: ObjectEvent::ChildRemoved(child),
                } => Logged::ChildRemoved(local(parent), local(child)),
                _ => return,
            };
            self.log.lock().unwrap().push(logged);
        }
    }

    fn build_logged(initial: TreeUpdate) -> (Adapter, Arc<Mutex<Vec<Logged>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let adapter = Adapter::new(
            &AppContext::new(None),
            LoggingCallback { log: log.clone() },
            initial,
            true,
            WindowBounds::default(),
            NoOpActionHandler,
        );
        (adapter, log)
    }

    /// Replays the log from construction: the ids registered after each entry, checking that
    /// every announced child is registered at that moment.
    fn registered(log: &[Logged]) -> Vec<u64> {
        let mut bits = std::collections::BTreeMap::<u64, u32>::new();
        for (at, entry) in log.iter().enumerate() {
            match *entry {
                Logged::Register(id, set) => *bits.entry(id).or_default() |= set,
                Logged::Unregister(id, set) => *bits.entry(id).or_default() &= !set,
                Logged::ChildAdded(parent, child) | Logged::ChildRemoved(parent, child) => {
                    assert!(
                        bits.get(&child).is_some_and(|&b| b != 0),
                        "entry {at}, {entry:?}: {child} is not registered under {parent}"
                    );
                }
                Logged::Added(_) | Logged::Removed(_) => {}
            }
        }
        bits.into_iter()
            .filter(|&(_, b)| b != 0)
            .map(|(id, _)| id)
            .collect()
    }

    /// The ids `filter` includes in the adapter's tree now, read from every node in it.
    fn included(adapter: &Adapter) -> Vec<u64> {
        let tree = adapter.context.read_tree();
        let mut pending = vec![tree.state().root()];
        let mut ids = Vec::new();
        while let Some(node) = pending.pop() {
            if crate::filters::filter(&node) == accesskit_consumer::FilterResult::Include {
                ids.push(local(node.id()));
            }
            pending.extend(node.children());
        }
        ids.sort_unstable();
        ids
    }

    fn count(log: &[Logged], want: Logged) -> usize {
        log.iter().filter(|&&e| e == want).count()
    }

    #[test]
    fn rows_are_registered_before_announced_and_announced_before_unregistered() {
        let (mut adapter, log) = build_logged(scrolled_list(false));
        for offset in [300.0, 0.0] {
            let start = log.lock().unwrap().len();
            adapter.update(update(vec![(
                NodeId(1),
                scroll_view(offset, 100.0, &row_ids()),
            )]));
            let log = log.lock().unwrap().clone();
            let (entering, leaving) = if offset > 0.0 {
                ([15, 16, 17, 18].as_slice(), [10, 11, 12].as_slice())
            } else {
                ([10, 11, 12].as_slice(), [15, 16, 17, 18].as_slice())
            };
            for &row in entering {
                let announced = log[start..]
                    .iter()
                    .position(|&e| e == Logged::ChildAdded(1, row));
                let registered = log[start..]
                    .iter()
                    .position(|&e| matches!(e, Logged::Register(id, _) if id == row));
                assert!(
                    matches!((registered, announced), (Some(r), Some(a)) if r < a),
                    "row {row}: registered at {registered:?}, announced at {announced:?}"
                );
            }
            for &row in leaving {
                let announced = log[start..]
                    .iter()
                    .position(|&e| e == Logged::ChildRemoved(1, row));
                let unregistered = log[start..]
                    .iter()
                    .position(|&e| matches!(e, Logged::Unregister(id, _) if id == row));
                assert!(
                    matches!((announced, unregistered), (Some(a), Some(u)) if a < u),
                    "row {row}: announced at {announced:?}, unregistered at {unregistered:?}"
                );
            }
            assert_eq!(registered(&log), included(&adapter), "offset {offset}");
        }
    }

    #[test]
    fn a_focused_control_stays_while_its_group_scrolls_away_and_back() {
        // Row 11 is a radio group whose button 30 has focus, as a Settings segmented control.
        let mut initial = scrolled_list(false);
        for (id, node) in &mut initial.nodes {
            if *id == NodeId(11) {
                let mut group = row(11);
                group.set_role(Role::RadioGroup);
                group.set_children(vec![NodeId(30)]);
                *node = group;
            }
        }
        let mut button = Node::new(Role::RadioButton);
        button.set_label("choice");
        button.set_bounds(Rect::new(0.0, 50.0, 100.0, 100.0));
        initial.nodes.push((NodeId(30), button));
        initial.focus = NodeId(30);
        let (mut adapter, log) = build_logged(initial);
        let mut step = |nodes: Vec<(NodeId, Node)>, focus: NodeId, label: &str| {
            let start = log.lock().unwrap().len();
            adapter.update(TreeUpdate {
                nodes,
                tree: None,
                tree_id: TreeId::ROOT,
                focus,
            });
            let log = log.lock().unwrap().clone();
            assert_eq!(registered(&log), included(&adapter), "{label}");
            let new = &log[start..];
            (
                count(new, Logged::Added(30)),
                count(new, Logged::Removed(30)),
                count(new, Logged::Added(11)),
                count(new, Logged::Removed(11)),
            )
        };
        let away = || vec![(NodeId(1), scroll_view(300.0, 100.0, &row_ids()))];
        let back = || vec![(NodeId(1), scroll_view(0.0, 100.0, &row_ids()))];
        assert_eq!(step(away(), NodeId(30), "away"), (0, 0, 0, 1));
        assert_eq!(step(back(), NodeId(30), "back"), (0, 0, 1, 0));
        assert_eq!(step(away(), NodeId(30), "away again"), (0, 0, 0, 1));
        // Focus leaves the button while its group is out of view: now it goes.
        assert_eq!(step(Vec::new(), NodeId(0), "blurred"), (0, 1, 0, 0));
        assert_eq!(step(back(), NodeId(0), "back, blurred"), (1, 0, 1, 0));
    }
}
