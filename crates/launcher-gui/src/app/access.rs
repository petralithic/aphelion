//! What a screen reader is told: the screen's title, its texts and buttons with what they are
//! and which has the focus, the dialog when one is open, and a live line for news (a file
//! added or turned down, a step of the build), which is read out by itself.

use super::{App, Item, Key, Kind, Mark, OvType, Place};
use crate::gfx::Rect;
use accesskit::{
    Action, ActionRequest, Live, Node, NodeId, Role, Toggled, TreeId, TreeInfo, TreeUpdate,
};

const ROOT: NodeId = NodeId(0);
const TITLE: NodeId = NodeId(1);
const NEWS: NodeId = NodeId(2);
const DIALOG: NodeId = NodeId(3);
/// The dialog's buttons, then the screen's items, each with [`App::shown`] above the low bits: a
/// press on its way when the screen changes must not land on what took the button's place.
const BUTTONS: u64 = 10;
const ITEMS: u64 = 100;
const PLACES: u32 = 24;

fn bounds(r: &Rect, scale: f32) -> accesskit::Rect {
    let s = f64::from(scale);
    accesskit::Rect {
        x0: f64::from(r.l) * s,
        y0: f64::from(r.t) * s,
        x1: f64::from(r.r) * s,
        y1: f64::from(r.b) * s,
    }
}

fn item(i: &Item, scale: f32) -> Node {
    let mut n = Node::new(match i.kind {
        Kind::Text => Role::Paragraph,
        Kind::Header => Role::Heading,
        Kind::Bar => Role::ProgressIndicator,
        Kind::Button | Kind::Pill | Kind::Option | Kind::Step => Role::Button,
    });
    // The sun's words can be on two lines.
    let mut label = i.label.replace('\n', " ");
    if i.kind == Kind::Step {
        label += match i.mark {
            Mark::Done => ", done",
            Mark::Wrong => ", something is wrong",
            Mark::Next => ", next",
            Mark::Later => ", not done yet",
        };
    }
    n.set_label(label);
    if i.kind == Kind::Bar {
        n.set_min_numeric_value(0.0);
        n.set_max_numeric_value(100.0);
        n.set_numeric_value(f64::from(i.at * 100.0).round());
    }
    if i.kind == Kind::Option {
        n.set_value(i.sub.clone());
    } else if !i.sub.is_empty() {
        n.set_description(i.sub.clone());
    }
    n.set_bounds(bounds(&i.rc, scale));
    if i.focusable() {
        n.add_action(Action::Focus);
        if i.enabled {
            n.add_action(Action::Click);
        } else {
            n.set_disabled();
        }
    }
    n
}

impl App {
    /// The line read out when it changes.
    fn news(&self) -> String {
        if let Some(w) = &self.working {
            // The step, not the percentage: that would never stop talking.
            let step = w.step.lines().next().unwrap_or_default();
            return format!("{}. {step}", self.ov.title);
        }
        self.added
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The buttons over the screen: a dialog's, or a long job's.
    fn dialog_buttons(&self) -> Vec<String> {
        match self.ov.ty {
            OvType::None | OvType::Capture => Vec::new(),
            OvType::Confirm => vec![self.ov.yes.clone(), self.ov.no.clone()],
            OvType::Message => vec![self.ov.yes.clone()],
            OvType::Progress if self.ov.work => vec!["Stop".into(), "Details".into()],
            OvType::Progress => vec!["Stop".into()],
        }
    }

    /// A number for the screen or dialog that is up.
    fn shown(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};
        let mut h = DefaultHasher::new();
        if self.ov.ty == OvType::None {
            (&self.scr.title, self.scr.items.len()).hash(&mut h);
        } else {
            // A long job's words change as it goes.
            let text = (self.ov.ty != OvType::Progress).then_some(&self.ov.text);
            (&self.ov.title, text, self.dialog_buttons()).hash(&mut h);
        }
        h.finish() << PLACES
    }

    pub fn access_tree(&self) -> TreeUpdate {
        let scale = self.g.scale;
        let shown = self.shown();
        let mut root = Node::new(Role::Window);
        root.set_label("Aphelion");
        let mut title = Node::new(Role::Heading);
        title.set_label(self.scr.title.clone());
        // A label: Windows and Linux read out a live node's name, and only a label's is its value.
        let mut news = Node::new(Role::Label);
        news.set_live(Live::Polite);
        news.set_value(self.news());
        let mut nodes = vec![(TITLE, title), (NEWS, news)];
        let mut children = vec![TITLE, NEWS];
        let focus;
        if self.ov.ty == OvType::None {
            for (n, i) in self.scr.items.iter().enumerate() {
                let id = NodeId(shown | (ITEMS + n as u64));
                nodes.push((id, item(i, scale)));
                children.push(id);
            }
            focus = u64::try_from(self.focus)
                .ok()
                .filter(|f| (*f as usize) < self.scr.items.len())
                .map_or(ROOT, |f| NodeId(shown | (ITEMS + f)));
        } else {
            let mut d = Node::new(Role::AlertDialog);
            d.set_label(self.ov.title.clone());
            d.set_description(self.ov.text.clone());
            d.set_modal();
            let mut buttons = Vec::new();
            for (k, label) in self.dialog_buttons().into_iter().enumerate() {
                let id = NodeId(shown | (BUTTONS + k as u64));
                let mut b = Node::new(Role::Button);
                if self.ov.work && k == 1 {
                    b.set_toggled(Toggled::from(self.details));
                }
                b.set_label(label);
                b.set_bounds(bounds(&self.ov.btn[k], scale));
                b.add_action(Action::Click);
                b.add_action(Action::Focus);
                nodes.push((id, b));
                buttons.push(id);
            }
            focus = buttons.get(self.ov.focus).copied().unwrap_or(DIALOG);
            d.set_children(buttons);
            nodes.push((DIALOG, d));
            children.push(DIALOG);
        }
        root.set_children(children);
        nodes.push((ROOT, root));
        TreeUpdate {
            nodes,
            tree: Some(TreeInfo::new(ROOT)),
            tree_id: TreeId::ROOT,
            focus,
        }
    }

    /// What the screen reader asked for: the focus moved, or a button pressed.
    pub fn access_action(&mut self, r: &ActionRequest) {
        if !matches!(r.action, Action::Click | Action::Focus) {
            return;
        }
        let id = r.target_node.0;
        let shown = self.shown();
        if id >> PLACES != shown >> PLACES {
            return;
        }
        let id = id - shown;
        if self.ov.ty == OvType::None {
            let Some(n) = id.checked_sub(ITEMS).map(|n| n as usize) else {
                return;
            };
            if !self.scr.items.get(n).is_some_and(Item::focusable) {
                return;
            }
            self.focus = n as i32;
            self.follow_focus = self.scr.items[n].place == Place::Flow;
        } else {
            let k = id.wrapping_sub(BUTTONS) as usize;
            if k >= self.dialog_buttons().len() {
                return;
            }
            self.ov.focus = k;
        }
        if r.action == Action::Click {
            self.key(Key::Enter);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Gfx;
    use crate::store::Store;

    fn press(a: &mut App, label: &str) {
        let tree = a.access_tree();
        let (id, _) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .unwrap_or_else(|| panic!("no {label}"));
        a.access_action(&ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: *id,
            data: None,
        });
    }

    /// Set up can be found, opened and followed from what a screen reader is told.
    #[test]
    fn a_screen_reader_can_set_up() {
        let t = std::env::temp_dir().join(format!("aph-access-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let s = Store::new(t.join("Aphelion"), &crate::profile::ACIT);
        let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), vec![s], 0);
        a.go(crate::app::home);
        a.layout();
        press(&mut a, "Set up");
        assert_eq!(a.scr.title, "Set up");
        let tree = a.access_tree();
        let find = |l: &str| tree.nodes.iter().any(|(_, n)| n.label() == Some(l));
        assert!(find("The game, next") && find("The rest of the files, not done yet"));
        assert!(tree.nodes.iter().any(|(id, _)| *id == tree.focus));
        // What was turned down is news, read out by itself.
        a.added = vec!["This is the European disc.".into()];
        let tree = a.access_tree();
        let news = tree.nodes.iter().find(|(id, _)| *id == NEWS).unwrap();
        assert_eq!(news.1.value(), Some("This is the European disc."));
        assert_eq!(news.1.live(), Some(Live::Polite));
        assert_eq!(news.1.role(), Role::Label, "its value is its name");
        // A dialog takes over, and answers.
        a.message("Backed up", "Your saves are safe.");
        let ok = a.access_tree().focus;
        press(&mut a, "OK");
        assert_eq!(a.ov.ty, OvType::None);
        // A second press of it, late, isn't one of the dialog that came next.
        a.message("Something else", "Not read yet.");
        a.access_action(&ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: ok,
            data: None,
        });
        assert_eq!(a.ov.ty, OvType::Message);
        std::fs::remove_dir_all(&t).unwrap();
    }
}
