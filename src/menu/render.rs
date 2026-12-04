//! `Vec<MenuEntry>` → `gtk4::gio::Menu` model + scoped `gtk4::gio::SimpleActionGroup` (§D7).
//!
//! `GtkModelButton` is not bound in gtk4-rs, so menus are built the way GTK wants them:
//! a menu *model* plus an action group, and the surface (`PopoverMenu` or the
//! free-window fallback) is somebody else's problem. GIO needs no display, so this file
//! is unit-testable with `cargo test` and nothing else.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::gio::prelude::*;
use gtk4::glib::variant::ToVariant;

use crate::menu::{MenuEntry, MenuKind};

/// The name an action group is inserted under (`win.<name>.…` on the widget).
pub const GROUP: &str = "desk";
/// The single stateful action the size radio rows share: the item whose target equals
/// the action's state is the one GTK marks.
pub const RADIO_ACTION: &str = "radio";

/// Activate the action a row names, splitting what GTK would have split for us.
///
/// A row's action is `desk.radio::2`: a scope, a name, and — after `::` — the *detail*, which
/// is how a radio group says which of its rows was picked. A `Gio.Menu` handed to a
/// `MenuButton` parses that detail into the action's parameter. A surface that draws its own
/// rows does not get that for free, and passing the whole string to `activate_action` looks up
/// an action called `radio::2`, finds none, and does the most misleading thing available:
/// nothing at all, silently. Every icon-size row in the menu was dead this way while the same
/// rows worked from the command line.
pub fn activate<G: gtk4::glib::object::IsA<gtk4::gio::ActionGroup>>(actions: &G, scoped: &str) {
    let bare = scoped.split_once('.').map(|(_, n)| n).unwrap_or(scoped);
    match bare.split_once("::") {
        Some((name, detail)) => actions.activate_action(name, Some(&detail.to_variant())),
        None => actions.activate_action(bare, None),
    }
}

/// One row of a surface that draws the menu itself. `render` produces this alongside the
/// `gio::Menu`: GLib keeps section contents behind a link it refuses to hand back
/// (`g_menu_model_get_item_link` answers `append_submenu` and answers NULL for a section),
/// so a surface that is not `GtkPopoverMenu` cannot walk the model. This tree is that walk,
/// done once, while the structure is still ours.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Separator,
    Heading(String),
    Item {
        label: String,
        icon: Option<String>,
        checked: bool,
        /// What to activate, in `desk.a12` form.
        action: String,
    },
    Submenu {
        label: String,
        icon: Option<String>,
        rows: Vec<Row>,
    },
}

impl Row {
    /// Draw order for a surface that cannot nest: a submenu becomes its label as a
    /// heading, then its own rows.
    pub fn flatten(&self, out: &mut Vec<Row>) {
        match self {
            Row::Submenu { label, rows, .. } => {
                out.push(Row::Heading(label.clone()));
                for r in rows {
                    r.flatten(out);
                }
            }
            other => out.push(other.clone()),
        }
    }
}

/// Is there anything in these rows a person could actually act on? Separators and headings
/// are decoration, and a submenu counts only if it holds something of its own.
fn drawable(rows: &[Row]) -> bool {
    rows.iter().any(|r| match r {
        Row::Separator | Row::Heading(_) => false,
        Row::Submenu { rows, .. } => drawable(rows),
        Row::Item { .. } => true,
    })
}

/// A rendered menu: the model to show, the actions to activate, and the entries behind
/// them so the dispatcher can recover what the user picked.
pub struct Rendered {
    pub menu: gtk4::gio::Menu,
    pub actions: gtk4::gio::SimpleActionGroup,
    rows: Vec<Row>,
    entries: Rc<RefCell<Vec<MenuEntry>>>,
    /// action name (`"desk.a12"`) → index into `entries`.
    by_action: HashMap<String, usize>,
}

impl Rendered {
    pub fn len(&self) -> usize {
        self.entries.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }

    /// The entry behind an activated action name. Accepts `"a3"`, `"desk.a3"`,
    /// `"radio::1"` and `"desk.radio::1"`, because that is the spread of spellings a
    /// GTK surface can hand back.
    pub fn entry_of(&self, action_name: &str) -> Option<MenuEntry> {
        [action_name.to_string(), format!("{GROUP}.{action_name}")]
            .iter()
            .find_map(|key| self.by_action.get(key))
            .and_then(|index| self.entries.borrow().get(*index).cloned())
    }

    /// The `"desk.…"` string a widget would use to activate this entry.
    pub fn detailed_action(&self, action_name: &str) -> Option<String> {
        self.by_action
            .keys()
            .find(|k| {
                k.ends_with(&format!(".{GROUP}/{action_name}")[1..])
                    || k.ends_with(&format!(".{action_name}")[1..])
            })
            .cloned()
    }
}

/// Build the model and wire every leaf to `on_invoke`, which runs on whichever thread
/// activates the action — the UI thread for a real menu.
pub fn render<F>(entries: &[MenuEntry], on_invoke: F) -> Rendered
where
    F: Fn(MenuEntry) + 'static,
{
    let menu = gtk4::gio::Menu::new();
    let actions = gtk4::gio::SimpleActionGroup::new();
    let flat: Vec<MenuEntry> = Vec::new();
    let flat = Rc::new(RefCell::new(flat));
    // Shared so every action callback can hold one: GTK keeps the closure alive past
    // this call, and it must not borrow anything from here.
    let on_invoke = Rc::new(on_invoke);
    let mut by_action: HashMap<String, usize> = HashMap::new();
    let rows = render_level(entries, &menu, &actions, &flat, &mut by_action, &on_invoke);
    Rendered {
        menu,
        actions,
        rows,
        entries: flat,
        by_action,
    }
}

impl Rendered {
    /// The row tree a surface that draws its own rows should draw.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Every row, in draw order, with nested submenus inlined at `depth`.
    pub fn flattened(&self) -> Vec<Row> {
        let mut out = Vec::new();
        for row in &self.rows {
            row.flatten(&mut out);
        }
        out
    }
}

fn render_level<F>(
    entries: &[MenuEntry],
    menu: &gtk4::gio::Menu,
    actions: &gtk4::gio::SimpleActionGroup,
    flat: &Rc<RefCell<Vec<MenuEntry>>>,
    by_action: &mut HashMap<String, usize>,
    on_invoke: &Rc<F>,
) -> Vec<Row>
where
    F: Fn(MenuEntry) + 'static,
{
    let mut rows: Vec<Row> = Vec::new();
    // Separators in a GMenu model are the seams between sections, so a run of entries
    // becomes one section and each separator closes it.
    let mut section = gtk4::gio::Menu::new();
    let mut have_items = false;
    // A row with a mark is not automatically a radio row: a tick that stands on its own ("Show
    // Hidden Files") must not join the size group, or it takes the group's mark with it and the
    // size the person is looking at goes unmarked. Only the size rows share the one action.
    let is_radio = |e: &MenuEntry| e.mark() == crate::menu::Mark::Radio && e.checked.is_some();
    // The radio group needs the checked index before its first row, so look it up once.
    let checked_index = entries
        .iter()
        .position(|e| is_radio(e) && e.checked == Some(true));
    let mut radio_added = false;
    let flush = |menu: &gtk4::gio::Menu, section: &mut gtk4::gio::Menu, had: &mut bool| {
        if *had {
            menu.append_section(None, section);
            *section = gtk4::gio::Menu::new();
            *had = false;
        }
    };

    for entry in entries {
        if entry.is_separator() {
            flush(menu, &mut section, &mut have_items);
            rows.push(Row::Separator);
            continue;
        }
        match &entry.kind {
            // Handled above, by `is_separator`; named so the match stays exhaustive.
            MenuKind::Separator => {}
            MenuKind::Header => {
                flush(menu, &mut section, &mut have_items);
                // A section with a label and no items is what GTK draws as a heading.
                menu.append_section(Some(&entry.label), &gtk4::gio::Menu::new());
                rows.push(Row::Heading(entry.label.clone()));
            }
            MenuKind::Submenu(children) => {
                let sub = gtk4::gio::Menu::new();
                let children_rows =
                    render_level(children, &sub, actions, flat, by_action, on_invoke);
                // A submenu with nothing in it is a row that opens an empty page, and a
                // dynamic source answers empty more often than a config author expects:
                // `bookmarks` with no compositor attached, `desktop_subdirs` on a bare
                // desktop, a category list where every entry was filtered out. The honest
                // menu does not offer the row at all — a `›` that leads nowhere reads as a
                // broken menu rather than as an empty list.
                if !drawable(&children_rows) {
                    tracing::debug!(row = %entry.label, "submenu is empty, not shown");
                    continue;
                }
                rows.push(Row::Submenu {
                    label: entry.label.clone(),
                    icon: entry.icon.clone(),
                    rows: children_rows,
                });
                let item = gtk4::gio::MenuItem::new(Some(&entry.label), None);
                item.set_submenu(Some(&sub));
                if let Some(icon) = entry.icon.as_deref() {
                    // `ThemedIcon` rather than a parsed icon: nothing is looked up here,
                    // the surface resolves the name when it paints.
                    item.set_icon(&gtk4::gio::ThemedIcon::new(icon));
                }
                section.append_item(&item);
                have_items = true;
            }
            MenuKind::Leaf(action) => {
                let index = {
                    let mut list = flat.borrow_mut();
                    list.push(entry.clone());
                    list.len() - 1
                };
                let _ = action; // the payload travels with the entry, not the action name
                let item;
                let action_name;
                if is_radio(entry) {
                    // Radio rows: ONE stateful action for the group, each item naming its
                    // own target. The item whose target equals the action's state is the
                    // one the theme draws a mark against.
                    if !radio_added {
                        let state = checked_index
                            .map(|i| i.to_string())
                            .unwrap_or_default()
                            .to_variant();
                        let act = gtk4::gio::SimpleAction::new_stateful(
                            RADIO_ACTION,
                            Some(gtk4::glib::VariantTy::STRING),
                            &state,
                        );
                        let flat2 = Rc::clone(flat);
                        let on_invoke = Rc::clone(on_invoke);
                        act.connect_activate(move |_, param| {
                            let Some(text) = param.and_then(|v| v.str().map(|s| s.to_string()))
                            else {
                                return;
                            };
                            if let Ok(i) = text.parse::<usize>() {
                                if let Some(entry) = flat2.borrow().get(i).cloned() {
                                    on_invoke(entry);
                                }
                            }
                        });
                        actions.add_action(&act);
                        radio_added = true;
                    }
                    by_action.insert(format!("{GROUP}.{RADIO_ACTION}::{index}"), index);
                    action_name = format!("{RADIO_ACTION}::{index}");
                    item = gtk4::gio::MenuItem::new(
                        Some(&entry.label),
                        Some(&format!("{RADIO_ACTION}::{index}")),
                    );
                } else {
                    let action_id = format!("a{index}");
                    let act = gtk4::gio::SimpleAction::new(&action_id, None);
                    let flat2 = Rc::clone(flat);
                    let on_invoke = Rc::clone(on_invoke);
                    act.connect_activate(move |_, _| {
                        if let Some(entry) = flat2.borrow().get(index).cloned() {
                            on_invoke(entry);
                        }
                    });
                    actions.add_action(&act);
                    by_action.insert(format!("{GROUP}.{action_id}"), index);
                    action_name = action_id.clone();
                    item = gtk4::gio::MenuItem::new(Some(&entry.label), Some(&action_id));
                }
                if let Some(icon) = entry.icon.as_deref() {
                    // `ThemedIcon` rather than a parsed icon: nothing is looked up here,
                    // the surface resolves the name when it paints.
                    item.set_icon(&gtk4::gio::ThemedIcon::new(icon));
                }
                section.append_item(&item);
                have_items = true;
                rows.push(Row::Item {
                    label: entry.label.clone(),
                    icon: entry.icon.clone(),
                    checked: entry.checked.unwrap_or(false),
                    action: format!("{GROUP}.{action_name}"),
                });
            }
        }
    }
    flush(menu, &mut section, &mut have_items);
    rows
}

/// A themed name, or a file icon when the config pointed at a path.
pub fn icon_for(name: &str) -> gtk4::gio::Icon {
    if name.contains('/') || name.ends_with(".svg") || name.ends_with(".png") {
        gtk4::gio::FileIcon::new(&gtk4::gio::File::for_path(name)).into()
    } else {
        gtk4::gio::ThemedIcon::new(name).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::builtin::Builtin;
    use crate::menu::{exec::CommandSpec, ActionKind};

    /// A row of the size group: the mark only travels on rows whose action *is* one of the size
    /// presets, because anything else with a mark is a different kind of state.
    fn size_leaf(label: &str, which: Builtin) -> MenuEntry {
        MenuEntry {
            path: "test".into(),
            label: label.into(),
            icon: None,
            kind: MenuKind::Leaf(ActionKind::Builtin(which)),
            checked: Some(false),
        }
    }

    fn leaf(label: &str) -> MenuEntry {
        MenuEntry {
            path: "test".into(),
            label: label.into(),
            icon: Some("view-refresh".into()),
            kind: MenuKind::Leaf(ActionKind::Command(CommandSpec {
                exec: Some("true".into()),
                ..Default::default()
            })),
            checked: None,
        }
    }

    fn separator() -> MenuEntry {
        MenuEntry {
            path: "test".into(),
            label: String::new(),
            icon: None,
            kind: MenuKind::Separator,
            checked: None,
        }
    }

    /// What the menu surface does when a row is clicked: take the row's action name, strip
    /// the group prefix, activate the bare name on the group. If this ever stops holding,
    /// every row in the desktop menu goes quiet — and a silent menu row is the hardest
    /// thing in this program to notice, because nothing is printed and nothing moves.
    #[test]
    fn clicking_a_row_reaches_the_entry_it_was_built_from() {
        let tree = vec![
            leaf("one"),
            MenuEntry {
                path: "test".into(),
                label: "sizes".into(),
                icon: None,
                kind: MenuKind::Submenu(vec![leaf("small"), leaf("large")]),
                checked: None,
            },
        ];
        let hits: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let rendered = {
            let hits = hits.clone();
            render(&tree, move |entry| {
                hits.borrow_mut().push(entry.label.clone())
            })
        };

        let actions: Vec<String> = rendered
            .flattened()
            .iter()
            .filter_map(|row| match row {
                Row::Item { action, .. } => Some(action.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            actions.len(),
            3,
            "a flattened submenu still offers its own rows to click"
        );

        for action in &actions {
            let bare = action
                .split_once('.')
                .map(|(_, name)| name)
                .unwrap_or(action);
            rendered.actions.activate_action(bare, None);
        }
        assert_eq!(
            *hits.borrow(),
            vec!["one", "small", "large"],
            "every row activated, the ones that came out of a submenu included"
        );
    }

    #[test]
    fn leaves_become_items_and_separators_become_section_seams() {
        let entries = vec![leaf("One"), separator(), leaf("Two")];
        let rendered = render(&entries, |_| {});
        assert_eq!(rendered.len(), 2, "both leaves kept their entries");
        let model = rendered.menu.upcast_ref::<gtk4::gio::MenuModel>();
        assert_eq!(model.n_items(), 2, "the separator became a section seam");
        // The row tree is what a surface that draws its own rows sees; the model's
        // sections are opaque from the outside, which is exactly why the tree exists.
        let labels: Vec<String> = rendered
            .rows()
            .iter()
            .map(|r| match r {
                Row::Item { label, .. } => label.clone(),
                Row::Separator => "|".to_string(),
                Row::Heading(t) => t.clone(),
                Row::Submenu { label, .. } => format!(">{label}"),
            })
            .collect();
        assert_eq!(
            labels,
            vec!["One".to_string(), "|".to_string(), "Two".to_string()]
        );
        assert!(rendered
            .flattened()
            .iter()
            .any(|r| matches!(r, Row::Item { label, .. } if label == "Two")));
    }

    #[test]
    fn activating_an_action_hands_back_the_entry_that_owned_it() {
        let entries = vec![leaf("One"), leaf("Two")];
        let hit = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&hit);
        let rendered = render(&entries, move |e| sink.borrow_mut().push(e.label.clone()));
        // Names are handed out per flat index; the second entry is the one we trigger.
        let name = rendered
            .by_action
            .keys()
            .find(|k| k.ends_with('1'))
            .cloned()
            .expect("an action for entry 1");
        let plain = name.strip_prefix("desk.").unwrap();
        let action = rendered
            .actions
            .lookup_action(plain)
            .expect("the action is registered");
        action.activate(None);
        assert_eq!(*hit.borrow(), vec!["Two".to_string()]);
        assert_eq!(
            rendered.entry_of(plain).map(|e| e.label),
            Some("Two".to_string())
        );
    }

    #[test]
    fn a_radio_row_activates_with_the_detail_it_was_given() {
        // The surface activates `desk.radio::1`. The shared radio action wants `1` as its
        // *parameter*, and looking up an action named `radio::2` finds nothing — silently,
        // which is why every icon-size row in the menu did nothing while the same row worked
        // from the command line. A test that only inspects the action's state cannot see
        // this, so this one goes through the same call the click handler makes.
        let hits: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let small = size_leaf("Small", Builtin::IconSizeSm);
        let mut large = size_leaf("Large", Builtin::IconSizeLg);
        large.checked = Some(true);
        let names = Rc::clone(&hits);
        let rendered = render(&[small, large], move |e| {
            names.borrow_mut().push(e.label.clone());
        });
        let first = rendered
            .by_action
            .keys()
            .find(|k| k.ends_with(&format!("{RADIO_ACTION}::0")))
            .cloned()
            .expect("the first radio row names its own detail");
        let second = rendered
            .by_action
            .keys()
            .find(|k| k.ends_with(&format!("{RADIO_ACTION}::1")))
            .cloned()
            .expect("the second radio row names its own detail");

        activate(&rendered.actions, &first);
        assert_eq!(*hits.borrow(), vec!["Small".to_string()], "{first}");
        activate(&rendered.actions, &second);
        assert_eq!(hits.borrow()[1], "Large", "{second}");
    }

    #[test]
    fn checked_rows_share_one_stateful_action_marked_at_the_checked_index() {
        let a = size_leaf("Small", Builtin::IconSizeSm);
        let mut b = size_leaf("Large", Builtin::IconSizeLg);
        b.checked = Some(true);
        let rendered = render(&[a, b], |_| {});
        let action = rendered
            .actions
            .lookup_action(RADIO_ACTION)
            .expect("one action for the whole radio group");
        let state = action.state();
        assert_eq!(
            state.as_ref().and_then(|v| v.str()).map(|s| s.to_string()),
            Some("1".into())
        );
        assert!(
            rendered
                .by_action
                .keys()
                .filter(|k| k.contains(RADIO_ACTION))
                .count()
                >= 2,
            "both rows point at the shared action"
        );
    }

    #[test]
    fn activating_a_radio_row_reports_the_row_that_was_clicked() {
        let a = size_leaf("Small", Builtin::IconSizeSm);
        let mut b = size_leaf("Large", Builtin::IconSizeLg);
        b.checked = Some(true);
        let hit = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&hit);
        let rendered = render(&[a, b], move |e| sink.borrow_mut().push(e.label.clone()));
        let action = rendered.actions.lookup_action(RADIO_ACTION).unwrap();
        action.activate(Some(&"0".to_variant()));
        assert_eq!(*hit.borrow(), vec!["Small".to_string()]);
    }

    #[test]
    fn submenus_nest_and_headers_become_labelled_sections() {
        let child = leaf("Child");
        let submenu = MenuEntry {
            path: "sub".into(),
            label: "Parent".into(),
            icon: None,
            kind: MenuKind::Submenu(vec![child]),
            checked: None,
        };
        let header = MenuEntry {
            path: "head".into(),
            label: "Section".into(),
            icon: None,
            kind: MenuKind::Header,
            checked: None,
        };
        let rendered = render(&[header, submenu], |_| {});
        assert_eq!(rendered.len(), 1, "a header carries no action");
        let rows = rendered.rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], Row::Heading("Section".into()));
        match &rows[1] {
            Row::Submenu { label, rows, .. } => {
                assert_eq!(label, "Parent");
                assert!(
                    matches!(&rows[0], Row::Item { label, .. } if label == "Child"),
                    "the child reached the row tree: {rows:?}"
                );
            }
            other => panic!("expected a submenu row, got {other:?}"),
        }
        // The flat form names the submenu, because a window that cannot nest needs the
        // heading the popover would have shown.
        let flat: Vec<String> = rendered
            .flattened()
            .iter()
            .map(|r| match r {
                Row::Item { label, .. } => label.clone(),
                Row::Heading(t) => t.clone(),
                Row::Separator => "|".into(),
                Row::Submenu { label, .. } => format!(">{label}"),
            })
            .collect();
        assert_eq!(
            flat,
            vec![
                "Section".to_string(),
                "Parent".to_string(),
                "Child".to_string()
            ]
        );
        // GLib does answer for a real submenu link, and for a header's own label.
        let model = rendered.menu.upcast_ref::<gtk4::gio::MenuModel>();
        assert_eq!(
            model.n_items(),
            2,
            "the heading is one section, the submenu another"
        );
        let heading = model
            .item_attribute_value(0, "label", None)
            .and_then(|v| v.str().map(String::from));
        assert_eq!(heading.as_deref(), Some("Section"));
    }

    #[test]
    fn an_icon_name_and_an_icon_path_take_different_gicon_shapes() {
        let themed = icon_for("view-refresh");
        assert!(themed.downcast_ref::<gtk4::gio::ThemedIcon>().is_some());
        let file = icon_for("/home/me/icon.svg");
        assert!(file.downcast_ref::<gtk4::gio::FileIcon>().is_some());
    }
}
