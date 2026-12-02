use super::components::editor::{action, cancel, navigation_dialog, page, require_name};
use crate::{
    Submit,
    i18n::{n_, tr, trf},
    icons::Icons,
};
use adw::prelude::*;
use openwave_core::{model::*, routing::normalize_identity};
use openwave_runtime::controller::AppCommand;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};

const SOURCE_ICONS: &[(&str, &str)] = &[
    ("applications-multimedia-symbolic", n_("Generic")),
    ("applications-games-symbolic", n_("Games")),
    ("input-gaming-symbolic", n_("Controller")),
    ("audio-x-generic-symbolic", n_("Music")),
    ("multimedia-player-symbolic", n_("Player")),
    ("user-available-symbolic", n_("Voice")),
    ("system-users-symbolic", n_("Chat")),
    ("web-browser-symbolic", n_("Browser")),
    ("video-display-symbolic", n_("Video")),
    ("preferences-desktop-multimedia-symbolic", n_("Media")),
    ("audio-headphones-symbolic", n_("Headphones")),
    ("microphone-sensitivity-high-symbolic", n_("Mic")),
];
const MIX_ICONS: &[(&str, &str)] = &[
    ("audio-headphones-symbolic", n_("Headphones")),
    ("audio-speakers-symbolic", n_("Speakers")),
    ("system-users-symbolic", n_("Chat")),
    ("media-record-symbolic", n_("Record")),
    ("camera-video-symbolic", n_("Stream")),
    ("applications-games-symbolic", n_("Games")),
    ("audio-x-generic-symbolic", n_("Music")),
    ("microphone-sensitivity-high-symbolic", n_("Mic")),
    ("audio-card-symbolic", n_("Audio")),
    ("applications-multimedia-symbolic", n_("Media")),
    ("network-transmit-symbolic", n_("Send")),
    ("multimedia-player-symbolic", n_("Player")),
];

fn hint(text: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .xalign(0.0)
        .build();
    label.add_css_class("dim-label");
    label.add_css_class("caption");
    label
}
fn entry(body: &gtk::Box, title: &str, field: &str, value: &str) -> adw::EntryRow {
    let group = adw::PreferencesGroup::builder().title(title).build();
    let row = adw::EntryRow::builder().title(field).text(value).build();
    group.add(&row);
    body.append(&group);
    row
}
fn icon_picker(
    body: &gtk::Box,
    icons: &Icons,
    current: &str,
    choices: &[(&str, &'static str)],
) -> Rc<RefCell<String>> {
    let selected = Rc::new(RefCell::new(current.to_owned()));
    let group = adw::PreferencesGroup::builder().title(tr("Icon")).build();
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .max_children_per_line(6)
        .min_children_per_line(4)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(true)
        .build();
    flow.add_css_class("openwave-icon-picker");
    let mut names: Vec<String> = choices.iter().map(|(name, _)| (*name).into()).collect();
    if !names.iter().any(|name| name == current) {
        names.push(current.into());
    }
    for (index, name) in names.iter().enumerate() {
        let child = gtk::FlowBoxChild::new();
        child.set_child(Some(&icons.image(name, 28)));
        child.set_tooltip_text(Some(
            choices
                .get(index)
                .map(|(_, tip)| tr(tip))
                .unwrap_or(tr("Current")),
        ));
        flow.insert(&child, -1);
        if name == current {
            flow.select_child(&child);
        }
    }
    let state = selected.clone();
    flow.connect_selected_children_changed(move |flow| {
        if let Some(child) = flow.selected_children().first() {
            if let Some(name) = names.get(child.index() as usize) {
                *state.borrow_mut() = name.clone();
            }
        }
    });
    group.add(&flow);
    body.append(&group);
    selected
}

pub fn show_error(parent: &gtk::Window, heading: &str, message: &str) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(message)
        .build();
    dialog.add_response("ok", tr("OK"));
    dialog.set_close_response("ok");
    dialog.present(Some(parent));
}
fn confirm(
    parent: &gtk::Window,
    heading: &str,
    body: &str,
    label: &str,
    command: AppCommand,
    submit: Submit,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("confirm", label);
    dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| {
        if response == "confirm" {
            submit(command.clone());
        }
    });
    dialog.present(Some(parent));
}
pub fn remove_source(
    parent: &gtk::Window,
    id: &SourceId,
    snapshot: Arc<AppSnapshot>,
    submit: Submit,
) {
    let Some(source) = snapshot.desired.sources.get(id) else {
        return;
    };
    if source.protected
        && snapshot
            .captures
            .iter()
            .any(|capture| capture.node_name == source.node_name)
    {
        show_error(
            parent,
            tr("Device still connected"),
            tr("Disconnect the device before removing its protected source row."),
        );
        return;
    }
    let consequence = if source.protected {
        tr("If the device is plugged back in, the row is offered again.")
    } else if source.kind == SourceKind::App {
        tr("The bound application itself is not affected.")
    } else {
        tr("The capture device itself is not affected.")
    };
    confirm(
        parent,
        tr("Remove source?"),
        &trf(
            "This deletes “{source}” and its mix levels. {consequence}",
            &[("source", &source.name), ("consequence", &consequence)],
        ),
        tr("Remove"),
        AppCommand::RemoveSource { source: id.clone() },
        submit,
    );
}
pub fn remove_mix(parent: &gtk::Window, id: &MixId, snapshot: Arc<AppSnapshot>, submit: Submit) {
    let Some(mix) = snapshot.desired.mixes.get(id) else {
        return;
    };
    if snapshot.desired.mixes.len() <= 1 {
        show_error(
            parent,
            tr("Cannot delete the last mix"),
            tr("OpenWave needs at least one mix."),
        );
        return;
    }
    confirm(
        parent,
        tr("Delete mix?"),
        &trf(
            "“{mix}” and its levels for every source are deleted, and the “{device}” audio device disappears. Anything recording or listening to it — OBS, Discord — loses that input until it is pointed somewhere else.",
            &[
                ("mix", &super::mixes::name(mix)),
                ("device", &mix.description),
            ],
        ),
        tr("Delete"),
        AppCommand::RemoveMix { mix: id.clone() },
        submit,
    );
}

pub fn add_mix(
    parent: &gtk::Window,
    _snapshot: Arc<AppSnapshot>,
    icons: Rc<Icons>,
    submit: Submit,
) {
    mix_dialog(parent, None, icons, submit);
}
pub fn edit_mix(
    parent: &gtk::Window,
    id: &MixId,
    snapshot: Arc<AppSnapshot>,
    icons: Rc<Icons>,
    submit: Submit,
) {
    if let Some(mix) = snapshot.desired.mixes.get(id) {
        mix_dialog(parent, Some(mix.clone()), icons, submit);
    }
}
fn mix_dialog(parent: &gtk::Window, mix: Option<Mix>, icons: Rc<Icons>, submit: Submit) {
    let title = if mix.is_some() {
        tr("Rename Mix")
    } else {
        tr("Add Mix")
    };
    let (dialog, nav) = navigation_dialog(title, 460, 430);
    let (page, header, body) = page(title);
    cancel(&header, &dialog);
    let name = entry(
        &body,
        tr("Name"),
        tr("Mix name"),
        mix.as_ref().map(super::mixes::name).unwrap_or(""),
    );
    body.append(&hint(tr("The name is OpenWave's own label. The audio device other applications record from keeps the name it was created with, so renaming never breaks an OBS or Discord setup.")));
    let icon = icon_picker(
        &body,
        &icons,
        mix.as_ref()
            .map(|m| m.icon_name.as_str())
            .unwrap_or("audio-speakers-symbolic"),
        MIX_ICONS,
    );
    let save = action(
        &header,
        if mix.is_some() {
            tr("Save")
        } else {
            tr("Add Mix")
        },
    );
    require_name(&name, &save);
    let weak = save.downgrade();
    name.connect_entry_activated(move |_| {
        if let Some(save) = weak.upgrade() {
            if save.is_sensitive() {
                save.emit_clicked();
            }
        }
    });
    let weak = dialog.downgrade();
    let commit: Rc<dyn Fn()> = Rc::new(move || {
        let text = name.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        if let Some(mix) = &mix {
            submit(AppCommand::EditMix {
                mix: mix.id.clone(),
                changes: MixEdit {
                    name: Some(text),
                    icon_name: Some(icon.borrow().clone()),
                    ..Default::default()
                },
            });
        } else {
            let mut mix = Mix::new(text);
            mix.icon_name = icon.borrow().clone();
            submit(AppCommand::AddMix { mix });
        }
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
    });
    save.connect_clicked(move |_| commit());
    nav.push(&page);
    dialog.present(Some(parent));
}

pub fn save_scene(parent: &gtk::Window, submit: Submit) {
    let dialog = adw::AlertDialog::builder().heading(tr("Save Scene As")).body(tr("Save the current source, mix and device levels. Effects and phantom power are not included.")).build();
    let name = adw::EntryRow::builder().title(tr("Scene name")).build();
    dialog.set_extra_child(Some(&name));
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("save", tr("Save"));
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("save", false);
    dialog.set_close_response("cancel");
    let weak = dialog.downgrade();
    name.connect_changed(move |name| {
        if let Some(dialog) = weak.upgrade() {
            dialog.set_response_enabled("save", !name.text().trim().is_empty());
        }
    });
    dialog.connect_response(None, move |_, response| {
        if response == "save" {
            let text = name.text().trim().to_owned();
            if !text.is_empty() {
                submit(AppCommand::SaveScene { name: text });
            }
        }
    });
    dialog.present(Some(parent));
}

pub fn add_source(
    parent: &gtk::Window,
    snapshot: Arc<AppSnapshot>,
    icons: Rc<Icons>,
    submit: Submit,
) {
    let (dialog, nav) = navigation_dialog(tr("Add Source"), 480, 560);
    let (page, header, body) = page(tr("Add Source"));
    cancel(&header, &dialog);
    body.append(&hint(tr("What should this row carry into your mixes?")));
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list.add_css_class("boxed-list");
    body.append(&list);
    for (kind, title, subtitle, icon) in [
        (
            SourceKind::App,
            tr("Application"),
            tr("Follows every stream an app plays, now and later"),
            "applications-multimedia-symbolic",
        ),
        (
            SourceKind::Device,
            tr("Capture Device"),
            tr("A microphone or line input, such as a headset mic"),
            "audio-input-microphone-symbolic",
        ),
    ] {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .activatable(true)
            .build();
        row.add_prefix(&icons.image(icon, 24));
        row.add_suffix(&icons.image("go-next-symbolic", 16));
        let weak_dialog = dialog.downgrade();
        let weak_nav = nav.downgrade();
        let (snapshot, icons, submit) = (snapshot.clone(), icons.clone(), submit.clone());
        row.connect_activated(move |_| {
            if let (Some(dialog), Some(nav)) = (weak_dialog.upgrade(), weak_nav.upgrade()) {
                source_picker(
                    &dialog,
                    &nav,
                    kind,
                    snapshot.clone(),
                    icons.clone(),
                    submit.clone(),
                );
            }
        });
        list.append(&row);
    }
    nav.push(&page);
    dialog.present(Some(parent));
}
pub fn edit_source(
    parent: &gtk::Window,
    id: &SourceId,
    snapshot: Arc<AppSnapshot>,
    icons: Rc<Icons>,
    submit: Submit,
) {
    let Some(source) = snapshot.desired.sources.get(id).cloned() else {
        return;
    };
    let (dialog, nav) = navigation_dialog(tr("Edit Source"), 480, 560);
    source_config(&dialog, &nav, source, true, snapshot, icons, submit);
    dialog.present(Some(parent));
}
fn source_picker(
    dialog: &adw::Dialog,
    nav: &adw::NavigationView,
    kind: SourceKind,
    snapshot: Arc<AppSnapshot>,
    icons: Rc<Icons>,
    submit: Submit,
) {
    let (page, header, body) = page(if kind == SourceKind::Device {
        tr("Pick Capture Device")
    } else {
        tr("Pick Application")
    });
    body.append(&hint(if kind == SourceKind::Device { tr("Pick a microphone or line input. OpenWave mixes it into each mix at the level you set.") }
        else { tr("Pick an application that's currently playing audio, or enter one manually if it isn't running yet.") }));
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .build();
    list.add_css_class("boxed-list");
    body.append(&list);
    let mut choices = Vec::new();
    if kind == SourceKind::Device {
        for capture in snapshot.captures.iter().filter(|c| {
            !c.node_name.starts_with("openwave_")
                && !c.node_name.ends_with(".monitor")
                && !snapshot
                    .desired
                    .sources
                    .values()
                    .any(|s| s.kind == SourceKind::Device && s.node_name == c.node_name)
        }) {
            let row = adw::ActionRow::builder()
                .title(&capture.name)
                .subtitle(&capture.node_name)
                .build();
            row.add_prefix(&icons.image("audio-input-microphone-symbolic", 24));
            list.append(&row);
            let mut source = Source::new(capture.name.clone(), kind);
            source.node_name = capture.node_name.clone();
            source.icon_name = "microphone-sensitivity-high-symbolic".into();
            choices.push(source);
        }
    } else {
        let bound: BTreeSet<String> = snapshot
            .desired
            .sources
            .values()
            .flat_map(|s| &s.match_app_names)
            .map(|n| normalize_identity(n))
            .collect();
        let names: BTreeSet<&str> = snapshot
            .streams
            .iter()
            .map(|s| s.app_name.as_str())
            .filter(|n| !n.is_empty() && !bound.contains(&normalize_identity(n)))
            .collect();
        for name in names {
            let row = adw::ActionRow::builder().title(name).build();
            row.add_prefix(&icons.image("applications-multimedia-symbolic", 24));
            list.append(&row);
            let mut source = Source::new(name.into(), kind);
            source.match_app_names.push(name.into());
            choices.push(source);
        }
        let row = adw::ActionRow::builder()
            .title(tr("Enter manually…"))
            .subtitle(tr("Bind an application that isn't running yet"))
            .build();
        row.add_prefix(&icons.image("document-edit-symbolic", 24));
        list.append(&row);
        choices.push(Source::new(String::new(), kind));
    }
    if choices.is_empty() {
        body.append(&hint(tr("No other capture devices. Connect a headset or microphone, then open this dialog again.")));
    }
    let next = action(&header, tr("Next"));
    next.set_sensitive(false);
    let weak = next.downgrade();
    list.connect_row_selected(move |_, row| {
        if let Some(next) = weak.upgrade() {
            next.set_sensitive(row.is_some());
        }
    });
    let weak_dialog = dialog.downgrade();
    let weak_nav = nav.downgrade();
    next.connect_clicked(move |_| {
        if let (Some(dialog), Some(nav), Some(row)) = (
            weak_dialog.upgrade(),
            weak_nav.upgrade(),
            list.selected_row(),
        ) {
            if let Some(source) = choices.get(row.index() as usize) {
                source_config(
                    &dialog,
                    &nav,
                    source.clone(),
                    false,
                    snapshot.clone(),
                    icons.clone(),
                    submit.clone(),
                );
            }
        }
    });
    nav.push(&page);
}

/// Typed text may name several applications at once, separated by commas.
fn typed_names(text: &str) -> Vec<&str> {
    text.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

struct Bindings {
    list: gtk::ListBox,
    names: RefCell<Vec<String>>,
    pending: adw::EntryRow,
    name: adw::EntryRow,
    confirm: gtk::glib::WeakRef<gtk::Button>,
}
/// A name alone is sufficient; otherwise the first binding supplies the name.
fn can_save_app_source(name: &str, names: &[String], pending: &str) -> bool {
    !name.trim().is_empty() || !names.is_empty() || !typed_names(pending).is_empty()
}
impl Bindings {
    fn valid(&self) {
        if let Some(confirm) = self.confirm.upgrade() {
            confirm.set_sensitive(can_save_app_source(
                &self.name.text(),
                &self.names.borrow(),
                &self.pending.text(),
            ));
        }
    }
    fn add(self: &Rc<Self>, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if !self
            .names
            .borrow()
            .iter()
            .any(|name| normalize_identity(name) == normalize_identity(text))
        {
            self.names.borrow_mut().push(text.into());
        }
        self.rebuild();
    }
    fn add_typed(self: &Rc<Self>, text: &str) {
        for name in typed_names(text) {
            self.add(name);
        }
    }
    fn rebuild(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        for name in self.names.borrow().iter() {
            let row = adw::ActionRow::builder().title(name).build();
            let remove = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .valign(gtk::Align::Center)
                .tooltip_text(trf("Stop matching {name}", &[("name", name)]))
                .build();
            remove.add_css_class("flat");
            let name = name.clone();
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(bindings) = weak.upgrade() {
                    bindings.names.borrow_mut().retain(|item| item != &name);
                    bindings.rebuild();
                }
            });
            row.add_suffix(&remove);
            self.list.append(&row);
        }
        self.valid();
    }
}
fn source_config(
    dialog: &adw::Dialog,
    nav: &adw::NavigationView,
    source: Source,
    editing: bool,
    snapshot: Arc<AppSnapshot>,
    icons: Rc<Icons>,
    submit: Submit,
) {
    let (page, header, body) = page(if editing {
        tr("Edit Source")
    } else {
        tr("Name and Icon")
    });
    if editing {
        cancel(&header, dialog);
    }
    let name = entry(&body, tr("Name"), tr("Source name"), &source.name);
    let save = action(
        &header,
        if editing {
            tr("Save")
        } else {
            tr("Add Source")
        },
    );
    let bindings = if source.kind == SourceKind::App {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Applications"))
            .description(tr(
                "Audio from any of these is gathered under this row's single fader.",
            ))
            .build();
        body.append(&group);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        list.add_css_class("boxed-list");
        group.add(&list);
        let pending = adw::EntryRow::builder()
            .title(tr("Add an application"))
            .build();
        group.add(&pending);
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text(tr("Add this name; separate several with commas"))
            .build();
        add.add_css_class("flat");
        pending.add_suffix(&add);
        let bindings = Rc::new(Bindings {
            list,
            names: RefCell::new(source.match_app_names.clone()),
            pending: pending.clone(),
            name: name.clone(),
            confirm: save.downgrade(),
        });
        let weak = Rc::downgrade(&bindings);
        add.connect_clicked(move |_| {
            if let Some(b) = weak.upgrade() {
                let text = b.pending.text();
                b.add_typed(&text);
                b.pending.set_text("");
            }
        });
        let weak = Rc::downgrade(&bindings);
        pending.connect_entry_activated(move |_| {
            if let Some(b) = weak.upgrade() {
                let text = b.pending.text();
                b.add_typed(&text);
                b.pending.set_text("");
            }
        });
        for entry in [&pending, &name] {
            let weak = Rc::downgrade(&bindings);
            entry.connect_changed(move |_| {
                if let Some(b) = weak.upgrade() {
                    b.valid();
                }
            });
        }
        let running = gtk::MenuButton::builder()
            .label(tr("From running apps"))
            .halign(gtk::Align::Start)
            .build();
        running.add_css_class("flat");
        group.add(&running);
        let pop = gtk::Popover::new();
        let choices = gtk::Box::new(gtk::Orientation::Vertical, 2);
        pop.set_child(Some(&choices));
        running.set_popover(Some(&pop));
        let names: BTreeSet<&str> = snapshot
            .streams
            .iter()
            .flat_map(|s| [s.app_name.as_str(), s.binary.as_str()])
            .filter(|s| !s.is_empty())
            .collect();
        if names.is_empty() {
            choices.append(&hint(tr("Nothing is playing")));
        }
        for name in names {
            let button = gtk::Button::with_label(name);
            button.add_css_class("flat");
            let name = name.to_owned();
            let weak = Rc::downgrade(&bindings);
            let pop = pop.downgrade();
            button.connect_clicked(move |_| {
                if let Some(b) = weak.upgrade() {
                    b.add(&name);
                }
                if let Some(pop) = pop.upgrade() {
                    pop.popdown();
                }
            });
            choices.append(&button);
        }
        bindings.rebuild();
        Some(bindings)
    } else {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Capture Device"))
            .build();
        group.add(
            &adw::ActionRow::builder()
                .title(&source.node_name)
                .subtitle(tr("The capture device this row is bound to"))
                .build(),
        );
        body.append(&group);
        require_name(&name, &save);
        None
    };
    let group = entry(&body, tr("Group"), tr("Group name"), &source.group);
    body.append(&hint(tr("Sources sharing a group are mutually exclusive: unmuting one mutes the others. Leave blank for none.")));
    let icon = icon_picker(&body, &icons, &source.icon_name, SOURCE_ICONS);
    let weak = dialog.downgrade();
    save.connect_clicked(move |_| {
        let names = bindings.as_ref().map(|b| {
            let text = b.pending.text();
            b.add_typed(&text);
            b.names.borrow().clone()
        });
        let text = name.text().trim().to_owned();
        let text = if text.is_empty() {
            names
                .as_ref()
                .and_then(|names| names.first())
                .cloned()
                .unwrap_or_default()
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        if editing {
            submit(AppCommand::EditSource {
                source: source.id.clone(),
                changes: SourceEdit {
                    name: Some(text),
                    icon_name: Some(icon.borrow().clone()),
                    match_app_names: names,
                    group: Some(group.text().trim().into()),
                    ..Default::default()
                },
            });
        } else {
            let mut source = source.clone();
            source.name = text;
            source.icon_name = icon.borrow().clone();
            source.group = group.text().trim().into();
            if let Some(names) = names {
                source.match_app_names = names;
            }
            submit(AppCommand::AddSource { source });
        }
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
    });
    nav.push(&page);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::{Rig, descendants, icons};

    #[test]
    fn typed_names_split_on_commas() {
        assert_eq!(typed_names("Player, player-bin"), ["Player", "player-bin"]);
        assert_eq!(typed_names("  Player  "), ["Player"]);
        assert_eq!(typed_names(" , a,,b , "), ["a", "b"]);
        assert!(typed_names(" , ").is_empty());
    }

    #[test]
    fn app_source_save_rule_accepts_names_or_real_bindings() {
        let none: [String; 0] = [];
        assert!(can_save_app_source(" Work ", &none, ""));
        assert!(can_save_app_source("Work", &none, " , , "));
        assert!(can_save_app_source("", &["Player".into()], ""));
        assert!(can_save_app_source("", &none, " , Player, player-bin, "));
        for pending in ["", "  ", ",", " , , "] {
            assert!(!can_save_app_source(" \t ", &none, pending));
        }
    }

    fn device(id: &str, protected: bool) -> Source {
        serde_json::from_value(serde_json::json!({
            "id": id, "kind": "device", "name": id, "icon_name": "audio-input-microphone-symbolic",
            "match_app_names": [], "node_name": format!("alsa_input.{id}"),
            "level": 1.0, "muted": false, "protected": protected, "group": ""
        }))
        .unwrap()
    }
    fn with_sources(base: &AppSnapshot, sources: &[Source]) -> AppSnapshot {
        let mut snapshot = base.clone();
        let mut desired = (*snapshot.desired).clone();
        for source in sources {
            desired.sources.insert(source.id.clone(), source.clone());
        }
        snapshot.desired = Arc::new(desired);
        snapshot
    }
    /// The dialog a step opened on top of the earlier ones. Tests never wait
    /// for a dialog to close: libadwaita 1.5 keeps a closed dialog listed as
    /// visible on a virtual display.
    fn newest(window: &adw::Window, shown: &mut Option<adw::Dialog>, what: &str) -> adw::Dialog {
        while glib::MainContext::default().iteration(false) {}
        let top = window.visible_dialog();
        assert!(top.is_some() && top != *shown, "{what} did not open");
        *shown = top.clone();
        top.unwrap()
    }
    /// The heading and body of the alert a step opened.
    fn alert(window: &adw::Window, shown: &mut Option<adw::Dialog>) -> (String, String) {
        let dialog = newest(window, shown, "alert")
            .downcast::<adw::AlertDialog>()
            .unwrap();
        (
            dialog.heading().unwrap_or_default().to_string(),
            dialog.body().to_string(),
        )
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn removal_and_device_dialogs_explain_each_case() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let window = adw::Window::new();
        window.present();
        let parent = window.upcast_ref::<gtk::Window>();
        let mut shown = None;
        let (kept, plain) = (device("kept", true), device("plain", false));
        let mut connected = with_sources(&rig.snapshot(), &[kept.clone(), plain.clone()]);
        connected.captures = Arc::new(vec![CaptureSnapshot {
            identity: NodeIdentity {
                server_cookie: 1,
                object_serial: "9".into(),
            },
            node_id: 9,
            node_name: kept.node_name.clone(),
            name: "Kept".into(),
            muted: Observation::Known(false),
            channels: Some(1),
            properties: Default::default(),
        }]);
        remove_source(
            parent,
            &kept.id,
            Arc::new(connected.clone()),
            rig.submitter(),
        );
        assert_eq!(alert(&window, &mut shown).0, tr("Device still connected"));

        let mut unplugged = connected.clone();
        unplugged.captures = Arc::default();
        let unplugged = Arc::new(unplugged);
        remove_source(parent, &kept.id, unplugged.clone(), rig.submitter());
        assert!(alert(&window, &mut shown).1.contains(tr(
            "If the device is plugged back in, the row is offered again."
        )));
        remove_source(parent, &plain.id, unplugged.clone(), rig.submitter());
        assert!(
            alert(&window, &mut shown)
                .1
                .contains(tr("The capture device itself is not affected."))
        );

        let mut single = (*rig.snapshot()).clone();
        let mut desired = (*single.desired).clone();
        desired.mixes.retain(|id, _| id.as_str() == "personal");
        single.desired = Arc::new(desired);
        let personal = MixId::new("personal").unwrap();
        remove_mix(parent, &personal, Arc::new(single), rig.submitter());
        assert_eq!(
            alert(&window, &mut shown).0,
            tr("Cannot delete the last mix")
        );

        save_scene(parent, rig.submitter());
        assert_eq!(alert(&window, &mut shown).0, tr("Save Scene As"));

        // A device source shows the capture it is bound to.
        edit_source(parent, &plain.id, unplugged, icons(), rig.submitter());
        let dialog = newest(&window, &mut shown, "Edit Source");
        let bound = descendants::<adw::ActionRow>(&dialog)
            .into_iter()
            .find(|row| row.title() == plain.node_name)
            .expect("bound capture row");
        assert_eq!(
            bound.subtitle().as_deref(),
            Some(tr("The capture device this row is bound to"))
        );

        // With no captures, picking a device explains how to get one.
        add_source(parent, rig.snapshot(), icons(), rig.submitter());
        let dialog = newest(&window, &mut shown, "Add Source");
        let nav = dialog
            .child()
            .unwrap()
            .downcast::<adw::NavigationView>()
            .unwrap();
        descendants::<adw::ActionRow>(&nav.visible_page().unwrap())
            .into_iter()
            .find(|row| row.title() == tr("Capture Device"))
            .unwrap()
            .emit_by_name::<()>("activated", &[]);
        let page = nav.visible_page().unwrap();
        assert_eq!(page.title(), tr("Pick Capture Device"));
        assert!(descendants::<gtk::Label>(&page).iter().any(|label| {
            label.label()
                == tr("No other capture devices. Connect a headset or microphone, then open this dialog again.")
        }));
        window.destroy();
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn mix_scene_and_removal_dialogs_submit_what_was_entered() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let window = adw::Window::new();
        window.present();
        let parent = window.upcast_ref::<gtk::Window>();
        let mut shown = None;
        let button = |dialog: &adw::Dialog, label: &str| {
            descendants::<gtk::Button>(dialog)
                .into_iter()
                .find(|button| button.label().as_deref() == Some(label))
                .unwrap()
        };
        let mix_named = |name: &str| {
            rig.snapshot()
                .desired
                .mixes
                .values()
                .find(|mix| mix.name == name)
                .cloned()
        };

        // A new mix needs a name; Enter saves it with the picked icon.
        add_mix(parent, rig.snapshot(), icons(), rig.submitter());
        let dialog = newest(&window, &mut shown, "Add Mix");
        let save = button(&dialog, tr("Add Mix"));
        assert!(!save.is_sensitive());
        let name = descendants::<adw::EntryRow>(&dialog)
            .into_iter()
            .find(|row| row.title() == tr("Mix name"))
            .unwrap();
        name.set_text("Studio");
        let flow = descendants::<gtk::FlowBox>(&dialog).remove(0);
        flow.select_child(&flow.child_at_index(0).unwrap());
        name.emit_by_name::<()>("entry-activated", &[]);
        rig.finish_submissions();
        let studio = mix_named("Studio").expect("added mix");
        assert_eq!(studio.icon_name, MIX_ICONS[0].0);

        // Renaming keeps the mix and its device; an unknown mix opens nothing.
        edit_mix(parent, &studio.id, rig.snapshot(), icons(), rig.submitter());
        let dialog = newest(&window, &mut shown, "Rename Mix");
        let name = descendants::<adw::EntryRow>(&dialog).remove(0);
        name.set_text("  ");
        name.emit_by_name::<()>("entry-activated", &[]);
        name.set_text("Booth");
        button(&dialog, tr("Save")).emit_clicked();
        rig.finish_submissions();
        let booth = mix_named("Booth").expect("renamed mix");
        assert_eq!(
            (booth.id.clone(), booth.sink.clone()),
            (studio.id.clone(), studio.sink.clone())
        );
        let missing = MixId::new("missing").unwrap();
        let revision = rig.snapshot().revision;
        edit_mix(parent, &missing, rig.snapshot(), icons(), rig.submitter());
        remove_mix(parent, &missing, rig.snapshot(), rig.submitter());
        rig.finish_submissions();
        assert_eq!(
            rig.snapshot().revision,
            revision,
            "an unknown mix submits nothing"
        );

        // Deleting asks first; only a confirmation removes the mix.
        remove_mix(parent, &booth.id, rig.snapshot(), rig.submitter());
        let confirm = newest(&window, &mut shown, "Delete mix?")
            .downcast::<adw::AlertDialog>()
            .unwrap();
        assert_eq!(confirm.heading().as_deref(), Some(tr("Delete mix?")));
        confirm.emit_by_name::<()>("response", &[&"cancel"]);
        rig.finish_submissions();
        assert!(mix_named("Booth").is_some());
        confirm.emit_by_name::<()>("response", &[&"confirm"]);
        rig.finish_submissions();
        assert!(mix_named("Booth").is_none());

        // A scene is saved only with a name.
        save_scene(parent, rig.submitter());
        let scene = newest(&window, &mut shown, "Save Scene As")
            .downcast::<adw::AlertDialog>()
            .unwrap();
        assert!(!scene.is_response_enabled("save"));
        let entry = scene
            .extra_child()
            .unwrap()
            .downcast::<adw::EntryRow>()
            .unwrap();
        entry.set_text("Evening");
        assert!(scene.is_response_enabled("save"));
        scene.emit_by_name::<()>("response", &[&"save"]);
        rig.finish_submissions();
        assert!(
            rig.snapshot()
                .desired
                .scenes
                .values()
                .any(|scene| scene.name == "Evening")
        );

        // Removing an application source explains that the app is unaffected.
        let app: Source = serde_json::from_value(serde_json::json!({
            "id": "player", "kind": "app", "name": "Player", "icon_name": "applications-multimedia-symbolic",
            "match_app_names": ["player"], "node_name": "", "level": 1.0, "muted": false,
            "protected": false, "group": ""
        }))
        .unwrap();
        let snapshot = Arc::new(with_sources(&rig.snapshot(), &[app.clone()]));
        remove_source(
            parent,
            &SourceId::new("missing").unwrap(),
            snapshot.clone(),
            rig.submitter(),
        );
        remove_source(parent, &app.id, snapshot, rig.submitter());
        assert!(
            alert(&window, &mut shown)
                .1
                .contains(tr("The bound application itself is not affected."))
        );
        window.destroy();
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn the_source_picker_offers_free_captures_and_running_apps() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let window = adw::Window::new();
        window.present();
        let sent = Rc::new(RefCell::new(Vec::<AppCommand>::new()));
        let log = sent.clone();
        let submit: crate::Submit = Rc::new(move |command| log.borrow_mut().push(command));
        let identity = |serial: &str| NodeIdentity {
            server_cookie: 1,
            object_serial: serial.into(),
        };
        let capture = |node: &str, name: &str| CaptureSnapshot {
            identity: identity(node),
            node_id: 1,
            node_name: node.into(),
            name: name.into(),
            muted: Observation::Known(false),
            channels: Some(1),
            properties: Default::default(),
        };
        let mut snapshot = (*rig.snapshot()).clone();
        snapshot.captures = Arc::new(vec![
            capture("alsa_input.usb-headset", "Headset Mic"),
            capture("openwave_capture_chat", "OpenWave Chat"),
            capture("alsa_output.speakers.monitor", "Monitor of Speakers"),
        ]);
        snapshot.streams = Arc::new(vec![StreamSnapshot {
            identity: identity("40"),
            node_id: 40,
            node_name: "spotify".into(),
            app_name: "Spotify".into(),
            binary: "spotify-bin".into(),
            sink: None,
            pulse_index: None,
        }]);
        let snapshot = Arc::new(snapshot);
        let open = |kind: &str| {
            add_source(
                window.upcast_ref(),
                snapshot.clone(),
                icons(),
                submit.clone(),
            );
            let nav = window
                .visible_dialog()
                .unwrap()
                .child()
                .unwrap()
                .downcast::<adw::NavigationView>()
                .unwrap();
            descendants::<adw::ActionRow>(&nav.visible_page().unwrap())
                .into_iter()
                .find(|row| row.title() == kind)
                .unwrap()
                .emit_by_name::<()>("activated", &[]);
            nav
        };
        let button = |page: &adw::NavigationPage, label: &str| {
            descendants::<gtk::Button>(page)
                .into_iter()
                .find(|button| button.label().as_deref() == Some(label))
                .unwrap()
        };

        // Only a free physical capture is offered, not OpenWave's own or monitors.
        let nav = open(tr("Capture Device"));
        let page = nav.visible_page().unwrap();
        let rows: Vec<_> = descendants::<adw::ActionRow>(&page)
            .into_iter()
            .map(|row| row.title().to_string())
            .collect();
        assert_eq!(rows, ["Headset Mic"]);
        let list = descendants::<gtk::ListBox>(&page).remove(0);
        list.select_row(list.row_at_index(0).as_ref());
        button(&page, tr("Next")).emit_clicked();
        button(&nav.visible_page().unwrap(), tr("Add Source")).emit_clicked();
        assert!(matches!(
            sent.borrow_mut().drain(..).as_slice(),
            [AppCommand::AddSource { source }]
                if source.kind == SourceKind::Device && source.node_name == "alsa_input.usb-headset"
        ));

        // A running app is offered and its names can be picked, removed and typed.
        let nav = open(tr("Application"));
        let page = nav.visible_page().unwrap();
        let list = descendants::<gtk::ListBox>(&page).remove(0);
        let spotify = descendants::<adw::ActionRow>(&page)
            .into_iter()
            .find(|row| row.title() == "Spotify")
            .expect("the running app is offered");
        list.select_row(Some(spotify.upcast_ref::<gtk::ListBoxRow>()));
        button(&page, tr("Next")).emit_clicked();
        let page = nav.visible_page().unwrap();
        let running = descendants::<gtk::MenuButton>(&page)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(tr("From running apps")))
            .unwrap();
        let popover = running.popover().unwrap();
        descendants::<gtk::Button>(&popover)
            .into_iter()
            .find(|button| button.label().as_deref() == Some("spotify-bin"))
            .unwrap()
            .emit_clicked();
        let stop = trf("Stop matching {name}", &[("name", &"Spotify")]);
        descendants::<gtk::Button>(&page)
            .into_iter()
            .find(|button| button.tooltip_text().as_deref() == Some(stop.as_str()))
            .unwrap()
            .emit_clicked();
        let pending = descendants::<adw::EntryRow>(&page)
            .into_iter()
            .find(|row| row.title() == tr("Add an application"))
            .unwrap();
        pending.set_text("player, player");
        pending.emit_by_name::<()>("entry-activated", &[]);
        button(&page, tr("Add Source")).emit_clicked();
        assert!(matches!(
            sent.borrow_mut().drain(..).as_slice(),
            [AppCommand::AddSource { source }]
                if source.kind == SourceKind::App
                    && source.name == "Spotify"
                    && source.match_app_names == ["spotify-bin", "player"]
        ));
        window.destroy();
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn manual_pending_binding_creates_named_application() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let window = adw::Window::new();
        window.present();
        add_source(
            window.upcast_ref(),
            rig.snapshot(),
            icons(),
            rig.submitter(),
        );
        let dialog = window.visible_dialog().expect("Add Source dialog");
        let nav = dialog
            .child()
            .unwrap()
            .downcast::<adw::NavigationView>()
            .unwrap();
        let page = nav.visible_page().unwrap();
        let application = descendants::<adw::ActionRow>(&page)
            .into_iter()
            .find(|row| row.title() == tr("Application"))
            .unwrap();
        application.emit_by_name::<()>("activated", &[]);
        let page = nav.visible_page().unwrap();
        let manual = descendants::<adw::ActionRow>(&page)
            .into_iter()
            .find(|row| row.title() == tr("Enter manually…"))
            .unwrap();
        let list = manual.parent().unwrap().downcast::<gtk::ListBox>().unwrap();
        list.select_row(Some(&manual));
        let next = descendants::<gtk::Button>(&page)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(tr("Next")))
            .unwrap();
        assert!(next.is_sensitive());
        next.emit_clicked();
        let page = nav.visible_page().unwrap();
        let entries = descendants::<adw::EntryRow>(&page);
        let name = entries
            .iter()
            .find(|row| row.title() == tr("Source name"))
            .unwrap();
        let pending = entries
            .iter()
            .find(|row| row.title() == tr("Add an application"))
            .unwrap();
        assert!(name.text().is_empty());
        pending.set_text(" , Player, player-bin, Player, ");
        let save = descendants::<gtk::Button>(&page)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(tr("Add Source")))
            .unwrap();
        assert!(
            save.is_sensitive(),
            "a pending binding supplies the default name"
        );
        save.emit_clicked();
        rig.finish_submissions();
        let snapshot = rig.snapshot();
        let source = snapshot
            .desired
            .sources
            .values()
            .find(|source| source.name == "Player")
            .unwrap();
        assert_eq!(source.kind, SourceKind::App);
        assert_eq!(source.match_app_names, ["Player", "player-bin"]);
        window.destroy();
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn named_application_without_bindings_can_be_created() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let window = adw::Window::new();
        window.present();
        let (dialog, nav) = navigation_dialog("Add Source", 480, 560);
        source_config(
            &dialog,
            &nav,
            Source::new(String::new(), SourceKind::App),
            false,
            rig.snapshot(),
            icons(),
            rig.submitter(),
        );
        dialog.present(Some(&window));
        let page = nav.visible_page().unwrap();
        let entries = descendants::<adw::EntryRow>(&page);
        let name = entries
            .iter()
            .find(|row| row.title() == tr("Source name"))
            .unwrap();
        let pending = entries
            .iter()
            .find(|row| row.title() == tr("Add an application"))
            .unwrap();
        let save = descendants::<gtk::Button>(&page)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(tr("Add Source")))
            .unwrap();
        assert!(!save.is_sensitive());
        name.set_text(" \t ");
        pending.set_text(" , , ");
        assert!(!save.is_sensitive());
        // Even a directly emitted signal must retain the final empty-name guard.
        save.emit_clicked();
        rig.finish_submissions();
        assert!(rig.snapshot().desired.sources.is_empty());
        name.set_text("Player");
        assert!(save.is_sensitive(), "a name alone enables Add Source");
        name.set_text("");
        assert!(!save.is_sensitive(), "clearing the name revalidates");
        name.set_text(" Player ");
        assert!(save.is_sensitive());
        save.emit_clicked();
        rig.finish_submissions();
        let snapshot = rig.snapshot();
        assert_eq!(snapshot.desired.sources.len(), 1);
        let source = snapshot.desired.sources.values().next().unwrap();
        assert_eq!(source.name, "Player");
        assert!(source.match_app_names.is_empty());
        let persisted: Sources = serde_json::from_slice(
            &std::fs::read(rig.paths().identity.join("sources.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(persisted.get(&source.id), Some(source));
        window.destroy();
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn named_application_can_remove_its_last_binding() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let mut source = Source::new("Player".into(), SourceKind::App);
        source.match_app_names.push("Player".into());
        let id = source.id.clone();
        rig.submitter()(AppCommand::AddSource { source });
        rig.finish_submissions();
        let window = adw::Window::new();
        window.present();
        edit_source(
            window.upcast_ref(),
            &id,
            rig.snapshot(),
            icons(),
            rig.submitter(),
        );
        let dialog = window.visible_dialog().expect("Edit Source dialog");
        let nav = dialog
            .child()
            .unwrap()
            .downcast::<adw::NavigationView>()
            .unwrap();
        let page = nav.visible_page().unwrap();
        let buttons = descendants::<gtk::Button>(&page);
        let remove = buttons
            .iter()
            .find(|button| {
                button.tooltip_text().as_deref()
                    == Some(&trf("Stop matching {name}", &[("name", &"Player")]))
            })
            .unwrap();
        let save = buttons
            .iter()
            .find(|button| button.label().as_deref() == Some(tr("Save")))
            .unwrap();
        remove.emit_clicked();
        assert!(
            save.is_sensitive(),
            "the source name survives its last binding"
        );
        save.emit_clicked();
        rig.finish_submissions();
        let snapshot = rig.snapshot();
        assert_eq!(snapshot.desired.sources.len(), 1);
        let source = snapshot.desired.sources.get(&id).unwrap();
        assert_eq!(source.name, "Player");
        assert!(source.match_app_names.is_empty());
        let persisted: Sources = serde_json::from_slice(
            &std::fs::read(rig.paths().identity.join("sources.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(persisted.get(&id), Some(source));
        window.destroy();
    }
}
