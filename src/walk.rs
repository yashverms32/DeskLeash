//! Tree traversal with no Windows code in it, so it can be tested with a fake tree.

use crate::{
    error::Error,
    model::{Element, Limits, Tree},
};
use std::collections::VecDeque;

/// Visits a tree breadth-first, then returns it in document order.
///
/// Breadth-first matters when `max_nodes` is hit: we lose the deepest details
/// instead of losing whole branches that happen to come last.
///
/// `read` returns one element plus its children. `out_of_time` lets the caller
/// stop a walk through an app that answers too slowly.
pub(crate) fn walk<N>(
    root: N,
    limits: Limits,
    mut read: impl FnMut(&N) -> Result<(Element, Vec<N>), Error>,
    out_of_time: impl Fn() -> bool,
) -> Result<Tree, Error> {
    let mut found: Vec<Element> = Vec::new();
    let mut skipped = 0;
    let mut truncated = false;
    // Each entry: node, its depth, and its parent's position in `found`.
    let mut queue = VecDeque::from([(root, 0, None)]);

    while let Some((node, depth, parent)) = queue.pop_front() {
        let is_root = parent.is_none();
        if found.len() >= limits.max_nodes || (!is_root && out_of_time()) {
            truncated = true;
            break;
        }
        let (mut element, children) = match read(&node) {
            Ok(result) => result,
            Err(error) if is_root => return Err(error),
            Err(_) if out_of_time() => {
                truncated = true;
                break;
            }
            Err(_) => {
                // Apps redraw while we look at them, so controls can disappear.
                skipped += 1;
                continue;
            }
        };
        element.depth = depth;
        element.parent = parent;
        let position = found.len();
        // The last (or only) element may use up the budget during a text call.
        // Keep its metadata even when there is no next node to check.
        if out_of_time() {
            element.text = None;
            found.push(element);
            truncated = true;
            break;
        }
        found.push(element);

        if depth < limits.max_depth {
            queue.extend(children.into_iter().map(|c| (c, depth + 1, Some(position))));
        } else if !children.is_empty() {
            truncated = true;
        }
    }

    Ok(Tree {
        elements: document_order(found),
        skipped,
        truncated,
    })
}

/// Reorders breadth-first elements so every parent is followed by its subtree.
fn document_order(found: Vec<Element>) -> Vec<Element> {
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); found.len()];
    for (position, element) in found.iter().enumerate() {
        if let Some(parent) = element.parent {
            children[parent].push(position);
        }
    }

    let mut slots: Vec<Option<Element>> = found.into_iter().map(Some).collect();
    let mut ordered: Vec<Element> = Vec::with_capacity(slots.len());
    // Each entry: old position, and the parent's new index.
    let mut stack = Vec::new();
    if !slots.is_empty() {
        stack.push((0, None));
    }
    while let Some((position, parent)) = stack.pop() {
        if let Some(mut element) = slots[position].take() {
            element.index = ordered.len();
            element.parent = parent;
            // A stack is last-in first-out, so push in reverse to keep the order.
            for &child in children[position].iter().rev() {
                stack.push((child, Some(element.index)));
            }
            ordered.push(element);
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    // a -> (b -> (d, e), c -> f)
    fn children(name: char) -> Vec<char> {
        match name {
            'a' => vec!['b', 'c'],
            'b' => vec!['d', 'e'],
            'c' => vec!['f'],
            _ => vec![],
        }
    }

    fn run(max_depth: usize, max_nodes: usize, gone: &str) -> Result<Tree, Error> {
        let limits = Limits {
            max_depth,
            max_nodes,
        };
        let read = |name: &char| {
            if gone.contains(*name) {
                return Err(Error::Vanished("gone".into()));
            }
            let element = Element {
                name: name.to_string(),
                ..Default::default()
            };
            Ok((element, children(*name)))
        };
        walk('a', limits, read, || false)
    }

    fn names(tree: &Tree) -> String {
        tree.elements.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn document_order_with_indexes_and_parents() {
        let tree = run(12, 500, "").unwrap();
        assert_eq!(names(&tree), "abdecf");
        let links: Vec<_> = tree
            .elements
            .iter()
            .map(|e| (e.index, e.depth, e.parent))
            .collect();
        assert_eq!(
            links,
            [
                (0, 0, None),
                (1, 1, Some(0)),
                (2, 2, Some(1)),
                (3, 2, Some(1)),
                (4, 1, Some(0)),
                (5, 2, Some(4)),
            ]
        );
        assert!(!tree.truncated);
    }

    #[test]
    fn node_limit_drops_deep_nodes_first() {
        let tree = run(12, 3, "").unwrap();
        assert_eq!(names(&tree), "abc");
        assert!(tree.truncated);
        assert!(!run(12, 6, "").unwrap().truncated);
    }

    #[test]
    fn depth_limit_includes_that_depth() {
        let tree = run(1, 500, "").unwrap();
        assert_eq!(names(&tree), "abc");
        assert!(tree.truncated);
        assert!(!run(2, 500, "").unwrap().truncated);
    }

    #[test]
    fn vanished_element_takes_its_subtree_with_it() {
        let tree = run(12, 500, "b").unwrap();
        assert_eq!(names(&tree), "acf");
        assert_eq!((tree.skipped, tree.truncated), (1, false));
        assert_eq!(tree.elements[2].parent, Some(1));
        assert!(run(12, 500, "a").is_err());
    }

    #[test]
    fn deadline_keeps_the_root_and_marks_truncated() {
        let read = |name: &char| Ok((Element::default(), children(*name)));
        let tree = walk('a', Limits::default(), read, || true).unwrap();
        assert_eq!((tree.elements.len(), tree.truncated), (1, true));
    }

    #[test]
    fn deadline_during_the_only_element_discards_partial_text() {
        let expired = std::cell::Cell::new(false);
        let read = |_: &char| {
            let element = Element {
                name: "root".into(),
                text: Some("unfinished".into()),
                ..Default::default()
            };
            expired.set(true);
            Ok((element, vec![]))
        };
        let tree = walk('a', Limits::default(), read, || expired.get()).unwrap();
        assert_eq!(tree.elements[0].name, "root");
        assert_eq!(tree.elements[0].text, None);
        assert!(tree.truncated);
        assert_eq!(tree.skipped, 0);
    }
}
