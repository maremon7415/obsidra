//! Files that lie in a package or a torrent, as a tree whose folders open and close, below whatever the reader has
//! to say about them. Only the rows that are seen become widgets.

use super::*;
use obsidra_core::format;
use std::collections::HashMap;

struct Node {
    name: String,
    size: u64,
    depth: usize,
    up: Option<usize>,
    /// None is a file.
    inside: Option<Vec<usize>>,
    open: bool,
}

pub struct Tree {
    me: Weak<Tree>,
    pub widget: gtk::ScrolledWindow,
    list: gtk::ListView,
    pick: gtk::SingleSelection,
    rows: gtk::StringList,
    head: gtk::Widget,
    nodes: RefCell<Vec<Node>>,
    top: RefCell<Vec<usize>>,
    /// What is listed, below the head.
    shown: RefCell<Vec<usize>>,
    found: RefCell<(String, Vec<usize>, usize)>,
}

impl Tree {
    pub fn new(head: &impl IsA<gtk::Widget>) -> Rc<Self> {
        let rows = gtk::StringList::new(&["head"]);
        let pick = gtk::SingleSelection::builder().model(&rows).autoselect(false).can_unselect(true).build();
        let tree = Rc::new_cyclic(|me| {
            let factory = gtk::SignalListItemFactory::new();
            let of: Weak<Tree> = me.clone();
            factory.connect_bind(move |_, item| {
                let (item, Some(tree)) = (item.downcast_ref::<gtk::ListItem>().expect("list items"), of.upgrade()) else { return };
                let node = number(item);
                let row = node.map_or_else(|| tree.head.clone(), |i| tree.row(i));
                (item.set_selectable(node.is_some()), item.set_activatable(node.is_some()));
                item.set_focusable(node.is_some());
                item.set_child(Some(&adw::Clamp::builder().maximum_size(680).tightening_threshold(680).child(&row).build()));
            });
            factory.connect_unbind(|_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().expect("list items");
                // The head is used again when it comes back into view.
                if let Some(clamp) = item.child().and_downcast::<adw::Clamp>() {
                    clamp.set_child(None::<&gtk::Widget>);
                }
                item.set_child(None::<&gtk::Widget>);
            });
            let list = gtk::ListView::builder().model(&pick).factory(&factory).css_classes(["kind-tree"]).build();
            list.update_property(&[gtk::accessible::Property::Label(t!("Files"))]);
            let of: Weak<Tree> = me.clone();
            list.connect_activate(move |_, at| if let Some(tree) = of.upgrade() { tree.toggle(at as usize) });
            Tree {
                me: me.clone(),
                widget: gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list).vexpand(true).build(),
                list,
                pick,
                rows,
                head: head.clone().upcast(),
                nodes: RefCell::default(),
                top: RefCell::default(),
                shown: RefCell::default(),
                found: RefCell::default(),
            }
        });
        tree
    }

    /// Sorts the files into their folders, away from the interface when there are many.
    pub fn fill(&self, files: Vec<(PathBuf, u64)>) {
        let me = self.me.clone();
        read(move || Ok(build(files)), move |made| if let (Some(tree), Ok((nodes, top))) = (me.upgrade(), made) {
            tree.nodes.replace(nodes);
            tree.top.replace(top);
            tree.found.take();
            tree.list_all();
        });
    }

    fn list_all(&self) {
        let mut shown = vec![];
        self.top.borrow().iter().for_each(|i| self.below(*i, &mut shown));
        let names: Vec<String> = shown.iter().map(usize::to_string).collect();
        self.rows.splice(1, self.rows.n_items() - 1, &names.iter().map(String::as_str).collect::<Vec<_>>());
        self.shown.replace(shown);
    }

    /// A node and what is seen of its contents.
    fn below(&self, i: usize, out: &mut Vec<usize>) {
        let nodes = self.nodes.borrow();
        let mut left = vec![i];
        while let Some(i) = left.pop() {
            out.push(i);
            if let Some(inside) = nodes[i].inside.as_ref().filter(|_| nodes[i].open) {
                left.extend(inside.iter().rev());
            }
        }
    }

    fn toggle(&self, at: usize) {
        let Some(i) = at.checked_sub(1).and_then(|at| self.shown.borrow().get(at).copied()) else { return };
        if self.nodes.borrow()[i].inside.is_none() {
            return;
        }
        let mut before = vec![];
        self.below(i, &mut before);
        {
            let node = &mut self.nodes.borrow_mut()[i];
            node.open = !node.open;
        }
        let mut now = vec![];
        self.below(i, &mut now);
        self.shown.borrow_mut().splice(at - 1..at - 1 + before.len(), now.iter().copied());
        let names: Vec<String> = now.iter().map(usize::to_string).collect();
        self.rows.splice(at as u32, before.len() as u32, &names.iter().map(String::as_str).collect::<Vec<_>>());
        self.list.scroll_to(at as u32, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT, None);
    }

    fn row(&self, i: usize) -> gtk::Widget {
        let nodes = self.nodes.borrow();
        let node = &nodes[i];
        let line = gtk::Box::builder().spacing(8).margin_start(node.depth.min(24) as i32 * 20).css_classes(["tree-row"]).build();
        let arrow = gtk::Image::from_icon_name(if node.open { "pan-down-symbolic" } else { "pan-end-symbolic" });
        arrow.set_opacity(if node.inside.is_some() { 0.7 } else { 0.0 });
        line.append(&arrow);
        line.append(&icons::image(if node.inside.is_some() { icons::folder(std::path::Path::new("")) } else { icons::named(&node.name) }, 20));
        line.append(&gtk::Label::builder().label(&node.name).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).tooltip_text(&node.name).build());
        line.append(&gtk::Label::builder().label(format::size(node.size)).css_classes(["soft", "caption"]).build());
        if node.inside.is_some() {
            // Not the list's own way to open with one click: with that, the pointer takes the mark from what was found.
            let click = gtk::GestureClick::new();
            let me = self.me.clone();
            click.connect_released(move |click, _, _, _| if let Some(tree) = me.upgrade() {
                click.set_state(gtk::EventSequenceState::Claimed);
                let at = tree.shown.borrow().iter().position(|n| *n == i);
                if let Some(at) = at {
                    tree.toggle(at + 1);
                }
            });
            line.add_controller(click);
        }
        line.upcast()
    }

    /// How many files have the words in their names, and which of them is marked now.
    pub fn find(&self, words: &str, step: i32) -> (usize, usize) {
        let words = words.trim().to_lowercase();
        let mut found = self.found.borrow_mut();
        if found.0 != words {
            let all = if words.is_empty() { vec![] } else { self.nodes.borrow().iter().enumerate().filter(|n| n.1.name.to_lowercase().contains(&words)).map(|n| n.0).collect() };
            *found = (words, all, 0);
        } else if !found.1.is_empty() {
            found.2 = (found.2 as i64 + step as i64).rem_euclid(found.1.len() as i64) as usize;
        }
        let Some(hit) = found.1.get(found.2).copied() else {
            self.pick.set_selected(gtk::INVALID_LIST_POSITION);
            return (0, 0);
        };
        let mut changed = false;
        {
            let mut nodes = self.nodes.borrow_mut();
            let mut up = nodes[hit].up;
            while let Some(i) = up {
                changed |= !std::mem::replace(&mut nodes[i].open, true);
                up = nodes[i].up;
            }
        }
        if changed {
            self.list_all();
        }
        if let Some(at) = self.shown.borrow().iter().position(|i| *i == hit) {
            self.list.scroll_to(at as u32 + 1, gtk::ListScrollFlags::SELECT, None);
        }
        (found.2 + 1, found.1.len())
    }

    pub fn turn(&self, by: i32) {
        scroll_page(&self.list, by);
    }
}

fn build(files: Vec<(PathBuf, u64)>) -> (Vec<Node>, Vec<usize>) {
    let mut nodes: Vec<Node> = vec![];
    let mut folders: HashMap<PathBuf, usize> = HashMap::new();
    let mut top = vec![];
    for (path, size) in files {
        let mut up = None;
        let mut at = PathBuf::new();
        let parts: Vec<_> = path.components().filter_map(|c| if let std::path::Component::Normal(n) = c { Some(n.to_owned()) } else { None }).take(64).collect();
        for (depth, part) in parts.iter().enumerate() {
            at.push(part);
            let last = depth + 1 == parts.len();
            let known = if last { None } else { folders.get(&at).copied() };
            let i = known.unwrap_or_else(|| {
                nodes.push(Node { name: part.to_string_lossy().into_owned(), size: 0, depth, up, inside: (!last).then(Vec::new), open: false });
                let i = nodes.len() - 1;
                match up { Some(up) => if let Some(inside) = &mut nodes[up].inside { inside.push(i) }, None => top.push(i) }
                if !last {
                    folders.insert(at.clone(), i);
                }
                i
            });
            nodes[i].size = nodes[i].size.saturating_add(size);
            up = Some(i);
        }
    }
    // Folders first, then by name.
    let names: Vec<(bool, String)> = nodes.iter().map(|n| (n.inside.is_none(), n.name.to_lowercase())).collect();
    top.sort_by(|a, b| names[*a].cmp(&names[*b]));
    nodes.iter_mut().filter_map(|n| n.inside.as_mut()).for_each(|l| l.sort_by(|a, b| names[*a].cmp(&names[*b])));
    // A small tree stands open; of a large one the folders that are alone in theirs.
    if nodes.len() <= 60 {
        nodes.iter_mut().for_each(|n| n.open = n.inside.is_some());
    } else {
        let mut only = if let [one] = top[..] { Some(one) } else { None };
        while let Some(i) = only {
            nodes[i].open = nodes[i].inside.is_some();
            only = match nodes[i].inside.as_deref() { Some([one]) => Some(*one), _ => None };
        }
    }
    (nodes, top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_in_their_folders() {
        let (nodes, top) = build([("b/x.txt", 1), ("a.txt", 2), ("b/c/y", 3), ("/b/../z", 4)].map(|(p, s)| (p.into(), s)).into());
        let name = |i: &usize| (nodes[*i].name.as_str(), nodes[*i].size);
        assert_eq!(top.iter().map(name).collect::<Vec<_>>(), [("b", 8), ("a.txt", 2)]);
        assert_eq!(nodes[top[0]].inside.as_ref().unwrap().iter().map(name).collect::<Vec<_>>(), [("c", 3), ("x.txt", 1), ("z", 4)]);
        assert!(nodes[top[0]].open);
    }
}
