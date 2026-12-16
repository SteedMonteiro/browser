//! Adapts the capture scene to Taffy's layout algorithms. The default tree
//! resolves custom calc values to zero, so the scene supplies its own resolver.
use super::{Item, LayoutCalculations, TextBox};
use taffy::compute::{
    compute_block_layout, compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
    compute_hidden_layout, compute_leaf_layout, compute_root_layout,
    detailed_info::DetailedGridInfo, BlockContext,
};
use taffy::prelude::{AvailableSpace, Display, NodeId, Size, Style};
use taffy::tree::{
    traits::CacheTree, Layout, LayoutBlockContainer, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, RunMode, TraversePartialTree,
};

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
                (Display::Block, false) => compute_block_layout(tree, node, inputs, block),
                (Display::FlowRoot, false) => compute_block_layout(tree, node, inputs, None),
                (Display::Flex, false) => compute_flexbox_layout(tree, node, inputs),
                (Display::Grid, false) => compute_grid_layout(tree, node, inputs),
                (_, true) => {
                    let text = item.text.map(|index| &mut tree.texts[index]);
                    compute_leaf_layout(
                        inputs,
                        &item.style,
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
                    )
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
