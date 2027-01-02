//! The folders of a project, as a tree whose leaves are the files.

use std::collections::HashMap;
use std::ops::Range;

/// The number of a file or of a folder in the tree. The files come first, with the numbers that they have in the graph.
pub type Node = usize;

pub struct Tree {
    /// Empty for the root. The files that have folders beside them are in a folder of their own, with the same path.
    paths: Vec<Box<str>>,
    parents: Vec<Node>,
    /// Empty for a file.
    children: Vec<Vec<Node>>,
    /// How many files each one has: 1 for a file.
    counts: Vec<u32>,
    files: usize,
    /// The folders, the deepest first: what a folder has always comes before it.
    deepest_first: Vec<Node>,
}

impl Tree {
    pub fn new(files: &[Box<str>]) -> Self {
        let mut tree = Self {
            paths: files.to_vec(),
            parents: vec![0; files.len()],
            children: vec![Vec::new(); files.len()],
            counts: vec![1; files.len()],
            files: files.len(),
            deepest_first: Vec::new(),
        };
        let root = tree.add_folder("");
        let mut known: HashMap<&str, Node> = HashMap::from([("", root)]);
        for (file, path) in files.iter().enumerate() {
            let mut inside = root;
            for (at, _) in path.match_indices('/') {
                let folder = &path[..at];
                inside = *known.entry(folder).or_insert_with(|| {
                    let new = tree.add_folder(folder);
                    tree.children[inside].push(new);
                    new
                });
            }
            tree.children[inside].push(file);
        }
        tree.settle(root);
        tree
    }

    fn add_folder(&mut self, path: &str) -> Node {
        self.paths.push(path.into());
        self.parents.push(0);
        self.children.push(Vec::new());
        self.counts.push(0);
        self.paths.len() - 1
    }

    /// Puts the files beside folders together, and removes the folders that only have another one.
    fn settle(&mut self, root: Node) {
        let mut next = vec![root];
        let mut order = Vec::new();
        while let Some(folder) = next.pop() {
            while let &[only] = &*self.children[folder]
                && only >= self.files
            {
                self.children[folder] = std::mem::take(&mut self.children[only]);
                // The root stays without a name: it is the project.
                if folder != root {
                    self.paths[folder] = self.paths[only].clone();
                }
            }
            let all = std::mem::take(&mut self.children[folder]);
            let (own, mut folders): (Vec<_>, Vec<_>) =
                all.into_iter().partition(|&one| one < self.files);
            if own.is_empty() || folders.is_empty() {
                folders.extend(own);
            } else {
                let path = self.paths[folder].clone();
                let beside = self.add_folder(&path);
                self.children[beside] = own;
                folders.push(beside);
            }
            for &one in &folders {
                self.parents[one] = folder;
            }
            next.extend(folders.iter().filter(|&&one| one >= self.files));
            self.children[folder] = folders;
            order.push(folder);
        }
        order.reverse();
        for &folder in &order {
            self.counts[folder] = self.children[folder]
                .iter()
                .map(|&one| self.counts[one])
                .sum();
        }
        self.deepest_first = order;
    }

    pub fn root(&self) -> Node {
        self.files
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn files(&self) -> Range<Node> {
        0..self.files
    }

    pub fn deepest_first(&self) -> &[Node] {
        &self.deepest_first
    }

    pub fn path(&self, node: Node) -> &str {
        &self.paths[node]
    }

    pub fn children(&self, folder: Node) -> &[Node] {
        &self.children[folder]
    }

    pub fn count(&self, node: Node) -> u32 {
        self.counts[node]
    }

    /// The folder of a file or of a folder. `None` for the root.
    pub fn parent(&self, node: Node) -> Option<Node> {
        (node != self.root()).then(|| self.parents[node])
    }

    /// Itself, its folder, the folder of this one, up to the root.
    pub fn up_from(&self, node: Node) -> impl Iterator<Item = Node> {
        std::iter::successors(Some(node), |&one| self.parent(one))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(tree: &Tree, node: Node) -> String {
        let inside = tree.children(node).iter().map(|&one| shown(tree, one));
        let inside = inside.collect::<Vec<_>>().join(" ");
        match inside.is_empty() {
            true => tree.path(node).to_owned(),
            false => format!("{}({inside})", tree.path(node)),
        }
    }

    #[test]
    fn tree() {
        let paths = [
            "a.c",
            "lib/deep/x.c",
            "lib/deep/y.c",
            "src/b.c",
            "src/in/c.c",
        ];
        let tree = Tree::new(&paths.map(Into::into));
        assert_eq!(
            shown(&tree, tree.root()),
            "(lib/deep(lib/deep/x.c lib/deep/y.c) src(src/in(src/in/c.c) src(src/b.c)) (a.c))"
        );
        assert_eq!(tree.count(tree.root()), 5);
        let beside = tree.parent(3).unwrap();
        let folder = tree.parent(beside).unwrap();
        assert_eq!((tree.path(beside), tree.path(folder)), ("src", "src"));
        assert_eq!(tree.up_from(3).count(), 4);
        for &folder in tree.deepest_first() {
            let all = tree.children(folder).iter();
            assert!(
                all.map(|&one| tree.parent(one))
                    .all(|one| one == Some(folder))
            );
        }
    }

    #[test]
    fn nothing() {
        let tree = Tree::new(&[]);
        assert_eq!(tree.count(tree.root()), 0);
        // Everything is in one folder.
        let tree = Tree::new(&["src/a.c".into(), "src/b.c".into()]);
        assert_eq!(shown(&tree, tree.root()), "(src/a.c src/b.c)");
    }
}
