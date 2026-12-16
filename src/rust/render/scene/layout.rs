//! Adapts the capture scene to Taffy's layout algorithms. The default tree
//! resolves custom calc values to zero, so the scene supplies its own resolver.
use super::{Item, LayoutCalculations, TextBox};
use taffy::compute::{
    compute_block_layout, compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
    compute_hidden_layout, compute_leaf_layout, compute_root_layout,
    detailed_info::DetailedGridInfo, BlockContext,
};
use taffy::prelude::{AvailableSpace, BoxSizing, Dimension, Display, NodeId, Size, Style};
use taffy::style::Overflow;
use taffy::tree::{
    traits::CacheTree, Layout, LayoutBlockContainer, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, RunMode, TraversePartialTree,
};
use taffy::util::MaybeResolve;

pub(super) fn compute(
    items: &mut [Item],
    texts: &mut [TextBox],
    calculations: &LayoutCalculations,
    root: usize,
    viewport: Size<f32>,
    scale: f32,
) {
    let mut tree = LayoutPass {
        items,
        texts,
        calculations,
        scale,
    };
    compute_root_layout(
        &mut tree,
        root.into(),
        viewport.map(AvailableSpace::Definite),
    );
}

struct LayoutPass<'a> {
    items: &'a mut [Item],
    texts: &'a mut [TextBox],
    calculations: &'a LayoutCalculations,
    scale: f32,
}

impl LayoutPass<'_> {
    fn compute_child(
        &mut self,
        node: NodeId,
        inputs: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return compute_hidden_layout(self, node);
        }
        compute_cached_layout(self, node, inputs, |tree, node, inputs| {
            let item = &tree.items[usize::from(node)];
            match (item.style.display, item.children.is_empty()) {
                (Display::None, _) => compute_hidden_layout(tree, node),
                (Display::Block, false) => {
                    let mut out = compute_block_layout(tree, node, inputs, block);
                    let idx = usize::from(node);
                    let style = &tree.items[idx].style;
                    // CSS Sizing 4: a visible-overflow block with aspect-ratio and
                    // auto height/min-height still expands to hold taller content.
                    if style.aspect_ratio.is_some()
                        && !tree.items[idx].contain_block
                        && style.size.height.is_auto()
                        && style.min_size.height.is_auto()
                        && style.overflow.y == Overflow::Visible
                    {
                        let l = tree.items[idx].layout;
                        let mut max_bottom = 0.0_f32;
                        for &c in &tree.items[idx].children {
                            let ci = &tree.items[c];
                            if ci.style.display == Display::None
                                || ci.style.position == taffy::style::Position::Absolute
                            {
                                continue;
                            }
                            max_bottom =
                                max_bottom.max(ci.layout.location.y + ci.layout.size.height);
                        }
                        let mut content_h = max_bottom + l.padding.bottom + l.border.bottom;
                        if let Some(max_h) = style
                            .max_size
                            .height
                            .maybe_resolve(inputs.parent_size.height, |h, b| {
                                tree.calculations.resolve(h, b)
                            })
                        {
                            let max_outer = if style.box_sizing == BoxSizing::BorderBox {
                                max_h
                            } else {
                                max_h
                                    + l.padding.top
                                    + l.padding.bottom
                                    + l.border.top
                                    + l.border.bottom
                            };
                            content_h = content_h.min(max_outer);
                        }
                        if content_h > out.size.height {
                            out.size.height = content_h;
                            tree.items[idx].layout.size.height = content_h;
                        }
                    }
                    out
                }
                (Display::FlowRoot, false) => compute_block_layout(tree, node, inputs, None),
                (Display::Flex, false) => compute_flexbox_layout(tree, node, inputs),
                (Display::Grid, false) => compute_grid_layout(tree, node, inputs),
                (_, true) => {
                    let mut adjusted_style = None;
                    if item.style.aspect_ratio.is_some() {
                        let resolve = |h, b| tree.calculations.resolve(h, b);
                        if !item.style.size.width.is_auto() && item.style.size.height.is_auto() {
                            if let Some(w) = item
                                .style
                                .size
                                .width
                                .maybe_resolve(inputs.parent_size.width, resolve)
                            {
                                let min_w = item
                                    .style
                                    .min_size
                                    .width
                                    .maybe_resolve(inputs.parent_size.width, resolve);
                                let max_w = item
                                    .style
                                    .max_size
                                    .width
                                    .maybe_resolve(inputs.parent_size.width, resolve);
                                let mut clamped = w;
                                if let Some(mx) = max_w {
                                    clamped = clamped.min(mx);
                                }
                                if let Some(mn) = min_w {
                                    clamped = clamped.max(mn);
                                }
                                if (clamped - w).abs() > 0.001 {
                                    let mut s = item.style.clone();
                                    s.size.width = Dimension::length(clamped.max(0.0));
                                    adjusted_style = Some(s);
                                }
                            }
                        } else if !item.style.size.height.is_auto() && item.style.size.width.is_auto()
                        {
                            if let Some(h) = item
                                .style
                                .size
                                .height
                                .maybe_resolve(inputs.parent_size.height, resolve)
                            {
                                let min_h = item
                                    .style
                                    .min_size
                                    .height
                                    .maybe_resolve(inputs.parent_size.height, resolve);
                                let max_h = item
                                    .style
                                    .max_size
                                    .height
                                    .maybe_resolve(inputs.parent_size.height, resolve);
                                let mut clamped = h;
                                if let Some(mx) = max_h {
                                    clamped = clamped.min(mx);
                                }
                                if let Some(mn) = min_h {
                                    clamped = clamped.max(mn);
                                }
                                if (clamped - h).abs() > 0.001 {
                                    let mut s = item.style.clone();
                                    s.size.height = Dimension::length(clamped.max(0.0));
                                    adjusted_style = Some(s);
                                }
                            }
                        }
                    }
                    let leaf_style = adjusted_style.as_ref().unwrap_or(&item.style);
                    let text = item.text.map(|index| &mut tree.texts[index]);
                    let mut out = compute_leaf_layout(
                        inputs,
                        leaf_style,
                        |handle, basis| tree.calculations.resolve(handle, basis),
                        |known, available| {
                            let Some(text) = text else { return Size::ZERO };
                            let width = if text.nowrap {
                                None
                            } else {
                                known.width.or(match available.width {
                                    AvailableSpace::Definite(w) => Some(w),
                                    AvailableSpace::MinContent => Some(0.0),
                                    _ => None,
                                })
                            };
                            text.layout
                                .break_all_lines(width.map(|w| w.max(0.0) * tree.scale));
                            Size {
                                width: known.width.unwrap_or_else(|| {
                                    (text.layout.width() / tree.scale).max(text.intrinsic_width)
                                }),
                                height: known.height.unwrap_or(
                                    (text.layout.height() / tree.scale).max(text.intrinsic_height),
                                ),
                            }
                        },
                    );
                    if leaf_style.aspect_ratio.is_some() {
                        let resolve = |h, b| tree.calculations.resolve(h, b);
                        let pb = |v: f32, is_border_box: bool, extra: f32| {
                            if is_border_box { v } else { v + extra }
                        };
                        let border_box = leaf_style.box_sizing == BoxSizing::BorderBox;
                        if leaf_style.size.height.is_auto() {
                            let extra_v = leaf_style.padding.top.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0)
                                + leaf_style.padding.bottom.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0)
                                + leaf_style.border.top.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0)
                                + leaf_style.border.bottom.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0);
                            if let Some(mx) = leaf_style.max_size.height.maybe_resolve(inputs.parent_size.height, resolve) {
                                out.size.height = out.size.height.min(pb(mx, border_box, extra_v));
                            }
                            if let Some(mn) = leaf_style.min_size.height.maybe_resolve(inputs.parent_size.height, resolve) {
                                out.size.height = out.size.height.max(pb(mn, border_box, extra_v));
                            }
                        }
                        if leaf_style.size.width.is_auto() {
                            let extra_h = leaf_style.padding.left.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0)
                                + leaf_style.padding.right.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0)
                                + leaf_style.border.left.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0)
                                + leaf_style.border.right.maybe_resolve(inputs.parent_size.width, resolve).unwrap_or(0.0);
                            if let Some(mx) = leaf_style.max_size.width.maybe_resolve(inputs.parent_size.width, resolve) {
                                out.size.width = out.size.width.min(pb(mx, border_box, extra_h));
                            }
                            if let Some(mn) = leaf_style.min_size.width.maybe_resolve(inputs.parent_size.width, resolve) {
                                out.size.width = out.size.width.max(pb(mn, border_box, extra_h));
                            }
                        }
                    }
                    out
                }
            }
        })
    }
}

impl TraversePartialTree for LayoutPass<'_> {
    type ChildIter<'a>
        = std::iter::Map<std::iter::Copied<std::slice::Iter<'a, usize>>, fn(usize) -> NodeId>
    where
        Self: 'a;

    fn child_ids(&self, parent: NodeId) -> Self::ChildIter<'_> {
        self.items[usize::from(parent)]
            .children
            .iter()
            .copied()
            .map(NodeId::from)
    }

    fn child_count(&self, parent: NodeId) -> usize {
        self.items[usize::from(parent)].children.len()
    }

    fn get_child_id(&self, parent: NodeId, index: usize) -> NodeId {
        self.items[usize::from(parent)].children[index].into()
    }
}

impl LayoutPartialTree for LayoutPass<'_> {
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = String;

    fn get_core_container_style(&self, node: NodeId) -> &Style {
        &self.items[usize::from(node)].style
    }

    fn set_unrounded_layout(&mut self, node: NodeId, layout: &Layout) {
        self.items[usize::from(node)].layout = *layout;
    }

    fn compute_child_layout(&mut self, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.compute_child(node, inputs, None)
    }

    fn resolve_calc_value(&self, handle: *const (), basis: f32) -> f32 {
        self.calculations.resolve(handle, basis)
    }
}

impl CacheTree for LayoutPass<'_> {
    fn cache_get(&mut self, node: NodeId, inputs: &LayoutInput) -> Option<LayoutOutput> {
        self.items[usize::from(node)].cache.get(inputs)
    }

    fn cache_store(&mut self, node: NodeId, inputs: &LayoutInput, result: LayoutOutput) {
        self.items[usize::from(node)].cache.store(inputs, result);
    }

    fn cache_clear(&mut self, node: NodeId) {
        self.items[usize::from(node)].cache.clear();
    }
}

impl LayoutBlockContainer for LayoutPass<'_> {
    type BlockContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_block_container_style(&self, node: NodeId) -> &Style {
        self.get_core_container_style(node)
    }

    fn get_block_child_style(&self, node: NodeId) -> &Style {
        self.get_core_container_style(node)
    }

    fn compute_block_child_layout(
        &mut self,
        node: NodeId,
        inputs: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        self.compute_child(node, inputs, block)
    }
}

impl LayoutFlexboxContainer for LayoutPass<'_> {
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node: NodeId) -> &Style {
        self.get_core_container_style(node)
    }

    fn get_flexbox_child_style(&self, node: NodeId) -> &Style {
        self.get_core_container_style(node)
    }
}

impl LayoutGridContainer for LayoutPass<'_> {
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, node: NodeId) -> &Style {
        self.get_core_container_style(node)
    }

    fn get_grid_child_style(&self, node: NodeId) -> &Style {
        self.get_core_container_style(node)
    }

    fn set_detailed_grid_info(&mut self, node: NodeId, info: DetailedGridInfo) {
        self.items[usize::from(node)].grid_info = Some(Box::new(info));
    }
}
