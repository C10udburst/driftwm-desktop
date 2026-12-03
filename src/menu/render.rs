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

use crate::menu::{MenuEntry, MenuKind};

/// The name an action group is inserted under (`win.<name>.…` on the widget).
pub const GROUP: &str = "desk";
/// The single stateful action the size radio rows share: the item whose target equals
/// the action's state is the one GTK marks.
pub const RADIO_ACTION: &str = "radio";

/// A rendered menu: the model to show, the actions to activate, and the entries behind
/// them so the dispatcher can recover what the user picked.
pub struct Rendered {
    pub menu: gtk4::gio::Menu,
    pub actions: gtk4::gio::SimpleActionGroup,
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
            .find(|k| k.ends_with(&format!(".{GROUP}/{action_name}")[1..])
                || k.ends_with(&format!(".{action_name}")[1..]))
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
    render_level(entries, &menu, &actions, &flat, &mut by_action, &on_invoke);
    Rendered {
        menu,
        actions,
        entries: flat,
        by_action,
    }
}

fn render_level<F>(
    entries: &[MenuEntry],
    menu: &gtk4::gio::Menu,
    actions: &gtk4::gio::SimpleActionGroup,
    flat: &Rc<RefCell<Vec<MenuEntry>>>,
    by_action: &mut HashMap<String, usize>,
    on_invoke: &Rc<F>,
) where
    F: Fn(MenuEntry) + 'static,
{
    // Separators in a GMenu model are the seams between sections, so a run of entries
    // becomes one section and each separator closes it.
    let mut section = gtk4::gio::Menu::new();
    let mut have_items = false;
    // The radio group needs the checked index before its first row, so look it up once.
    let checked_index = entries.iter().position(|e| e.checked == Some(true));
    let mut radio_added = false;
    let mut flush = |menu: &gtk4::gio::Menu, section: &mut gtk4::gio::Menu, had: &mut bool| {
        if *had {
            menu.append_section(None, section);
            *section = gtk4::gio::Menu::new();
            *had = false;
        }
    };

    for entry in entries {
        if entry.is_separator() {
            flush(menu, &mut section, &mut have_items);
            continue;
        }
        match &entry.kind {
            // Handled above, by `is_separator`; named so the match stays exhaustive.
            MenuKind::Separator => {}
            MenuKind::Header => {
                flush(menu, &mut section, &mut have_items);
                // A section with a label and no items is what GTK draws as a heading.
                menu.append_section(Some(&entry.label), &gtk4::gio::Menu::new());
            }
            MenuKind::Submenu(children) => {
                let sub = gtk4::gio::Menu::new();
                render_level(children, &sub, actions, flat, by_action, on_invoke);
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
                let item = if entry.checked.is_some() {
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
                            else { return };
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
                    gtk4::gio::MenuItem::new(
                        Some(&entry.label),
                        Some(&format!("{RADIO_ACTION}::{index}")),
                    )
                } else {
                    let action_id = format!("a{index}");
                    let act = gtk4::gio::SimpleAction::new(&action_id, None);
                    act.set_enabled(entry.enabled);
                    let flat2 = Rc::clone(flat);
                    let on_invoke = Rc::clone(on_invoke);
                    act.connect_activate(move |_, _| {
                        if let Some(entry) = flat2.borrow().get(index).cloned() {
                            on_invoke(entry);
                        }
                    });
                    actions.add_action(&act);
                    by_action.insert(format!("{GROUP}.{action_id}"), index);
                    gtk4::gio::MenuItem::new(Some(&entry.label), Some(&action_id))
                };
                if let Some(icon) = entry.icon.as_deref() {
                    // `ThemedIcon` rather than a parsed icon: nothing is looked up here,
                    // the surface resolves the name when it paints.
                    item.set_icon(&gtk4::gio::ThemedIcon::new(icon));
                }
                section.append_item(&item);
                have_items = true;
            }
        }
    }
    flush(menu, &mut section, &mut have_items);
}

/// A themed name, or a file icon when the config pointed at a path.
fn icon_for(name: &str) -> gtk4::gio::Icon {
    if name.contains('/') || name.ends_with(".svg") || name.ends_with(".png") {
        gtk4::gio::FileIcon::new(&gtk4::gio::File::for_path(name)).into()
    } else {
        gtk4::gio::ThemedIcon::new(name).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::gio::prelude::*;
    use crate::menu::{exec::CommandSpec, ActionKind};

    fn leaf(label: &str, enabled: bool) -> MenuEntry {
        MenuEntry {
            path: "test".into(),
            label: label.into(),
            icon: Some("view-refresh".into()),
            kind: MenuKind::Leaf(ActionKind::Command(CommandSpec {
                exec: Some("true".into()),
                ..Default::default()
            })),
            enabled,
            checked: None,
        }
    }

    fn separator() -> MenuEntry {
        MenuEntry {
            path: "test".into(),
            label: String::new(),
            icon: None,
            kind: MenuKind::Separator,
            enabled: true,
            checked: None,
        }
    }

    #[test]
    fn leaves_become_items_and_separators_become_section_seams() {
        let entries = vec![leaf("One", true), separator(), leaf("Two", false)];
        let rendered = render(&entries, |_| {});
        assert_eq!(rendered.len(), 2);
        let model = rendered.menu.upcast_ref::<gtk4::gio::MenuModel>();
        assert_eq!(model.n_items(), 2, "two sections");
        let first: Vec<String> = (0..model.n_items())
            .filter_map(|i| model.item_link(i, "submenu"))
            .flat_map(|sub| {
                (0..sub.n_items()).filter_map(move |j| {
                    sub.item_attribute_value(j, "label", None)
                        .and_then(|v| v.str().map(|s| s.to_string()))
                })
            })
            .collect();
        assert_eq!(first, vec!["One".to_string(), "Two".to_string()]);
    }

    #[test]
    fn activating_an_action_hands_back_the_entry_that_owned_it() {
        let entries = vec![leaf("One", true), leaf("Two", true)];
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
        assert_eq!(rendered.entry_of(plain).map(|e| e.label), Some("Two".to_string()));
    }

    #[test]
    fn a_disabled_entry_is_registered_but_not_enabled() {
        let rendered = render(&[leaf("Greyed", false)], |_| {});
        let name = rendered.by_action.keys().next().unwrap().strip_prefix("desk.").unwrap();
        let action = rendered.actions.lookup_action(name).unwrap();
        assert!(!action.is_enabled(), "greyed out, not hidden (§9.2)");
    }

    #[test]
    fn checked_rows_share_one_stateful_action_marked_at_the_checked_index() {
        let mut a = leaf("Small", true);
        a.checked = Some(false);
        let mut b = leaf("Large", true);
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
        let mut a = leaf("Small", true);
        a.checked = Some(false);
        let mut b = leaf("Large", true);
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
        let child = leaf("Child", true);
        let submenu = MenuEntry {
            path: "sub".into(),
            label: "Parent".into(),
            icon: None,
            kind: MenuKind::Submenu(vec![child]),
            enabled: true,
            checked: None,
        };
        let header = MenuEntry {
            path: "head".into(),
            label: "Section".into(),
            icon: None,
            kind: MenuKind::Header,
            enabled: true,
            checked: None,
        };
        let rendered = render(&[header, submenu], |_| {});
        assert_eq!(rendered.len(), 1, "a header carries no action");
        let mut saw_submenu = false;
        let model = rendered.menu.upcast_ref::<gtk4::gio::MenuModel>();
        for i in 0..model.n_items() {
            if let Some(sub) = model.item_link(i, "submenu") {
                if sub
                    .item_attribute_value(0, "label", None)
                    .and_then(|v| v.str().map(|s| s.to_string()))
                    .as_deref()
                    == Some("Child")
                {
                    saw_submenu = true;
                }
            }
        }
        assert!(saw_submenu, "the child menu reached the model");
    }

    #[test]
    fn an_icon_name_and_an_icon_path_take_different_gicon_shapes() {
        let themed = icon_for("view-refresh");
        assert!(themed.downcast_ref::<gtk4::gio::ThemedIcon>().is_some());
        let file = icon_for("/home/me/icon.svg");
        assert!(file.downcast_ref::<gtk4::gio::FileIcon>().is_some());
    }
}
