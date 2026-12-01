use super::{
    components::{
        fader::{Fader, FaderChange, LevelMute},
        fx::FxControls,
    },
    dialogs,
};
use crate::{Submit, icons::Icons};
use adw::prelude::*;
use gtk::{gdk, glib};
use openwave_core::{
    model::*,
    routing::{OutputDecision, claim_streams, eligible_output, resolve_output},
};
use openwave_runtime::controller::{AppCommand, EditTiming};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

type Latest = Rc<RefCell<Arc<AppSnapshot>>>;

pub struct MatrixView {
    pub widget: gtk::Box,
    state: Rc<MatrixState>,
}
struct MatrixState {
    /// Source channel strips, scrolling sideways when they outgrow the window.
    strips: gtk::Box,
    /// Mix master strips, docked at the end like an output section.
    masters: gtk::Box,
    add_source: gtk::Button,
    add_mix: gtk::Button,
    icons: Rc<Icons>,
    submit: Submit,
    latest: Latest,
    updating: Rc<Cell<bool>>,
    rows: RefCell<HashMap<SourceId, SourceRow>>,
    headers: RefCell<HashMap<MixId, MixHeader>>,
    cells: RefCell<HashMap<(SourceId, MixId), Fader>>,
    /// Mix name captions under each strip's send faders, renamed with the mix.
    send_captions: RefCell<HashMap<MixId, Vec<gtk::Label>>>,
    source_order: RefCell<Vec<SourceId>>,
    mix_order: RefCell<Vec<MixId>>,
}
struct SourceRow {
    widget: gtk::Box,
    icon: gtk::Box,
    title: gtk::Label,
    group: gtk::Label,
    status: gtk::Label,
    switch: gtk::Button,
    remove: gtk::Button,
    leave: gtk::Button,
    fader: Fader,
    meter: gtk::LevelBar,
    fx: Option<FxControls>,
    meter_key: String,
    sends: gtk::Box,
}
struct MixHeader {
    icon: gtk::Box,
    title: gtk::Label,
    subtitle: gtk::Label,
    output: gtk::Label,
    fader: Fader,
    meter: gtk::LevelBar,
    output_list: gtk::ListBox,
    output_names: Rc<RefCell<Vec<String>>>,
    output_entries: RefCell<Vec<(String, String)>>,
    menu: gtk::MenuButton,
    remove: gtk::Button,
    delete_hint: gtk::Label,
    meter_key: String,
}
fn css(widget: &impl IsA<gtk::Widget>, class: &str, enabled: bool) {
    if enabled {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}
fn reserve(widget: &impl IsA<gtk::Widget>, visible: bool) {
    widget.set_opacity(if visible { 1.0 } else { 0.0 });
    widget.set_sensitive(visible);
    widget.set_can_target(visible);
}
fn meter(width: i32, height: i32) -> gtk::LevelBar {
    let meter = gtk::LevelBar::for_interval(0.0, 1.0);
    meter.set_size_request(width, height);
    meter.set_valign(gtk::Align::Center);
    meter.add_css_class("openwave-level");
    meter.add_offset_value("low", 0.70);
    meter.add_offset_value("high", 0.90);
    meter.add_offset_value("full", 1.0);
    meter
}
fn label(text: &str, width: i32, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_chars(width)
        .max_width_chars(width)
        .build();
    if !class.is_empty() {
        label.add_css_class(class);
    }
    label
}
fn padding(widget: &impl IsA<gtk::Widget>, horizontal: i32, vertical: i32) {
    widget.set_margin_start(horizontal);
    widget.set_margin_end(horizontal);
    widget.set_margin_top(vertical);
    widget.set_margin_bottom(vertical);
}
fn button(icons: &Icons, icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .valign(gtk::Align::Center)
        .tooltip_text(tooltip)
        .build();
    button.set_child(Some(&icons.image(icon, 16)));
    button.add_css_class("flat");
    button.add_css_class("circular");
    button
}
fn menu_button(
    pop: &gtk::Popover,
    body: &gtk::Box,
    title: &str,
    callback: impl Fn() + 'static,
) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    button.add_css_class("flat");
    let weak = pop.downgrade();
    let callback: Rc<dyn Fn()> = Rc::new(callback);
    button.connect_clicked(move |_| {
        if let Some(pop) = weak.upgrade() {
            pop.popdown();
        }
        let callback = callback.clone();
        glib::idle_add_local_once(move || callback());
    });
    body.append(&button);
    button
}
fn parent(widget: &impl IsA<gtk::Widget>) -> Option<gtk::Window> {
    widget.root()?.downcast::<gtk::Window>().ok()
}
fn strip_row() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    padding(&row, 16, 16);
    row
}
/// Dashed placeholder strip that opens an add dialog. A compact tile shows
/// only the plus, keeping the master section narrow.
fn add_tile(title: &str, class: &str, compact: bool) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_valign(gtk::Align::Center);
    let plus = gtk::Image::from_icon_name("list-add-symbolic");
    plus.set_pixel_size(24);
    content.append(&plus);
    if !compact {
        content.append(&gtk::Label::new(Some(title)));
    }
    let button = gtk::Button::builder()
        .child(&content)
        .tooltip_text(title)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    button.add_css_class("openwave-add-tile");
    button.add_css_class(class);
    if compact {
        button.add_css_class("openwave-add-compact");
    }
    button
}
/// Mixes keep a stable colour by position; sends and masters share it.
fn mix_color(index: usize) -> String {
    format!("openwave-mix-color-{}", index % 6)
}
fn short_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}
fn vertical_meter() -> gtk::LevelBar {
    let meter = gtk::LevelBar::for_interval(0.0, 1.0);
    meter.set_orientation(gtk::Orientation::Vertical);
    meter.set_inverted(true);
    meter.set_size_request(6, -1);
    meter.set_vexpand(true);
    meter.add_css_class("openwave-level");
    meter.add_offset_value("low", 0.70);
    meter.add_offset_value("high", 0.90);
    meter.add_offset_value("full", 1.0);
    meter
}

impl MatrixView {
    pub fn new(icons: Rc<Icons>, submit: Submit) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        widget.add_css_class("openwave-matrix");
        let scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .build();
        widget.append(&scroll);
        let strips = strip_row();
        scroll.set_child(Some(&strips));
        let console = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .build();
        console.add_css_class("openwave-console");
        // Masters keep their natural width; the source strips take the rest.
        console.set_hexpand(false);
        widget.append(&console);
        let masters = strip_row();
        console.set_child(Some(&masters));
        let add_source = add_tile("Add Source", "openwave-add-source", false);
        let add_mix = add_tile("Add Mix", "openwave-add-mix", true);
        let state = Rc::new(MatrixState {
            strips,
            masters,
            add_source: add_source.clone(),
            add_mix: add_mix.clone(),
            icons,
            submit,
            latest: Rc::new(RefCell::new(Arc::new(AppSnapshot::default()))),
            updating: Rc::new(Cell::new(false)),
            rows: RefCell::new(HashMap::new()),
            headers: RefCell::new(HashMap::new()),
            cells: RefCell::new(HashMap::new()),
            send_captions: RefCell::new(HashMap::new()),
            source_order: RefCell::new(Vec::new()),
            mix_order: RefCell::new(Vec::new()),
        });
        for (button, source) in [(&add_source, true), (&add_mix, false)] {
            let weak = Rc::downgrade(&state);
            button.connect_clicked(move |button| {
                if let (Some(state), Some(parent)) = (weak.upgrade(), parent(button)) {
                    let snapshot = state.latest.borrow().clone();
                    if source {
                        dialogs::add_source(
                            &parent,
                            snapshot,
                            state.icons.clone(),
                            state.submit.clone(),
                        );
                    } else {
                        dialogs::add_mix(
                            &parent,
                            snapshot,
                            state.icons.clone(),
                            state.submit.clone(),
                        );
                    }
                }
            });
        }
        Self { widget, state }
    }
    pub fn render(&self, snapshot: Arc<AppSnapshot>) {
        let previous = self.state.latest.replace(snapshot.clone());
        let desired_changed = !Arc::ptr_eq(&previous.desired, &snapshot.desired);
        let data_changed = desired_changed
            || !Arc::ptr_eq(&previous.pending_cells, &snapshot.pending_cells)
            || !Arc::ptr_eq(&previous.pending_fx, &snapshot.pending_fx)
            || !Arc::ptr_eq(&previous.captures, &snapshot.captures)
            || !Arc::ptr_eq(&previous.streams, &snapshot.streams)
            || !Arc::ptr_eq(&previous.outputs, &snapshot.outputs)
            || previous.default_output != snapshot.default_output;
        let topology_changed = !self
            .state
            .source_order
            .borrow()
            .iter()
            .eq(snapshot.desired.sources.keys())
            || !self
                .state
                .mix_order
                .borrow()
                .iter()
                .eq(snapshot.desired.mixes.keys());
        self.state.updating.set(true);
        if topology_changed {
            self.state.rebuild(&snapshot);
        }
        if data_changed || topology_changed {
            self.state.render_data(&snapshot, &previous);
        }
        self.widget.set_sensitive(matches!(
            snapshot.lifecycle,
            Lifecycle::Starting | Lifecycle::Running
        ));
        self.state.updating.set(false);
        if self.widget.is_mapped() {
            for row in self.state.rows.borrow().values() {
                row.meter.set_value(
                    snapshot
                        .meters
                        .get(&row.meter_key)
                        .copied()
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0),
                );
            }
            for header in self.state.headers.borrow().values() {
                let peak = snapshot
                    .meters
                    .get(&header.meter_key)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0)
                    .cbrt();
                header
                    .meter
                    .set_value(peak.max(header.meter.value() * 0.72));
            }
        }
    }
}
impl MatrixState {
    fn rebuild(self: &Rc<Self>, snapshot: &AppSnapshot) {
        for row in [&self.strips, &self.masters] {
            while let Some(child) = row.first_child() {
                row.remove(&child);
            }
        }
        self.rows.borrow_mut().clear();
        self.headers.borrow_mut().clear();
        self.cells.borrow_mut().clear();
        self.send_captions.borrow_mut().clear();
        *self.source_order.borrow_mut() = snapshot.desired.sources.keys().cloned().collect();
        *self.mix_order.borrow_mut() = snapshot.desired.mixes.keys().cloned().collect();
        for (index, (id, mix)) in snapshot.desired.mixes.iter().enumerate() {
            let (widget, header) = self.build_header(mix);
            widget.add_css_class(&mix_color(index));
            self.masters.append(&widget);
            self.headers.borrow_mut().insert(id.clone(), header);
        }
        self.masters.append(&self.add_mix);
        for (id, source) in &snapshot.desired.sources {
            let row = self.build_source(source);
            self.strips.append(&row.widget);
            for (index, (mid, mix)) in snapshot.desired.mixes.iter().enumerate() {
                let (column, cell, caption) = self.build_cell(id, mix);
                column.add_css_class(&mix_color(index));
                row.sends.append(&column);
                self.cells
                    .borrow_mut()
                    .insert((id.clone(), mid.clone()), cell);
                self.send_captions
                    .borrow_mut()
                    .entry(mid.clone())
                    .or_default()
                    .push(caption);
            }
            self.rows.borrow_mut().insert(id.clone(), row);
        }
        self.strips.append(&self.add_source);
    }
    fn build_cell(self: &Rc<Self>, source: &SourceId, mix: &Mix) -> (gtk::Box, Fader, gtk::Label) {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        column.add_css_class("openwave-send");
        let cell = Fader::vertical(false, &format!("{source} send to {}", mix.id));
        cell.widget.add_css_class("openwave-mix-cell");
        cell.widget.set_vexpand(true);
        cell.scale
            .set_widget_name(&format!("send-{source}-{}", mix.id));
        column.append(&cell.widget);
        let caption = label(short_name(&mix.name), 0, "openwave-send-caption");
        caption.set_xalign(0.5);
        caption.set_max_width_chars(8);
        caption.set_tooltip_text(Some(&mix.name));
        column.append(&caption);
        let (sid, mid, weak) = (source.clone(), mix.id.clone(), Rc::downgrade(self));
        cell.connect_changed(LevelMute::FollowLevel, move |change| {
            if let Some(state) = weak.upgrade() {
                let (level, muted, timing) = match change {
                    FaderChange::Level { level, muted } => (level, muted, EditTiming::Debounced),
                    FaderChange::Mute { level, muted } => (level, muted, EditTiming::Immediate),
                };
                (state.submit)(AppCommand::SetCell {
                    source: sid.clone(),
                    mix: mid.clone(),
                    level,
                    muted,
                    timing,
                });
            }
        });
        (column, cell, caption)
    }
    fn build_source(self: &Rc<Self>, source: &Source) -> SourceRow {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.add_css_class("openwave-source-cell");
        widget.add_css_class("openwave-strip");
        widget.add_css_class("card");
        padding(&widget, 0, 0);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        padding(&content, 10, 10);
        content.set_vexpand(true);
        widget.append(&content);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&top);
        let handle = self.icons.image("list-drag-handle-symbolic", 14);
        handle.add_css_class("dim-label");
        handle.set_tooltip_text(Some(
            "Drag the middle onto another strip to group; its edges to reorder",
        ));
        handle.set_hexpand(true);
        handle.set_halign(gtk::Align::Start);
        top.append(&handle);
        let switch = button(
            &self.icons,
            "mail-send-receive-symbolic",
            "Switch to this source",
        );
        top.append(&switch);
        let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
        switch.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                let snapshot = state.latest.borrow();
                if let Some(source) = snapshot.desired.sources.get(&sid) {
                    let command = if source.muted {
                        AppCommand::SetSourceMute {
                            source: sid.clone(),
                            muted: false,
                        }
                    } else {
                        AppCommand::SwitchGroup {
                            group: source.group.clone(),
                        }
                    };
                    (state.submit)(command);
                }
            }
        });
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text("Edit, order, group or remove")
            .build();
        menu.add_css_class("flat");
        menu.add_css_class("circular");
        top.append(&menu);
        let icon = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        icon.add_css_class("openwave-strip-icon");
        icon.set_halign(gtk::Align::Center);
        icon.append(&self.icons.image(&source.icon_name, 30));
        content.append(&icon);
        let title = label(&source.name, 0, "heading");
        title.set_xalign(0.5);
        title.set_max_width_chars(12);
        content.append(&title);
        let group = label("", 0, "openwave-group-badge");
        group.set_xalign(0.5);
        group.set_max_width_chars(12);
        content.append(&group);
        let status = label("", 0, "dim-label");
        status.set_xalign(0.5);
        status.set_max_width_chars(12);
        status.add_css_class("caption");
        content.append(&status);
        let fader = Fader::new(
            source.kind == SourceKind::Device,
            &format!("{} source trim", source.name),
        );
        fader.widget.add_css_class("openwave-trim");
        fader
            .scale
            .set_widget_name(&format!("source-{}-trim", source.id));
        content.append(&fader.widget);
        let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
        fader.connect_changed(LevelMute::Independent, move |change| {
            if let Some(state) = weak.upgrade() {
                let command = match change {
                    FaderChange::Level { level, .. } => AppCommand::SetSourceLevel {
                        source: sid.clone(),
                        level,
                    },
                    FaderChange::Mute { .. } => AppCommand::ToggleSourceMute {
                        source: sid.clone(),
                    },
                };
                (state.submit)(command);
            }
        });
        let meter = meter(-1, 6);
        meter.set_hexpand(true);
        content.append(&meter);
        let sends = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        sends.set_homogeneous(true);
        sends.set_vexpand(true);
        sends.set_halign(gtk::Align::Center);
        sends.add_css_class("openwave-sends");
        content.append(&sends);
        let fx_button = gtk::MenuButton::builder()
            .label("FX")
            .tooltip_text("Effects: low cut, gate, compressor, EQ, delay")
            .build();
        fx_button.add_css_class("openwave-fx");
        content.append(&fx_button);
        let fx = if source.kind == SourceKind::Device {
            let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
            let (calibration_source, calibration_state) = (source.id.clone(), Rc::downgrade(self));
            let fx = FxControls::new(
                move |settings| {
                    if let Some(state) = weak.upgrade() {
                        (state.submit)(AppCommand::SetFx {
                            source: sid.clone(),
                            settings,
                            timing: EditTiming::Debounced,
                        });
                    }
                },
                move || {
                    if let Some(state) = calibration_state.upgrade() {
                        (state.submit)(AppCommand::StartCalibration {
                            source: calibration_source.clone(),
                        });
                    }
                },
            );
            fx_button.set_popover(Some(&fx.popover));
            Some(fx)
        } else {
            reserve(&fx_button, false);
            None
        };
        let pop = gtk::Popover::new();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
        padding(&body, 8, 8);
        pop.set_child(Some(&body));
        menu.set_popover(Some(&pop));
        let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
        menu_button(&pop, &body, "Edit source…", move || {
            if let Some(state) = weak.upgrade() {
                if let Some(parent) = parent(&state.strips) {
                    dialogs::edit_source(
                        &parent,
                        &sid,
                        state.latest.borrow().clone(),
                        state.icons.clone(),
                        state.submit.clone(),
                    );
                }
            }
        });
        for (text, delta) in [("Move left", -1), ("Move right", 1)] {
            let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
            menu_button(&pop, &body, text, move || {
                if let Some(state) = weak.upgrade() {
                    state.move_source(&sid, delta);
                }
            });
        }
        let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
        let leave = menu_button(&pop, &body, "Leave group", move || {
            if let Some(state) = weak.upgrade() {
                (state.submit)(AppCommand::LeaveGroup {
                    source: sid.clone(),
                });
            }
        });
        let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
        let remove = menu_button(&pop, &body, "Remove source", move || {
            if let Some(state) = weak.upgrade() {
                if let Some(parent) = parent(&state.strips) {
                    dialogs::remove_source(
                        &parent,
                        &sid,
                        state.latest.borrow().clone(),
                        state.submit.clone(),
                    );
                }
            }
        });
        remove.add_css_class("error");
        self.drag_source(&widget, &source.id);
        SourceRow {
            widget,
            icon,
            title,
            group,
            status,
            switch,
            remove,
            leave,
            fader,
            meter,
            fx,
            meter_key: format!("src:{}", source.id),
            sends,
        }
    }
    fn build_header(self: &Rc<Self>, mix: &Mix) -> (gtk::Box, MixHeader) {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.add_css_class("openwave-mix-header");
        widget.add_css_class("openwave-strip");
        widget.add_css_class("card");
        let accent = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        accent.add_css_class("openwave-mix-accent");
        widget.append(&accent);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
        padding(&column, 10, 8);
        column.set_vexpand(true);
        widget.append(&column);
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        column.append(&inner);
        let icon = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        icon.add_css_class("openwave-mix-icon");
        icon.set_hexpand(true);
        icon.set_halign(gtk::Align::Start);
        icon.append(&self.icons.image(&mix.icon_name, 22));
        inner.append(&icon);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        column.append(&text);
        let title = label(&mix.name, 0, "heading");
        title.set_max_width_chars(12);
        text.append(&title);
        let subtitle = label(&mix.subtitle, 0, "caption");
        subtitle.set_max_width_chars(12);
        subtitle.add_css_class("dim-label");
        text.append(&subtitle);
        let output = label("", 0, "caption");
        output.set_max_width_chars(12);
        output.add_css_class("openwave-mix-output");
        text.append(&output);
        let console = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        console.set_vexpand(true);
        console.set_halign(gtk::Align::Center);
        column.append(&console);
        let fader = Fader::vertical(false, &format!("{} master volume", mix.name));
        fader.widget.set_vexpand(true);
        fader
            .scale
            .set_widget_name(&format!("mix-{}-master", mix.id));
        console.append(&fader.widget);
        let (mid, weak) = (mix.id.clone(), Rc::downgrade(self));
        fader.connect_changed(LevelMute::Independent, move |change| {
            if let Some(state) = weak.upgrade() {
                let (FaderChange::Level { level, muted } | FaderChange::Mute { level, muted }) =
                    change;
                (state.submit)(AppCommand::SetMaster {
                    mix: mid.clone(),
                    level,
                    muted,
                });
            }
        });
        let meter = vertical_meter();
        meter.set_margin_top(24);
        meter.set_margin_bottom(44);
        console.append(&meter);
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text(format!("{} output, rename, delete", mix.name))
            .build();
        menu.set_widget_name(&format!("mix-{}-menu", mix.id));
        menu.add_css_class("flat");
        inner.append(&menu);
        menu.update_property(&[gtk::accessible::Property::Label(&format!(
            "{} output",
            mix.name
        ))]);
        let pop = gtk::Popover::new();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        padding(&body, 8, 8);
        body.set_size_request(272, -1);
        pop.set_child(Some(&body));
        menu.set_popover(Some(&pop));
        body.append(&label("Output", 20, "heading"));
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(260)
            .build();
        body.append(&scroll);
        let output_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .build();
        output_list.add_css_class("boxed-list");
        scroll.set_child(Some(&output_list));
        let output_names: Rc<RefCell<Vec<String>>> = Rc::default();
        let names = output_names.clone();
        let (mid, weak, popup) = (mix.id.clone(), Rc::downgrade(self), pop.downgrade());
        output_list.connect_row_selected(move |_, row| {
            if let (Some(state), Some(row)) = (weak.upgrade(), row) {
                if state.updating.get() {
                    return;
                }
                if let Some(choice) = names.borrow().get(row.index() as usize) {
                    if choice != state.latest.borrow().desired.matrix.output(&mid) {
                        (state.submit)(AppCommand::SetOutput {
                            mix: mid.clone(),
                            choice: choice.clone(),
                        });
                        if let Some(pop) = popup.upgrade() {
                            pop.popdown();
                        }
                    }
                }
            }
        });
        let published = gtk::Label::builder()
            .label(format!(
                "Published input: {}\nopenwave_capture_{}",
                mix.description, mix.id
            ))
            .wrap(true)
            .xalign(0.0)
            .selectable(true)
            .build();
        published.add_css_class("caption");
        published.add_css_class("dim-label");
        body.append(&published);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let (mid, weak) = (mix.id.clone(), Rc::downgrade(self));
        menu_button(&pop, &body, "Rename Mix…", move || {
            if let Some(state) = weak.upgrade() {
                if let Some(parent) = parent(&state.strips) {
                    dialogs::edit_mix(
                        &parent,
                        &mid,
                        state.latest.borrow().clone(),
                        state.icons.clone(),
                        state.submit.clone(),
                    );
                }
            }
        });
        for (title, delta) in [("Move left", -1), ("Move right", 1)] {
            let (mid, weak) = (mix.id.clone(), Rc::downgrade(self));
            menu_button(&pop, &body, title, move || {
                if let Some(state) = weak.upgrade() {
                    let mut order: Vec<_> = state
                        .latest
                        .borrow()
                        .desired
                        .mixes
                        .keys()
                        .cloned()
                        .collect();
                    if shift(&mut order, &mid, delta) {
                        (state.submit)(AppCommand::OrderMixes { order });
                    }
                }
            });
        }
        let (mid, weak) = (mix.id.clone(), Rc::downgrade(self));
        let remove = menu_button(&pop, &body, "Delete Mix", move || {
            if let Some(state) = weak.upgrade() {
                if let Some(parent) = parent(&state.strips) {
                    dialogs::remove_mix(
                        &parent,
                        &mid,
                        state.latest.borrow().clone(),
                        state.submit.clone(),
                    );
                }
            }
        });
        remove.add_css_class("error");
        let delete_hint = gtk::Label::builder()
            .label("OpenWave needs at least one mix.")
            .wrap(true)
            .xalign(0.0)
            .build();
        delete_hint.add_css_class("caption");
        delete_hint.add_css_class("dim-label");
        body.append(&delete_hint);
        (
            widget,
            MixHeader {
                icon,
                title,
                subtitle,
                output,
                fader,
                meter,
                output_list,
                output_names,
                output_entries: RefCell::new(Vec::new()),
                menu,
                remove,
                delete_hint,
                meter_key: format!("mix:{}", mix.id),
            },
        )
    }
    fn render_data(&self, snapshot: &AppSnapshot, previous: &AppSnapshot) {
        let claims = claim_streams(&snapshot.desired.sources, &snapshot.streams);
        for (id, row) in self.rows.borrow().iter() {
            if let Some(source) = snapshot.desired.sources.get(id) {
                row.title.set_label(&source.name);
                row.title.set_tooltip_text(Some(&source.name));
                let trim_label = format!("{} source trim", source.name);
                row.fader.scale.set_tooltip_text(Some(&trim_label));
                row.fader
                    .scale
                    .update_property(&[gtk::accessible::Property::Label(&trim_label)]);
                if previous
                    .desired
                    .sources
                    .get(id)
                    .is_some_and(|old| old.icon_name != source.icon_name)
                {
                    while let Some(child) = row.icon.first_child() {
                        row.icon.remove(&child);
                    }
                    row.icon.append(&self.icons.image(&source.icon_name, 26));
                }
                row.group.set_label(&source.group);
                row.group.set_visible(!source.group.is_empty());
                reserve(&row.switch, !source.group.is_empty());
                row.leave.set_sensitive(!source.group.is_empty());
                row.group.set_tooltip_text(Some(&format!(
                    "Only one source in “{}” is live at a time",
                    source.group
                )));
                row.fader.render(source.level, source.muted);
                css(&row.widget, "openwave-muted", source.muted);
                let available = source.kind != SourceKind::Device
                    || snapshot
                        .captures
                        .iter()
                        .any(|capture| capture.node_name == source.node_name);
                let waiting =
                    source.kind == SourceKind::App && claims.get(id).is_none_or(Vec::is_empty);
                row.status.set_label(if !available {
                    "Capture device not connected"
                } else if waiting {
                    "Waiting for audio"
                } else {
                    ""
                });
                row.status.set_visible(!available || waiting);
                css(&row.widget, "openwave-source-waiting", waiting);
                css(&row.title, "dim-label", !available);
                row.remove.set_sensitive(!source.protected || !available);
                row.remove.set_tooltip_text(Some(if source.protected {
                    "Remove disconnected device"
                } else {
                    "Remove source"
                }));
                if let Some(fx) = &row.fx {
                    fx.render(
                        snapshot
                            .pending_fx
                            .get(id)
                            .or(source.fx.as_ref())
                            .cloned()
                            .unwrap_or_default(),
                    );
                }
            }
        }
        for ((sid, mid), cell) in self.cells.borrow().iter() {
            let key = format!("{sid}.{mid}");
            let committed = snapshot.desired.matrix.cells.get(&key);
            if let Some(level) = snapshot.pending_cells.get(&key).or(committed) {
                cell.render(level.volume, level.muted || level.volume == 0.0);
            } else {
                cell.render(0.0, true);
            }
        }
        for (id, header) in self.headers.borrow().iter() {
            if let Some(mix) = snapshot.desired.mixes.get(id) {
                header.title.set_label(&mix.name);
                header.title.set_tooltip_text(Some(&mix.name));
                // An empty subtitle still holds its line, so every header's
                // fader and meter sit at the same height across the row.
                header.subtitle.set_label(&mix.subtitle);
                for caption in self.send_captions.borrow().get(id).into_iter().flatten() {
                    caption.set_label(short_name(&mix.name));
                    caption.set_tooltip_text(Some(&mix.name));
                }
                let master_label = format!("{} master volume", mix.name);
                header.fader.scale.set_tooltip_text(Some(&master_label));
                header
                    .fader
                    .scale
                    .update_property(&[gtk::accessible::Property::Label(&master_label)]);
                header
                    .menu
                    .update_property(&[gtk::accessible::Property::Label(&format!(
                        "{} output",
                        mix.name
                    ))]);
                header
                    .menu
                    .set_tooltip_text(Some(&format!("{} output, rename, delete", mix.name)));
                if previous
                    .desired
                    .mixes
                    .get(id)
                    .is_some_and(|old| old.icon_name != mix.icon_name)
                {
                    while let Some(child) = header.icon.first_child() {
                        header.icon.remove(&child);
                    }
                    header.icon.append(&self.icons.image(&mix.icon_name, 22));
                }
                let master = snapshot.desired.matrix.volumes.get(id);
                header.fader.render(
                    master.map(|m| m.volume).unwrap_or(1.0),
                    master.is_some_and(|m| m.muted),
                );
                header
                    .remove
                    .set_sensitive(snapshot.desired.mixes.len() > 1);
                header
                    .delete_hint
                    .set_visible(snapshot.desired.mixes.len() <= 1);
                let current = snapshot.desired.matrix.output(id);
                let resolved = resolve_output(
                    current,
                    &snapshot.outputs,
                    snapshot.default_output.as_deref(),
                );
                let description = match &resolved {
                    Ok(OutputDecision::Monitor(output)) => output.name.as_str(),
                    _ if current == "none" => "Not monitored",
                    _ => "No output",
                };
                let fed = snapshot.desired.sources.iter().any(|(sid, source)| {
                    let key = format!("{sid}.{id}");
                    !source.muted
                        && source.level > 0.0
                        && snapshot
                            .pending_cells
                            .get(&key)
                            .or(snapshot.desired.matrix.cells.get(&key))
                            .is_some_and(|cell| !cell.muted && cell.volume > 0.0)
                });
                header.output.set_label(if fed {
                    description
                } else {
                    "No sources routed"
                });
                header.output.set_tooltip_text(Some(if fed {
                    description
                } else {
                    "Every source is at zero or muted for this mix. Raise a slider in this column."
                }));
                let auto = if current == "auto" {
                    match &resolved {
                        Ok(OutputDecision::Monitor(output)) => {
                            format!("Automatic — {}", output.name)
                        }
                        _ => "Automatic".into(),
                    }
                } else {
                    "Automatic".into()
                };
                let mut choices = vec![
                    ("auto".to_owned(), auto),
                    ("none".to_owned(), "Not monitored".to_owned()),
                ];
                choices.extend(
                    snapshot
                        .outputs
                        .iter()
                        .filter(|output| eligible_output(output))
                        .map(|output| (output.node_name.clone(), output.name.clone())),
                );
                if !choices.iter().any(|(name, _)| name == current) {
                    choices.push((current.into(), format!("{current} (unavailable)")));
                }
                if *header.output_entries.borrow() != choices {
                    while let Some(child) = header.output_list.first_child() {
                        header.output_list.remove(&child);
                    }
                    *header.output_names.borrow_mut() =
                        choices.iter().map(|(name, _)| name.clone()).collect();
                    for (index, (name, title)) in choices.iter().enumerate() {
                        let row = gtk::ListBoxRow::new();
                        let label = label(title, 28, "");
                        padding(&label, 12, 8);
                        label.set_tooltip_text(Some(name));
                        row.set_child(Some(&label));
                        header.output_list.append(&row);
                        row.update_property(&[gtk::accessible::Property::Label(title)]);
                        row.set_widget_name(&format!("mix-{id}-output-{index}"));
                    }
                    *header.output_entries.borrow_mut() = choices;
                }
                if let Some(index) = header
                    .output_names
                    .borrow()
                    .iter()
                    .position(|name| name == current)
                {
                    header
                        .output_list
                        .select_row(header.output_list.row_at_index(index as i32).as_ref());
                }
            }
        }
    }
    fn move_source(&self, source: &SourceId, delta: i32) {
        let mut order: Vec<_> = self
            .latest
            .borrow()
            .desired
            .sources
            .keys()
            .cloned()
            .collect();
        if shift(&mut order, source, delta) {
            (self.submit)(AppCommand::OrderSources { order });
        }
    }
    fn drag_source(self: &Rc<Self>, widget: &gtk::Box, source: &SourceId) {
        let drag = gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::MOVE);
        let id = source.to_string();
        drag.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&id.to_value())));
        let weak = widget.downgrade();
        drag.connect_drag_begin(move |_, drag| {
            if let Some(widget) = weak.upgrade() {
                let paintable = gtk::WidgetPaintable::new(Some(&widget));
                let picture = gtk::Picture::for_paintable(&paintable);
                picture.set_size_request(widget.width().max(120), widget.height().max(240));
                gtk::DragIcon::for_drag(drag).set_child(Some(&picture));
                widget.set_opacity(0.35);
            }
        });
        let weak = widget.downgrade();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(widget) = weak.upgrade() {
                widget.set_opacity(1.0);
            }
        });
        let weak = widget.downgrade();
        drag.connect_drag_cancel(move |_, _, _| {
            if let Some(widget) = weak.upgrade() {
                widget.set_opacity(1.0);
            }
            false
        });
        widget.add_controller(drag);
        let drop = gtk::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
        let weak = widget.downgrade();
        drop.connect_motion(move |_, x, _| {
            if let Some(widget) = weak.upgrade() {
                let grouping = grouping(&widget, x);
                css(&widget, "openwave-drop-group", grouping);
                css(&widget, "openwave-drop-target", !grouping);
            }
            gdk::DragAction::MOVE
        });
        let weak = widget.downgrade();
        drop.connect_leave(move |_| {
            if let Some(widget) = weak.upgrade() {
                clear_drop(&widget);
            }
        });
        let (target, state, weak_widget) =
            (source.clone(), Rc::downgrade(self), widget.downgrade());
        drop.connect_drop(move |_, value, x, _| {
            let (Some(state), Some(widget), Ok(value)) = (
                state.upgrade(),
                weak_widget.upgrade(),
                value.get::<String>(),
            ) else {
                return false;
            };
            clear_drop(&widget);
            let Ok(dragged) = SourceId::new(value) else {
                return false;
            };
            if dragged == target || !state.latest.borrow().desired.sources.contains_key(&dragged) {
                return false;
            }
            let command = if grouping(&widget, x) {
                AppCommand::JoinGroup {
                    source: dragged,
                    target: target.clone(),
                }
            } else {
                let mut order: Vec<_> = state
                    .latest
                    .borrow()
                    .desired
                    .sources
                    .keys()
                    .cloned()
                    .collect();
                let Some(target_index) = order.iter().position(|id| id == &target) else {
                    return false;
                };
                order.retain(|id| id != &dragged);
                order.insert(target_index.min(order.len()), dragged);
                AppCommand::OrderSources { order }
            };
            let submit = state.submit.clone();
            glib::idle_add_local_once(move || submit(command));
            true
        });
        widget.add_controller(drop);
    }
}
fn shift<T: PartialEq>(order: &mut Vec<T>, id: &T, delta: i32) -> bool {
    let Some(index) = order.iter().position(|value| value == id) else {
        return false;
    };
    let destination = (index as i32 + delta).clamp(0, order.len() as i32 - 1) as usize;
    if index == destination {
        return false;
    }
    let value = order.remove(index);
    order.insert(destination, value);
    true
}
fn grouping(widget: &gtk::Box, x: f64) -> bool {
    let width = widget.width().max(64) as f64;
    x >= width * 0.28 && x <= width * 0.72
}
fn clear_drop(widget: &gtk::Box) {
    widget.remove_css_class("openwave-drop-group");
    widget.remove_css_class("openwave-drop-target");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::{Rig, icons};

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn paired_master_edits_preserve_level_and_mute() {
        adw::init().expect("private GTK display");
        for mute_first in [false, true] {
            let rig = Rig::new(
                serde_json::json!({
                    "volumes": {"personal": {"volume": 1.0, "muted": false}}
                }),
                vec![],
            );
            let view = MatrixView::new(icons(), rig.submitter());
            let initial = rig.snapshot();
            view.render(initial.clone());
            let personal = MixId::new("personal").unwrap();
            let fader = view
                .state
                .headers
                .borrow()
                .get(&personal)
                .unwrap()
                .fader
                .clone();
            assert_eq!((fader.scale.value(), fader.mute.is_active()), (1.0, false));
            if mute_first {
                fader.mute.set_active(true);
                let mut poll = (*initial).clone();
                poll.outputs = Arc::new((*poll.outputs).clone());
                view.render(Arc::new(poll));
                assert!(fader.mute.is_active());
                fader.scale.set_value(0.25);
            } else {
                fader.scale.set_value(0.25);
                let mut poll = (*initial).clone();
                poll.outputs = Arc::new((*poll.outputs).clone());
                view.render(Arc::new(poll));
                assert_eq!(fader.scale.value(), 0.25);
                fader.mute.set_active(true);
            }
            rig.finish_submissions();
            let snapshot = rig.snapshot();
            let master = snapshot.desired.matrix.volumes.get(&personal).unwrap();
            assert_eq!(
                (master.volume, master.muted),
                (0.25, true),
                "mute_first={mute_first}"
            );
        }
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn strip_faders_are_vertical_with_a_usable_throw() {
        adw::init().expect("private GTK display");
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let view = MatrixView::new(icons(), rig.submitter());
        view.render(rig.snapshot());
        let height = |w: &gtk::Widget| w.measure(gtk::Orientation::Vertical, -1).0;
        let headers = view.state.headers.borrow();
        assert!(!headers.is_empty());
        for (id, header) in headers.iter() {
            let scale = &header.fader.scale;
            assert_eq!(scale.orientation(), gtk::Orientation::Vertical, "{id}");
            assert!(scale.is_inverted(), "{id} master must rise upwards");
            let throw = height(scale.upcast_ref());
            assert!(throw >= 140, "{id} master fader {throw}px");
        }
        for ((source, mix), cell) in view.state.cells.borrow().iter() {
            let throw = height(cell.scale.upcast_ref());
            assert!(throw >= 140, "{source}->{mix} send fader {throw}px");
        }
    }
}
