//! One file's live trees as a plugin sees them: the `cursor` resource. The
//! host walks the trees, positioning the cursor on each node before calling
//! the plugin; the plugin reads and edits through it, and edits apply
//! immediately.
use crate::hash::DftHashMap;
use crate::pairing::Pairing;
use crate::protocol::{
    FileChange, Node, Region, RegionVisibility, Source, SourcePos, SourceRange, Span, Visibility,
};
use std::collections::BTreeSet;

/// The before (`lhs`) or after (`rhs`) side of a comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Lhs,
    Rhs,
}

/// A region's side, its parent fold, and its path from the side's root.
#[derive(Clone)]
struct Place {
    side: Side,
    parent: Option<u32>,
    path: Vec<usize>,
}

/// One region as a plugin sees it: shallow, with its parent and its
/// children's ids rather than nested subtrees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionView {
    pub side: Side,
    pub id: u32,
    /// The fold that holds this region; none for a top-level region.
    pub parent: Option<u32>,
    pub fold_state_id: u32,
    pub range: SourceRange,
    pub tags: Vec<String>,
    pub visibility: Visibility,
    pub kind: Kind,
    pub children: Vec<u32>,
}

/// A leaf tiles the file; a fold's range is the hull of its children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Leaf {
        alignment_id: u32,
        changed: Vec<Span>,
        highlighted: Vec<Span>,
    },
    Fold,
}

/// Visible collapsed rows and open-line runs within a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowSummary {
    pub collapsed: u32,
    pub leading: u32,
    pub trailing: u32,
    pub longest_gap: u32,
}

/// The regions a cut or join created, per side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionIds {
    Both(u32, u32),
    LeftOnly(u32),
    RightOnly(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    Link,
    Join,
}

/// Why an edit or a lookup was refused. Nothing changes on a refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveError {
    NoRegion(u32),
    CutFold(u32),
    CutOutside {
        id: u32,
        offset: u32,
        len: u32,
    },
    UnevenSides(u32),
    TooFewRegions(Grouping),
    Repeated {
        grouping: Grouping,
        ids: Vec<u32>,
    },
    OneSided(Vec<u32>),
    NotSiblings(Vec<u32>),
    NoNextSibling(u32),
    /// A structural edit on a visibility-only cursor.
    VisibilityOnly(u32),
}

/// A file's trees, the next unused IDs, and where the current walk stands.
pub struct Cursor {
    pub file: FileChange,
    sides: Pairing<Source>,
    /// The region the cursor is on: the one the current callback visits.
    pub id: u32,
    /// IDs from here up were made during the current walk, which skips them.
    limit: u32,
    next_region_id: u32,
    next_alignment_id: u32,
    places: DftHashMap<u32, Place>,
    /// The regions in each fold state.
    states: DftHashMap<u32, Vec<u32>>,
    visibility_only: bool,
    /// The first structural edit refused by a visibility-only cursor.
    refused: Option<MoveError>,
    /// Each region's visibility before `set_collapsed` or `set_label` first
    /// touched it.
    before: DftHashMap<u32, Visibility>,
}

impl Cursor {
    /// A cursor on the file's first region. A file with no regions, such as
    /// an empty one, has nothing to stand on: its sides come back as given.
    #[allow(clippy::result_large_err)] // The sides are handed back, not an error.
    pub fn new(file: FileChange, sides: Pairing<Source>) -> Result<Self, Pairing<Source>> {
        let Some(first) = sides.sides().first().map(|source| source.root.id) else {
            return Err(sides);
        };
        let mut next_region_id = 1;
        let mut next_alignment_id = 0;
        let mut states: DftHashMap<u32, Vec<u32>> = DftHashMap::default();
        for source in sides.sides() {
            walk(top(source), &mut |region| {
                states
                    .entry(region.fold_state_id)
                    .or_default()
                    .push(region.id);
                next_region_id = next_region_id.max(region.id + 1);
                if let Some(alignment) = region.alignment_id() {
                    next_alignment_id = next_alignment_id.max(alignment + 1);
                }
            });
        }
        let mut places = DftHashMap::default();
        for (side, source) in [(Side::Lhs, sides.lhs()), (Side::Rhs, sides.rhs())] {
            if let Some(source) = source {
                place(top(source), 0, None, side, &[], &mut places);
            }
        }
        Ok(Self {
            file,
            sides,
            id: first,
            limit: next_region_id,
            next_region_id,
            next_alignment_id,
            places,
            states,
            visibility_only: false,
            refused: None,
            before: DftHashMap::default(),
        })
    }

    /// The same cursor, refusing `cut`, `join` and `link`.
    pub fn visibility_only(self) -> Self {
        Self {
            visibility_only: true,
            ..self
        }
    }

    pub fn refused(&self) -> Option<&MoveError> {
        self.refused.as_ref()
    }

    fn refuse_structure(&mut self, id: u32) -> Result<(), MoveError> {
        if !self.visibility_only {
            return Ok(());
        }
        let error = MoveError::VisibilityOnly(id);
        self.refused.get_or_insert(error.clone());
        Err(error)
    }

    /// The edited sides, once the plugins are done.
    pub fn into_sides(self) -> Pairing<Source> {
        self.sides
    }

    /// Start a walk over the nodes that exist now, from the first region.
    pub fn rewind(&mut self) {
        self.id = self.top_level()[0];
        self.limit = self.next_region_id;
    }

    /// The top-level regions, lhs before rhs.
    fn top_level(&self) -> Vec<u32> {
        self.sides
            .sides()
            .iter()
            .map(|source| source.root.id)
            .collect()
    }

    /// The next child of `parent` (none: the next top-level region) after
    /// `after`, skipping nodes this walk created.
    pub fn next_child(
        &self,
        parent: Option<u32>,
        after: Option<u32>,
    ) -> Result<Option<u32>, MoveError> {
        let children = match parent {
            Some(parent) => self.get(parent)?.children,
            None => self.top_level(),
        };
        let start = match after {
            None => 0,
            Some(mut previous) => loop {
                if let Some(index) = children.iter().position(|&id| id == previous) {
                    break index + 1;
                }
                // The node was wrapped during this walk: continue after its wrapper.
                match self.get(previous)?.parent {
                    Some(parent) => previous = parent,
                    None => return Err(MoveError::NoRegion(previous)),
                }
            },
        };
        Ok(children.into_iter().skip(start).find(|&id| id < self.limit))
    }

    /// One region and its immediate children.
    pub fn get(&self, id: u32) -> Result<RegionView, MoveError> {
        let place = self.place(id)?;
        let region = self.region(id)?;
        let children = region.children().iter().map(|child| child.id).collect();
        Ok(view(region, place.parent, place.side, children))
    }

    /// Original text covered by this region's whole-line range.
    pub fn text(&self, id: u32) -> Result<String, MoveError> {
        let range = self.region(id)?.range.lines();
        Ok(self
            .source_on(self.place(id)?.side)
            .text
            .split_inclusive('\n')
            .skip(range.start as usize)
            .take(range.len())
            .collect())
    }

    /// Summary of visible collapsed rows and open-line runs beneath a node.
    pub fn display(&self, id: u32) -> Result<RowSummary, MoveError> {
        fn summarize(region: &Region) -> RowSummary {
            if region.visibility.collapsed {
                return RowSummary {
                    collapsed: 1,
                    leading: 0,
                    trailing: 0,
                    longest_gap: 0,
                };
            }
            match &region.node {
                Node::Leaf { .. } => {
                    let n = region.range.lines().len() as u32;
                    RowSummary {
                        collapsed: 0,
                        leading: n,
                        trailing: n,
                        longest_gap: n,
                    }
                }
                Node::Fold { children, .. } => {
                    let mut rows = RowSummary {
                        collapsed: 0,
                        leading: 0,
                        trailing: 0,
                        longest_gap: 0,
                    };
                    for child in children {
                        let next = summarize(child);
                        rows.longest_gap = rows
                            .longest_gap
                            .max(next.longest_gap)
                            .max(rows.trailing + next.leading);
                        if rows.collapsed == 0 {
                            rows.leading += next.leading;
                        }
                        rows.trailing = if next.collapsed == 0 {
                            rows.trailing + next.trailing
                        } else {
                            next.trailing
                        };
                        rows.collapsed += next.collapsed;
                    }
                    rows
                }
            }
        }
        Ok(summarize(self.region(id)?))
    }

    /// Resolve an ordered sibling sequence across sides. None means conflicting
    /// alignment; an empty sequence means all members are one-sided.
    pub fn matching_siblings(&self, ids: &[u32]) -> Result<Option<Vec<u32>>, MoveError> {
        check_regions(ids, Grouping::Join)?;
        let first = self.place(ids[0])?;
        let mut nodes = Vec::with_capacity(ids.len());
        for &id in ids {
            // Every region must sit on the first one's side.
            if self.place(id)?.side != first.side {
                return Err(MoveError::NoRegion(id));
            }
            nodes.push(self.region(id)?);
        }
        let siblings: Vec<_> = match first.parent {
            Some(parent) => self
                .region(parent)?
                .children()
                .iter()
                .map(|region| region.id)
                .collect(),
            None => vec![ids[0]],
        };
        let start = siblings.iter().position(|id| *id == ids[0]).unwrap();
        if siblings.get(start..start + ids.len()) != Some(ids) {
            return Err(MoveError::NotSiblings(ids.to_vec()));
        }
        let Some(other) = side_of(&self.sides, first.side.other()) else {
            return Ok(Some(Vec::new()));
        };
        fn matches(a: &Region, b: &Region) -> bool {
            match (&a.node, &b.node) {
                (
                    Node::Leaf {
                        alignment_id: a, ..
                    },
                    Node::Leaf {
                        alignment_id: b, ..
                    },
                ) => a == b,
                (Node::Fold { .. }, Node::Fold { .. }) => a.fold_state_id == b.fold_state_id,
                _ => false,
            }
        }
        fn search(regions: &[Region], nodes: &[&Region]) -> Option<Vec<u32>> {
            for window in regions.windows(nodes.len()) {
                if nodes.iter().zip(window).all(|(a, b)| matches(a, b)) {
                    return Some(window.iter().map(|r| r.id).collect());
                }
            }
            for region in regions {
                if let Node::Fold { children, .. } = &region.node {
                    if let Some(ids) = search(children, nodes) {
                        return Some(ids);
                    }
                }
            }
            None
        }
        let mut paired = false;
        walk(top(other), &mut |r| {
            paired |= nodes.iter().any(|n| matches(n, r));
        });
        Ok(if paired {
            search(top(other), &nodes)
        } else {
            Some(Vec::new())
        })
    }

    /// Leaves intersecting a half-open source line range, in document order.
    pub fn leaves(&self, side: Side, start: u32, end: u32) -> Vec<u32> {
        let mut ids = Vec::new();
        if start >= end {
            return ids;
        }
        if let Some(source) = side_of(&self.sides, side) {
            walk(top(source), &mut |region| {
                let lines = region.range.lines();
                if matches!(region.node, Node::Leaf { .. })
                    && lines.start < end
                    && start < lines.end
                {
                    ids.push(region.id);
                }
            });
        }
        ids
    }

    /// Whether this region contains changed bytes or an unpaired leaf on its own side.
    pub fn has_changes(&self, id: u32) -> Result<bool, MoveError> {
        let mut changes = false;
        walk(std::slice::from_ref(self.region(id)?), &mut |region| {
            if let Node::Leaf { pair, changed, .. } = &region.node {
                changes |= !changed.is_empty() || pair.is_none();
            }
        });
        Ok(changes)
    }

    /// Whether this region contains highlighted spans on its own side.
    pub fn has_highlights(&self, id: u32) -> Result<bool, MoveError> {
        let mut highlights = false;
        walk(std::slice::from_ref(self.region(id)?), &mut |region| {
            if let Node::Leaf { highlighted, .. } = &region.node {
                highlights |= !highlighted.is_empty();
            }
        });
        Ok(highlights)
    }

    /// Opposite-side leaf with the same alignment; folds and unmatched leaves return None.
    pub fn paired_leaf(&self, id: u32) -> Result<Option<u32>, MoveError> {
        Ok(match self.region(id)?.node {
            Node::Leaf { pair, .. } => pair,
            Node::Fold { .. } => None,
        })
    }

    /// All regions sharing this region's collapse state, including itself.
    pub fn linked_regions(&self, id: u32) -> Result<Vec<u32>, MoveError> {
        let state = self.region(id)?.fold_state_id;
        let mut ids = self.states[&state].clone();
        // The lhs before the rhs, each in preorder.
        ids.sort_by(|a, b| {
            let (a, b) = (&self.places[a], &self.places[b]);
            (a.side == Side::Rhs, &a.path).cmp(&(b.side == Side::Rhs, &b.path))
        });
        Ok(ids)
    }

    /// No leaf in this subtree has an opposite-side match.
    pub fn is_one_sided(&self, id: u32) -> Result<bool, MoveError> {
        let mut paired = false;
        walk(std::slice::from_ref(self.region(id)?), &mut |region| {
            paired |= matches!(region.node, Node::Leaf { pair: Some(_), .. });
        });
        Ok(!paired)
    }

    /// Original file text. An absent side is None; an empty side is Some("").
    pub fn source(&self, side: Side) -> Option<String> {
        side_of(&self.sides, side).map(|source| source.text.clone())
    }

    /// Siblings on this node's side, in source order, including the node itself.
    pub fn siblings(&self, id: u32) -> Result<Vec<u32>, MoveError> {
        let view = self.get(id)?;
        let children = match view.parent {
            Some(parent) => self.get(parent)?.children,
            None => self.top_level(),
        };
        let mut siblings = Vec::new();
        for child in children {
            if self.get(child)?.side == view.side {
                siblings.push(child);
            }
        }
        Ok(siblings)
    }

    /// Enclosing folds, nearest first.
    pub fn ancestors(&self, id: u32) -> Result<Vec<RegionView>, MoveError> {
        let mut ancestors = Vec::new();
        let mut view = self.get(id)?;
        while let Some(parent) = view.parent {
            view = self.get(parent)?;
            ancestors.push(view.clone());
        }
        Ok(ancestors)
    }

    /// Split a leaf and its paired leaf at a relative line offset. Returns the new tails.
    pub fn cut(&mut self, id: u32, offset: u32) -> Result<RegionIds, MoveError> {
        self.refuse_structure(id)?;
        let leaf = self.region(id)?;
        let Node::Leaf { pair, .. } = leaf.node else {
            return Err(MoveError::CutFold(id));
        };
        let len = leaf.range.lines().len() as u32;
        if !(0 < offset && offset < len) {
            return Err(MoveError::CutOutside { id, offset, len });
        }
        // Validate both sides before allocating IDs or changing either tree.
        let mut cuts = vec![self.place(id)?.clone()];
        if let Some(pair) = pair {
            if self.region(pair)?.range.lines().len() as u32 != len {
                return Err(MoveError::UnevenSides(id));
            }
            cuts.push(self.place(pair)?.clone());
        }
        // The lhs tail is numbered first, and its id is the tails' fold state.
        cuts.sort_by_key(|place| place.side == Side::Rhs);
        let piece_alignment = self.next_alignment_id;
        self.next_alignment_id += 1;
        let tails: Vec<u32> = (self.next_region_id..).take(cuts.len()).collect();
        self.next_region_id += cuts.len() as u32;
        let (mut lhs, mut rhs) = (None, None);
        for (Place { side, parent, path }, &tail) in cuts.into_iter().zip(&tails) {
            let partner = tails.iter().copied().find(|&other| other != tail);
            let (&index, holder) = path.split_last().expect("a path is never empty");
            let list = siblings(tree_mut(&mut self.sides, side), holder);
            let leaf = list.remove(index);
            let pieces = split(leaf, offset, tail, piece_alignment, tails[0], partner);
            list.splice(index..index, pieces);
            // The tail and every later sibling moved one index along.
            place(list, index + 1, parent, side, holder, &mut self.places);
            match side {
                Side::Lhs => lhs = Some(tail),
                Side::Rhs => rhs = Some(tail),
            }
        }
        self.states.insert(tails[0], tails);
        Ok(region_ids(lhs, rhs))
    }

    /// Wrap consecutive siblings on each side in new open, unlabelled folds.
    pub fn join(&mut self, ids: &[u32]) -> Result<RegionIds, MoveError> {
        self.refuse_structure(ids.first().copied().unwrap_or_default())?;
        check_regions(ids, Grouping::Join)?;
        let located = ids
            .iter()
            .map(|id| self.place(*id))
            .collect::<Result<Vec<_>, MoveError>>()?;
        // Compute and validate every sibling range before draining either side.
        let mut groups = Vec::new();
        for side in [Side::Lhs, Side::Rhs] {
            let mut paths: Vec<&Vec<usize>> = located
                .iter()
                .filter(|place| place.side == side)
                .map(|place| &place.path)
                .collect();
            if paths.is_empty() {
                continue;
            }
            if paths.len() < 2 {
                return Err(MoveError::OneSided(ids.to_vec()));
            }
            // Child-index paths sort in document order.
            paths.sort();
            let parent = &paths[0][..paths[0].len() - 1];
            let first = paths[0][paths[0].len() - 1];
            let adjacent = paths.iter().enumerate().all(|(offset, path)| {
                path.len() == paths[0].len()
                    && &path[..path.len() - 1] == parent
                    && path[path.len() - 1] == first + offset
            });
            if !adjacent {
                return Err(MoveError::NotSiblings(ids.to_vec()));
            }
            groups.push((side, parent.to_vec(), first, paths.len()));
        }
        let mut state = None;
        let (mut lhs, mut rhs) = (None, None);
        for (side, parent, first, count) in groups {
            let tree = tree_mut(&mut self.sides, side);
            // A joined fold sits in its parent's body.
            let holder = at(tree, &parent);
            let Node::Fold { indent, .. } = holder.node else {
                unreachable!("a path descends through folds");
            };
            let holder = holder.id;
            let list = siblings(tree, &parent);
            let children: Vec<Region> = list.drain(first..first + count).collect();
            let range = SourceRange {
                start: children[0].range.start,
                end: children[children.len() - 1].range.end,
            };
            let id = self.next_region_id;
            self.next_region_id += 1;
            match side {
                Side::Lhs => lhs = Some(id),
                Side::Rhs => rhs = Some(id),
            }
            let fold_state_id = *state.get_or_insert(id);
            self.states.entry(fold_state_id).or_default().push(id);
            list.insert(
                first,
                Region {
                    id,
                    fold_state_id,
                    range,
                    tags: Vec::new(),
                    visibility: Visibility::default(),
                    node: Node::Fold {
                        children,
                        indent,
                        syntax: None,
                    },
                },
            );
            // The new fold, its children, and every later sibling moved.
            place(list, first, Some(holder), side, &parent, &mut self.places);
        }
        Ok(region_ids(lhs, rhs))
    }

    /// Merge the fold states of `ids` into the first's; all collapse if any was.
    pub fn link(&mut self, ids: &[u32]) -> Result<(), MoveError> {
        self.refuse_structure(ids.first().copied().unwrap_or_default())?;
        check_regions(ids, Grouping::Link)?;
        let state = self.region(ids[0])?.fold_state_id;
        let mut collapsed = false;
        for &id in ids {
            collapsed |= self.region(id)?.visibility.collapsed;
        }
        let merged = ids
            .iter()
            .map(|id| Ok(self.region(*id)?.fold_state_id))
            .collect::<Result<BTreeSet<u32>, MoveError>>()?;
        let mut members = Vec::new();
        for old in merged {
            members.extend(
                self.states
                    .remove(&old)
                    .expect("every fold state is indexed"),
            );
        }
        let Cursor { sides, places, .. } = self;
        for id in &members {
            let place = &places[id];
            let region = at_mut(tree_mut(sides, place.side), &place.path);
            region.fold_state_id = state;
            region.visibility.collapsed = collapsed;
        }
        self.states.insert(state, members);
        Ok(())
    }

    /// Set the shared collapsed state.
    pub fn set_collapsed(&mut self, region: u32, collapsed: bool) -> Result<(), MoveError> {
        let state = self.region(region)?.fold_state_id;
        for id in self.states[&state].clone() {
            self.visibility_mut(id)?.collapsed = collapsed;
        }
        Ok(())
    }

    /// Set or clear a region's label.
    pub fn set_label(&mut self, region: u32, label: Option<String>) -> Result<(), MoveError> {
        self.visibility_mut(region)?.label = label.unwrap_or_default();
        Ok(())
    }

    /// The regions whose visibility `set_collapsed` or `set_label` changed,
    /// by id.
    pub fn visibility_changes(&self) -> Vec<RegionVisibility> {
        let mut changes: Vec<RegionVisibility> = self
            .before
            .iter()
            .filter_map(|(&id, before)| {
                let visibility = &self.region(id).ok()?.visibility;
                (visibility != before).then(|| RegionVisibility {
                    id,
                    visibility: visibility.clone(),
                })
            })
            .collect();
        changes.sort_by_key(|change| change.id);
        changes
    }

    fn visibility_mut(&mut self, id: u32) -> Result<&mut Visibility, MoveError> {
        let place = self.places.get(&id).ok_or(MoveError::NoRegion(id))?;
        let visibility = &mut at_mut(tree_mut(&mut self.sides, place.side), &place.path).visibility;
        self.before.entry(id).or_insert_with(|| visibility.clone());
        Ok(visibility)
    }

    fn place(&self, id: u32) -> Result<&Place, MoveError> {
        self.places.get(&id).ok_or(MoveError::NoRegion(id))
    }

    /// The region with this `id`, on whichever side holds it.
    fn region(&self, id: u32) -> Result<&Region, MoveError> {
        let place = self.place(id)?;
        Ok(at(top(self.source_on(place.side)), &place.path))
    }

    fn source_on(&self, side: Side) -> &Source {
        side_of(&self.sides, side).expect("an indexed region's side exists")
    }
}

impl Side {
    fn other(self) -> Self {
        match self {
            Self::Lhs => Self::Rhs,
            Self::Rhs => Self::Lhs,
        }
    }
}

/// Index `regions[start..]` and everything beneath them: the children of
/// `parent`, which sits at `prefix`.
fn place(
    regions: &[Region],
    start: usize,
    parent: Option<u32>,
    side: Side,
    prefix: &[usize],
    places: &mut DftHashMap<u32, Place>,
) {
    for (index, region) in regions.iter().enumerate().skip(start) {
        let path = [prefix, &[index]].concat();
        place(region.children(), 0, Some(region.id), side, &path, places);
        places.insert(region.id, Place { side, parent, path });
    }
}

/// A region as a plugin sees it: shallow, with its parent and children.
fn view(region: &Region, parent: Option<u32>, side: Side, children: Vec<u32>) -> RegionView {
    RegionView {
        side,
        id: region.id,
        parent,
        fold_state_id: region.fold_state_id,
        range: region.range,
        tags: region.tags.clone(),
        visibility: region.visibility.clone(),
        kind: match &region.node {
            Node::Leaf {
                alignment_id,
                changed,
                highlighted,
                ..
            } => Kind::Leaf {
                alignment_id: *alignment_id,
                changed: changed.clone(),
                highlighted: highlighted.clone(),
            },
            Node::Fold { .. } => Kind::Fold,
        },
        children,
    }
}

impl std::fmt::Display for Grouping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Link => "a link",
            Self::Join => "a join",
        })
    }
}

impl std::fmt::Display for MoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRegion(id) => write!(f, "no region {id}"),
            Self::CutFold(id) => write!(f, "region {id} is a fold; only a leaf can be cut"),
            Self::CutOutside { id, offset, len } => write!(
                f,
                "line {offset} is not inside region {id}, which has {len} lines"
            ),
            Self::UnevenSides(id) => write!(f, "region {id} has a different length on each side"),
            Self::TooFewRegions(grouping) => write!(f, "{grouping} needs at least two regions"),
            Self::Repeated { grouping, ids } => {
                write!(f, "{grouping} lists a region twice: {ids:?}")
            }
            Self::OneSided(ids) => write!(f, "a side holds only one of the joined regions {ids:?}"),
            Self::NotSiblings(ids) => {
                write!(f, "the joined regions {ids:?} are not consecutive siblings")
            }
            Self::NoNextSibling(id) => write!(f, "region {id} has no next sibling"),
            Self::VisibilityOnly(_) => write!(f, "deferred plugins may only change visibility"),
        }
    }
}

impl std::error::Error for MoveError {}

fn side_of(sides: &Pairing<Source>, side: Side) -> Option<&Source> {
    match side {
        Side::Lhs => sides.lhs(),
        Side::Rhs => sides.rhs(),
    }
}

fn walk(regions: &[Region], visit: &mut impl FnMut(&Region)) {
    for region in regions {
        visit(region);
        if let Node::Fold { children, .. } = &region.node {
            walk(children, visit);
        }
    }
}

/// A side's tree, as a one-region list holding its root.
fn top(source: &Source) -> &[Region] {
    std::slice::from_ref(&source.root)
}

/// A side's tree, as a one-region list holding its root.
fn tree_mut(sides: &mut Pairing<Source>, side: Side) -> &mut [Region] {
    let source = match (side, sides) {
        (Side::Lhs, Pairing::Both { lhs, .. } | Pairing::LeftOnly { lhs }) => lhs,
        (Side::Rhs, Pairing::Both { rhs, .. } | Pairing::RightOnly { rhs }) => rhs,
        _ => unreachable!("an indexed region's side exists"),
    };
    std::slice::from_mut(&mut source.root)
}

/// The region at a path.
fn at<'a>(regions: &'a [Region], path: &[usize]) -> &'a Region {
    let (&index, rest) = path.split_first().expect("a path is never empty");
    match (rest.is_empty(), &regions[index].node) {
        (true, _) => &regions[index],
        (false, Node::Fold { children, .. }) => at(children, rest),
        (false, Node::Leaf { .. }) => unreachable!("a path descends through folds"),
    }
}

fn at_mut<'a>(regions: &'a mut [Region], path: &[usize]) -> &'a mut Region {
    let (&index, rest) = path.split_first().expect("a path is never empty");
    if rest.is_empty() {
        return &mut regions[index];
    }
    match &mut regions[index].node {
        Node::Fold { children, .. } => at_mut(children, rest),
        Node::Leaf { .. } => unreachable!("a path descends through folds"),
    }
}

/// The children of the fold at `parent`: the sibling list a path's last
/// index points into. The root has no siblings, so `parent` is never empty.
fn siblings<'a>(regions: &'a mut [Region], parent: &[usize]) -> &'a mut Vec<Region> {
    let (&index, rest) = parent.split_first().expect("the root has no siblings");
    let Node::Fold { children, .. } = &mut regions[index].node else {
        unreachable!("a path descends through folds");
    };
    if rest.is_empty() {
        children
    } else {
        siblings(children, rest)
    }
}

/// A leaf split at relative line `offset`. The first piece keeps the leaf's
/// identity and pair; the second takes `id`, `alignment_id`,
/// `fold_state_id` and `pair`, the other side's new tail.
fn split(
    leaf: Region,
    offset: u32,
    id: u32,
    alignment_id: u32,
    fold_state_id: u32,
    pair: Option<u32>,
) -> [Region; 2] {
    let Node::Leaf {
        changed,
        highlighted,
        pair: head_pair,
        ..
    } = &leaf.node
    else {
        unreachable!("only leaves are cut");
    };
    let boundary = SourcePos {
        line: leaf.range.start.line + offset,
        column: 0,
    };
    let piece = |range: SourceRange, id: u32, alignment_id: u32, fold_state_id: u32, pair| {
        let lines = range.lines();
        Region {
            id,
            fold_state_id,
            range,
            tags: leaf.tags.clone(),
            visibility: leaf.visibility.clone(),
            node: Node::Leaf {
                alignment_id,
                pair,
                changed: changed
                    .iter()
                    .copied()
                    .filter(|span| lines.contains(&span.line))
                    .collect(),
                highlighted: highlighted
                    .iter()
                    .copied()
                    .filter(|span| lines.contains(&span.line))
                    .collect(),
            },
        }
    };
    let head = piece(
        SourceRange {
            start: leaf.range.start,
            end: boundary,
        },
        leaf.id,
        leaf.alignment_id().expect("a leaf"),
        leaf.fold_state_id,
        *head_pair,
    );
    let tail = piece(
        SourceRange {
            start: boundary,
            end: leaf.range.end,
        },
        id,
        alignment_id,
        fold_state_id,
        pair,
    );
    [head, tail]
}

/// Two or more distinct region ids.
fn check_regions(ids: &[u32], grouping: Grouping) -> Result<(), MoveError> {
    if ids.len() < 2 {
        return Err(MoveError::TooFewRegions(grouping));
    }
    if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(MoveError::Repeated {
            grouping,
            ids: ids.to_vec(),
        });
    }
    Ok(())
}

fn region_ids(lhs: Option<u32>, rhs: Option<u32>) -> RegionIds {
    match (lhs, rhs) {
        (Some(lhs), Some(rhs)) => RegionIds::Both(lhs, rhs),
        (Some(lhs), None) => RegionIds::LeftOnly(lhs),
        (None, Some(rhs)) => RegionIds::RightOnly(rhs),
        (None, None) => unreachable!("a successful cut/join creates at least one region"),
    }
}

#[cfg(test)]
mod mutations;

#[cfg(test)]
pub(crate) mod tests;
