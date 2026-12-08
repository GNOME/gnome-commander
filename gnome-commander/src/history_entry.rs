// SPDX-FileCopyrightText: 2025 Andrey Kutejko <andy128k@gmail.com>
// SPDX-FileCopyrightText: 2026 Wladimir Palant https://palant.info/
//
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::options::types::StrvOption;
use gtk::{gdk, glib, prelude::*, subclass::prelude::*};

mod imp {
    use super::*;
    use std::cell::{Cell, RefCell};

    pub struct HistoryEntry {
        pub selection: gtk::SingleSelection,
        pub popover: gtk::Popover,
        pub history: gtk::StringList,
        pub max_history_size: Cell<usize>,
        pub option: RefCell<Option<StrvOption>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HistoryEntry {
        const NAME: &'static str = "GnomeCmdHistoryEntry";
        type Type = super::HistoryEntry;
        type ParentType = gtk::Entry;

        fn new() -> Self {
            let history = gtk::StringList::default();
            Self {
                selection: gtk::SingleSelection::new(Some(history.clone())),
                popover: gtk::Popover::builder()
                    .position(gtk::PositionType::Bottom)
                    .has_arrow(false)
                    .build(),
                history,
                max_history_size: Cell::new(16),
                option: Default::default(),
            }
        }
    }

    impl ObjectImpl for HistoryEntry {
        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();
            obj.set_width_request(60);
            obj.set_secondary_icon_name(Some("go-down"));
            obj.connect_icon_press(|obj, icon_pos| {
                if icon_pos == gtk::EntryIconPosition::Secondary {
                    obj.show_history();
                }
            });

            let list =
                gtk::ListView::new(Some(self.selection.clone()), Some(history_item_factory()));
            list.connect_activate(glib::clone!(
                #[weak]
                obj,
                move |_, position| {
                    if let Some(str) = obj.imp().history.string(position) {
                        obj.set_text(&str);
                        obj.imp().popover.popdown();
                        obj.grab_focus();
                    }
                }
            ));
            self.popover.set_child(Some(&list));
            self.popover.set_parent(&*obj);

            let key_controller = gtk::EventControllerKey::new();
            key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
            key_controller.connect_key_pressed(glib::clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, state| imp.on_key_pressed(key, state)
            ));
            obj.add_controller(key_controller);
        }

        fn dispose(&self) {
            self.popover.unparent();
        }
    }

    impl WidgetImpl for HistoryEntry {}
    impl EntryImpl for HistoryEntry {}

    impl HistoryEntry {
        fn on_key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
            match (state, key) {
                (gdk::ModifierType::CONTROL_MASK, gdk::Key::Down) => {
                    self.obj().show_history();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        }

        pub fn truncate(&self) {
            let max_history_size = self.max_history_size.get() as u32;
            let len = self.history.n_items();
            if len > max_history_size {
                self.history
                    .splice(max_history_size, len - max_history_size, &[]);
            }
        }
    }

    fn history_item_factory() -> gtk::ListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, obj| {
            if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() {
                list_item.set_child(Some(
                    &gtk::Label::builder()
                        .hexpand(true)
                        .xalign(0.0)
                        .ellipsize(gtk::pango::EllipsizeMode::Middle)
                        .build(),
                ));
            }
        });
        factory.connect_bind(|_, obj| {
            if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>()
                && let Some(label) = list_item.child().and_downcast::<gtk::Label>()
            {
                if let Some(item) = list_item.item().and_downcast::<gtk::StringObject>() {
                    label.set_label(&item.string());
                } else {
                    label.set_label("");
                }
            }
        });
        factory.upcast()
    }
}

glib::wrapper! {
    pub struct HistoryEntry(ObjectSubclass<imp::HistoryEntry>)
        @extends gtk::Entry, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::CellEditable, gtk::Editable;
}

impl Default for HistoryEntry {
    fn default() -> Self {
        glib::Object::builder().build()
    }
}

impl HistoryEntry {
    pub fn sync_with(&self, option: &StrvOption) {
        self.imp().option.borrow_mut().replace(option.clone());
        self.set_history(&option.get());
    }

    pub fn add_to_history(&self, value: &str) {
        let history = &self.imp().history;
        for i in (0..history.n_items()).rev() {
            if history.string(i).as_deref() == Some(value) {
                history.remove(i);
            }
        }
        history.splice(0, 0, &[value]);
        self.imp().truncate();

        if let Some(option) = self.imp().option.borrow().as_ref()
            && let Err(error) = option.set(self.history())
        {
            eprintln!("Error saving history to options: {error}");
        }
    }

    pub fn history(&self) -> Vec<String> {
        let history = &self.imp().history;
        (0..history.n_items())
            .filter_map(|i| history.string(i))
            .map(|s| s.to_string())
            .collect()
    }

    pub fn set_history(&self, items: &[String]) {
        let items = items
            .iter()
            .take(self.imp().max_history_size.get())
            .map(|s| s.as_str())
            .collect::<Vec<_>>();
        let len = self.imp().history.n_items();
        self.imp().history.splice(0, len, &items);
    }

    pub fn set_max_history_size(&self, max_history_size: usize) {
        self.imp().max_history_size.set(max_history_size);
        self.imp().truncate();
    }

    pub fn show_history(&self) {
        self.imp().popover.set_width_request(self.width());
        self.imp().popover.popup();
        self.imp().selection.select_item(0, true);
    }

    pub fn set_popover_position(&self, position: gtk::PositionType) {
        self.imp().popover.set_position(position);
    }
}
