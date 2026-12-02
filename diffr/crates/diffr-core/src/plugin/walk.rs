//! Shared plugin tree walk and re-shape preparation.
//!
//! Both the native wasmtime host (`diffr/src/plugin/wasm.rs`) and the browser
//! host (`diffr-web`) drive shape plugins through [`walk`] so traversal order
//! and Pre/Post semantics stay identical.
use crate::pairing::Pairing;
use crate::protocol::{Node, Region, Source, Span};
use std::collections::BTreeSet;
use std::future::Future;

/// Whether the host is entering (`Pre`) or leaving (`Post`) a region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisitPhase {
    Pre,
    Post,
}

/// Walk the live tree, calling `visit(node, Pre)` before a node's children and
/// `visit(node, Post)` after them. Returning `Ok(false)` on `Pre` skips the
/// node's children and `Post`; any error stops the walk.
pub async fn walk<E, Next, VisitFn, Fut>(next_child: &Next, visit: &VisitFn) -> Result<(), E>
where
    E: Send,
    Next: Fn(Option<u32>, Option<u32>) -> Result<Option<u32>, E> + Sync,
    VisitFn: Fn(u32, VisitPhase) -> Fut + Sync,
    Fut: Future<Output = Result<bool, E>> + Send,
{
    let mut after = None;
    while let Some(node) = next_child(None, after)? {
        subtree(next_child, visit, node).await?;
        after = Some(node);
    }
    Ok(())
}

fn subtree<'a, E, Next, VisitFn, Fut>(
    next_child: &'a Next,
    visit: &'a VisitFn,
    node: u32,
) -> std::pin::Pin<Box<dyn Future<Output = Result<(), E>> + Send + 'a>>
where
    E: Send,
    Next: Fn(Option<u32>, Option<u32>) -> Result<Option<u32>, E> + Sync,
    VisitFn: Fn(u32, VisitPhase) -> Fut + Sync,
    Fut: Future<Output = Result<bool, E>> + Send,
{
    Box::pin(async move {
        if !visit(node, VisitPhase::Pre).await? {
            return Ok(());
        }
        let mut after = None;
        while let Some(child) = next_child(Some(node), after)? {
            subtree(next_child, visit, child).await?;
            after = Some(child);
        }
        visit(node, VisitPhase::Post).await?;
        Ok(())
    })
}

/// Same traversal as [`walk`], without `Send`/`Sync` bounds for single-threaded
/// hosts such as `diffr-web`.
pub async fn walk_local<E, Next, VisitFn, Fut>(next_child: &Next, visit: &VisitFn) -> Result<(), E>
where
    Next: Fn(Option<u32>, Option<u32>) -> Result<Option<u32>, E>,
    VisitFn: Fn(u32, VisitPhase) -> Fut,
    Fut: Future<Output = Result<bool, E>>,
{
    let mut after = None;
    while let Some(node) = next_child(None, after)? {
        subtree_local(next_child, visit, node).await?;
        after = Some(node);
    }
    Ok(())
}

fn subtree_local<'a, E, Next, VisitFn, Fut>(
    next_child: &'a Next,
    visit: &'a VisitFn,
    node: u32,
) -> std::pin::Pin<Box<dyn Future<Output = Result<(), E>> + 'a>>
where
    Next: Fn(Option<u32>, Option<u32>) -> Result<Option<u32>, E>,
    VisitFn: Fn(u32, VisitPhase) -> Fut,
    Fut: Future<Output = Result<bool, E>>,
{
    Box::pin(async move {
        if !visit(node, VisitPhase::Pre).await? {
            return Ok(());
        }
        let mut after = None;
        while let Some(child) = next_child(Some(node), after)? {
            subtree_local(next_child, visit, child).await?;
            after = Some(child);
        }
        visit(node, VisitPhase::Post).await?;
        Ok(())
    })
}

/// Prepare a saved `Pairing<Source>` for a fresh `context` plugin pass with
/// optional highlighted line ranges (`[start, end)`, 0-based half-open).
///
/// 1. Replaces all leaf `highlighted` spans with spans covering `lhs_ranges`
///    and `rhs_ranges`.
/// 2. Unwraps synthetic untagged `join` wrapper folds created by a previous
///    `context` pass (`"N unchanged lines"`).
/// 3. Resets `visibility` on any fold state previously collapsed by `context`
///    or containing a highlighted span, while preserving non-context summaries
///    (e.g. `summarize`, `deleted-bodies`, `removed-runs`) that do not hold a
///    highlight.
pub fn prepare_for_shape(
    sides: &mut Pairing<Source>,
    lhs_ranges: &[(u32, u32)],
    rhs_ranges: &[(u32, u32)],
) {
    match sides {
        Pairing::Both { lhs, rhs } => {
            apply_side_highlights(lhs, lhs_ranges);
            apply_side_highlights(rhs, rhs_ranges);
        }
        Pairing::LeftOnly { lhs } => {
            apply_side_highlights(lhs, lhs_ranges);
        }
        Pairing::RightOnly { rhs } => {
            apply_side_highlights(rhs, rhs_ranges);
        }
    }

    // Unwrap synthetic `context` join wrapper folds before collecting states.
    for source in sides_mut(sides) {
        unwrap_context_joins(&mut source.root);
    }

    // Collect every fold_state_id that should be opened (context collapses or
    // anything containing a highlight on either side).
    let mut states_to_reset = BTreeSet::new();
    for source in sides.sides() {
        collect_reset_states(&source.root, &mut states_to_reset);
    }

    if !states_to_reset.is_empty() {
        for source in sides_mut(sides) {
            clear_visibility(&mut source.root, &states_to_reset);
        }
    }
}

fn sides_mut(sides: &mut Pairing<Source>) -> Vec<&mut Source> {
    match sides {
        Pairing::Both { lhs, rhs } => vec![lhs, rhs],
        Pairing::LeftOnly { lhs } => vec![lhs],
        Pairing::RightOnly { rhs } => vec![rhs],
    }
}

fn apply_side_highlights(source: &mut Source, ranges: &[(u32, u32)]) {
    let line_lengths: Vec<u32> = source
        .text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).len() as u32)
        .collect();
    apply_region_highlights(&mut source.root, ranges, &line_lengths);
}

fn apply_region_highlights(region: &mut Region, ranges: &[(u32, u32)], line_lengths: &[u32]) {
    match &mut region.node {
        Node::Leaf { highlighted, .. } => {
            highlighted.clear();
            if ranges.is_empty() {
                return;
            }
            for line in region.range.lines() {
                if ranges
                    .iter()
                    .any(|&(start, end)| line >= start && line < end)
                {
                    let end_column = line_lengths.get(line as usize).copied().unwrap_or(0);
                    highlighted.push(Span {
                        line,
                        start_column: 0,
                        end_column,
                    });
                }
            }
        }
        Node::Fold { children, .. } => {
            for child in children {
                apply_region_highlights(child, ranges, line_lengths);
            }
        }
    }
}

fn is_context_join_wrapper(region: &Region) -> bool {
    matches!(
        &region.node,
        Node::Fold { syntax: None, .. }
    ) && region.tags.is_empty()
        && region.visibility.collapsed
        && is_context_unchanged_label(&region.visibility.label)
}

fn is_context_unchanged_label(label: &str) -> bool {
    label
        .strip_suffix(" unchanged lines")
        .is_some_and(|prefix| !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit()))
}

fn is_context_label(label: &str) -> bool {
    if label.is_empty() || is_context_unchanged_label(label) {
        return true;
    }
    if let Some(prefix) = label.strip_suffix(" lines") {
        if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
        if let Some((_, count)) = prefix.rsplit_once(" … ") {
            if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn unwrap_context_joins(region: &mut Region) {
    let Node::Fold { children, .. } = &mut region.node else {
        return;
    };
    let mut unwrapped = Vec::with_capacity(children.len());
    for mut child in children.drain(..) {
        unwrap_context_joins(&mut child);
        if is_context_join_wrapper(&child) {
            if let Node::Fold {
                children: grand_children,
                ..
            } = child.node
            {
                unwrapped.extend(grand_children);
                continue;
            }
        }
        unwrapped.push(child);
    }
    *children = unwrapped;
}

/// Returns whether `region` contains any highlighted span.
fn collect_reset_states(region: &Region, states_to_reset: &mut BTreeSet<u32>) -> bool {
    let has_highlight = match &region.node {
        Node::Leaf { highlighted, .. } => !highlighted.is_empty(),
        Node::Fold { children, .. } => {
            let mut any = false;
            for child in children {
                any |= collect_reset_states(child, states_to_reset);
            }
            any
        }
    };
    if region.visibility.collapsed && (has_highlight || is_context_label(&region.visibility.label))
    {
        states_to_reset.insert(region.fold_state_id);
    }
    has_highlight
}

fn clear_visibility(region: &mut Region, states_to_reset: &BTreeSet<u32>) {
    if states_to_reset.contains(&region.fold_state_id) {
        region.visibility.collapsed = false;
        region.visibility.label.clear();
    }
    if let Node::Fold { children, .. } = &mut region.node {
        for child in children {
            clear_visibility(child, states_to_reset);
        }
    }
}
