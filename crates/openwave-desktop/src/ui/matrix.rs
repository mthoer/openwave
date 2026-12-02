use super::{
    components::{
        fader::{Fader, FaderChange, LevelMute},
        fx::FxControls,
    },
    dialogs, mixes,
};
use crate::{
    Submit,
    i18n::{tr, trf},
    icons::Icons,
};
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
        let add_source = add_tile(tr("Add Source"), "openwave-add-source", false);
        let add_mix = add_tile(tr("Add Mix"), "openwave-add-mix", true);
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
        let cell = Fader::vertical(
            false,
            &trf(
                "{source} send to {mix}",
                &[("source", &source), ("mix", &mix.id)],
            ),
        );
        cell.widget.add_css_class("openwave-mix-cell");
        cell.widget.set_vexpand(true);
        cell.scale
            .set_widget_name(&format!("send-{source}-{}", mix.id));
        column.append(&cell.widget);
        let caption = label(short_name(mixes::name(mix)), 0, "openwave-send-caption");
        caption.set_xalign(0.5);
        caption.set_max_width_chars(8);
        caption.set_tooltip_text(Some(mixes::name(mix)));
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
        handle.set_tooltip_text(Some(tr(
            "Drag the middle onto another strip to group; its edges to reorder",
        )));
        handle.set_hexpand(true);
        handle.set_halign(gtk::Align::Start);
        top.append(&handle);
        let switch = button(
            &self.icons,
            "mail-send-receive-symbolic",
            tr("Switch to this source"),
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
            .tooltip_text(tr("Edit, order, group or remove"))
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
            &trf("{source} source trim", &[("source", &source.name)]),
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
            .label(tr("FX"))
            .tooltip_text(tr("Effects: low cut, gate, compressor, EQ, delay"))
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
        menu_button(&pop, &body, tr("Edit source…"), move || {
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
        for (text, delta) in [(tr("Move left"), -1), (tr("Move right"), 1)] {
            let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
            menu_button(&pop, &body, text, move || {
                if let Some(state) = weak.upgrade() {
                    state.move_source(&sid, delta);
                }
            });
        }
        let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
        let leave = menu_button(&pop, &body, tr("Leave group"), move || {
            if let Some(state) = weak.upgrade() {
                (state.submit)(AppCommand::LeaveGroup {
                    source: sid.clone(),
                });
            }
        });
        let (sid, weak) = (source.id.clone(), Rc::downgrade(self));
        let remove = menu_button(&pop, &body, tr("Remove source"), move || {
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
        let title = label(mixes::name(mix), 0, "heading");
        title.set_max_width_chars(12);
        text.append(&title);
        let subtitle = label(mixes::subtitle(mix), 0, "caption");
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
        let fader = Fader::vertical(
            false,
            &trf("{mix} master volume", &[("mix", &mixes::name(mix))]),
        );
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
            .tooltip_text(trf(
                "{mix} output, rename, delete",
                &[("mix", &mixes::name(mix))],
            ))
            .build();
        menu.set_widget_name(&format!("mix-{}-menu", mix.id));
        menu.add_css_class("flat");
        inner.append(&menu);
        menu.update_property(&[gtk::accessible::Property::Label(&trf(
            "{mix} output",
            &[("mix", &mixes::name(mix))],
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
            .label(trf(
                "Published input: {input}
openwave_capture_{mix}",
                &[("input", &mix.description), ("mix", &mix.id)],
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
        menu_button(&pop, &body, tr("Rename Mix…"), move || {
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
        for (title, delta) in [(tr("Move left"), -1), (tr("Move right"), 1)] {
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
        let remove = menu_button(&pop, &body, tr("Delete Mix"), move || {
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
            .label(tr("OpenWave needs at least one mix."))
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
                let trim_label = trf("{source} source trim", &[("source", &source.name)]);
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
                row.group.set_tooltip_text(Some(&trf(
                    "Only one source in “{group}” is live at a time",
                    &[("group", &source.group)],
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
                    tr("Capture device not connected")
                } else if waiting {
                    tr("Waiting for audio")
                } else {
                    ""
                });
                row.status.set_visible(!available || waiting);
                css(&row.widget, "openwave-source-waiting", waiting);
                css(&row.title, "dim-label", !available);
                row.remove.set_sensitive(!source.protected || !available);
                row.remove.set_tooltip_text(Some(if source.protected {
                    tr("Remove disconnected device")
                } else {
                    tr("Remove source")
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
                header.title.set_label(mixes::name(mix));
                header.title.set_tooltip_text(Some(mixes::name(mix)));
                // An empty subtitle still holds its line, so every header's
                // fader and meter sit at the same height across the row.
                header.subtitle.set_label(mixes::subtitle(mix));
                for caption in self.send_captions.borrow().get(id).into_iter().flatten() {
                    caption.set_label(short_name(mixes::name(mix)));
                    caption.set_tooltip_text(Some(mixes::name(mix)));
                }
                let master_label = trf("{mix} master volume", &[("mix", &mixes::name(mix))]);
                header.fader.scale.set_tooltip_text(Some(&master_label));
                header
                    .fader
                    .scale
                    .update_property(&[gtk::accessible::Property::Label(&master_label)]);
                header
                    .menu
                    .update_property(&[gtk::accessible::Property::Label(&trf(
                        "{mix} output",
                        &[("mix", &mixes::name(mix))],
                    ))]);
                header.menu.set_tooltip_text(Some(&trf(
                    "{mix} output, rename, delete",
                    &[("mix", &mixes::name(mix))],
                )));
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
                    _ if current == "none" => tr("Not monitored"),
                    _ => tr("No output"),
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
                    tr("No sources routed")
                });
                header.output.set_tooltip_text(Some(if fed {
                    description
                } else {
                    tr("Every source is at zero or muted for this mix. Raise a slider in this column.")
                }));
                let auto = if current == "auto" {
                    match &resolved {
                        Ok(OutputDecision::Monitor(output)) => {
                            trf("Automatic — {output}", &[("output", &output.name)])
                        }
                        _ => tr("Automatic").into(),
                    }
                } else {
                    tr("Automatic").into()
                };
                let mut choices = vec![
                    ("auto".to_owned(), auto),
                    ("none".to_owned(), tr("Not monitored").to_owned()),
                ];
                choices.extend(
                    snapshot
                        .outputs
                        .iter()
                        .filter(|output| eligible_output(output))
                        .map(|output| (output.node_name.clone(), output.name.clone())),
                );
                if !choices.iter().any(|(name, _)| name == current) {
                    choices.push((
                        current.into(),
                        trf("{output} (unavailable)", &[("output", &current)]),
                    ));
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
                gtk::DragIcon::for_drag(drag).set_child(Some(&drag_preview(&widget))); // LCOV_EXCL_LINE: a drag begins only from compositor pointer input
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
/// A live picture of the strip being dragged, at least strip-sized.
fn drag_preview(widget: &gtk::Box) -> gtk::Picture {
    let picture = gtk::Picture::for_paintable(&gtk::WidgetPaintable::new(Some(widget)));
    picture.set_size_request(widget.width().max(120), widget.height().max(240));
    picture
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
    use crate::ui::test_support::{Rig, descendants, icons};
    use std::time::{Duration, Instant};

    fn settle() {
        while glib::MainContext::default().iteration(false) {}
    }
    #[track_caller]
    fn wait_for(rig: &Rig, done: impl Fn(&AppSnapshot) -> bool) -> Arc<AppSnapshot> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            settle();
            rig.finish_submissions();
            let snapshot = rig.snapshot();
            if done(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "matrix fixture deadline");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn strip_button(view: &MatrixView, source: &str, label: &'static str) -> gtk::Button {
        let rows = view.state.rows.borrow();
        let row = &rows[&SourceId::new(source).unwrap()];
        descendants::<gtk::Button>(&row.widget)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(tr(label)))
            .unwrap_or_else(|| panic!("{source} has no {label} button"))
    }
    /// Asserts that a new dialog now lies on top. Dialogs stack, and the
    /// test never depends on closing one: libadwaita 1.5 keeps a closed dialog
    /// listed as visible on a virtual display.
    fn opened(window: &adw::Window, last: &mut Option<adw::Dialog>, what: &str) {
        settle();
        let top = window.visible_dialog();
        assert!(top.is_some() && top != *last, "{what} dialog did not open");
        *last = top;
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn effects_mix_menu_and_output_choice_submit_their_commands() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let sent = Rc::new(RefCell::new(Vec::<AppCommand>::new()));
        let log = sent.clone();
        let view = MatrixView::new(
            icons(),
            Rc::new(move |command| log.borrow_mut().push(command)),
        );
        let window = adw::Window::new();
        window.set_content(Some(&view.widget));
        window.present();
        let mut snapshot = (*rig.snapshot()).clone();
        let mut desired = (*snapshot.desired).clone();
        let mic: Source = serde_json::from_value(serde_json::json!({
            "id": "mic", "kind": "device", "name": "Wave XLR", "icon_name": "audio-input-microphone-symbolic",
            "match_app_names": [], "node_name": "alsa_input.wave", "level": 1.0, "muted": false,
            "protected": false, "group": ""
        }))
        .unwrap();
        desired.sources.insert(mic.id.clone(), mic.clone());
        snapshot.desired = Arc::new(desired);
        view.render(Arc::new(snapshot));
        let settle = || while glib::MainContext::default().iteration(false) {};
        let take = || std::mem::take(&mut *sent.borrow_mut());
        settle();
        take();

        // A device strip carries effects and calibration.
        let popover = view.state.rows.borrow()[&mic.id]
            .fx
            .as_ref()
            .expect("device effects")
            .popover
            .clone();
        descendants::<gtk::Switch>(&popover)
            .last()
            .unwrap()
            .set_active(true);
        // Which control is covered by the effects panel's own test; the strip
        // forwards any change for its source, debounced.
        assert!(matches!(
            take().as_slice(),
            [AppCommand::SetFx { source, settings, timing: EditTiming::Debounced }]
                if *source == mic.id && *settings != openwave_core::effects::FxSettings::default()
        ));
        descendants::<gtk::Button>(&popover)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(tr("Auto-calibrate microphone")))
            .unwrap()
            .emit_clicked();
        settle();
        assert!(matches!(
            take().as_slice(),
            [AppCommand::StartCalibration { source }] if *source == mic.id
        ));

        // The mix menu reorders mixes, but not past either end.
        let personal = MixId::new("personal").unwrap();
        let menu = view.state.headers.borrow()[&personal]
            .menu
            .popover()
            .unwrap();
        let entry = |label: &str| {
            descendants::<gtk::Button>(&menu)
                .into_iter()
                .find(|button| button.label().as_deref() == Some(label))
                .unwrap()
        };
        entry(tr("Move left")).emit_clicked();
        settle();
        assert!(take().is_empty(), "the first mix cannot move left");
        entry(tr("Move right")).emit_clicked();
        settle();
        assert!(matches!(
            take().as_slice(),
            [AppCommand::OrderMixes { order }] if order.get(1) == Some(&personal)
        ));

        // Choosing another output sends it; the current one sends nothing.
        let list = view.state.headers.borrow()[&personal].output_list.clone();
        list.select_row(list.row_at_index(1).as_ref());
        assert!(matches!(
            take().as_slice(),
            [AppCommand::SetOutput { mix, choice }] if *mix == personal && choice == "none"
        ));
        list.select_row(list.row_at_index(0).as_ref());
        assert!(take().is_empty(), "the current output is not resent");
        window.destroy();
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn strips_and_masters_describe_devices_and_outputs() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let view = MatrixView::new(icons(), rig.submitter());
        let mut snapshot = (*rig.snapshot()).clone();
        let mut desired = (*snapshot.desired).clone();
        let mic: Source = serde_json::from_value(serde_json::json!({
            "id": "mic", "kind": "device", "name": "Wave XLR", "icon_name": "audio-input-microphone-symbolic",
            "match_app_names": [], "node_name": "alsa_input.usb-Elgato_Systems_Elgato_Wave_XLR_X-00.mono-fallback",
            "level": 1.0, "muted": false, "protected": true, "group": ""
        }))
        .unwrap();
        desired.sources.insert(mic.id.clone(), mic.clone());
        let (personal, chat) = (MixId::new("personal").unwrap(), MixId::new("chat").unwrap());
        desired
            .matrix
            .outputs
            .insert(personal.clone(), "auto".into());
        desired
            .matrix
            .outputs
            .insert(chat.clone(), "gone_sink".into());
        snapshot.desired = Arc::new(desired);
        snapshot.outputs = Arc::new(vec![OutputSnapshot {
            identity: NodeIdentity {
                server_cookie: 1,
                object_serial: "70".into(),
            },
            node_id: 70,
            node_name: "speakers".into(),
            name: "Speakers".into(),
            priority: 1000,
            is_wave: false,
            properties: Default::default(),
        }]);
        snapshot.default_output = Some("speakers".into());
        view.render(Arc::new(snapshot));

        let rows = view.state.rows.borrow();
        let row = &rows[&mic.id];
        assert_eq!(row.status.label(), tr("Capture device not connected"));
        assert_eq!(
            row.remove.tooltip_text().as_deref(),
            Some(tr("Remove disconnected device"))
        );
        assert!(
            row.remove.is_sensitive(),
            "a disconnected protected row can go"
        );
        let headers = view.state.headers.borrow();
        let entries = |mix: &MixId| headers[mix].output_entries.borrow().clone();
        assert!(entries(&personal).contains(&(
            "auto".into(),
            trf("Automatic — {output}", &[("output", &"Speakers")])
        )));
        assert!(entries(&chat).contains(&(
            "gone_sink".into(),
            trf("{output} (unavailable)", &[("output", &"gone_sink")])
        )));
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn channel_strips_send_every_gesture_as_its_command() {
        crate::ui::test_support::init_gtk();
        let app = |id: &str, muted: bool| {
            serde_json::json!({"id": id, "kind": "app", "name": id, "icon_name": "audio-x-generic-symbolic",
                "match_app_names": [format!("{id}-bin")], "node_name": "", "level": 1.0,
                "muted": muted, "protected": false, "group": "Play"})
        };
        let rig = Rig::with_sources(
            serde_json::json!({"game": app("game", false), "music": app("music", true)}),
            serde_json::json!({}),
            vec![],
        );
        let view = MatrixView::new(icons(), rig.submitter());
        let window = adw::Window::new();
        window.set_content(Some(&view.widget));
        window.present();
        view.render(rig.snapshot());
        let (game, music) = (
            SourceId::new("game").unwrap(),
            SourceId::new("music").unwrap(),
        );
        let personal = MixId::new("personal").unwrap();

        // One strip per source, one vertical send per mix, labelled by mix.
        assert_eq!(view.state.rows.borrow().len(), 2);
        assert_eq!(view.state.cells.borrow().len(), 6);
        let captions = view.state.send_captions.borrow()[&personal].clone();
        let personal_caption = short_name(tr("Personal Mix"));
        assert!(
            captions
                .iter()
                .all(|caption| caption.label() == personal_caption)
        );

        let send = view.state.cells.borrow()[&(game.clone(), personal.clone())].clone();
        send.scale.set_value(0.3);
        let snapshot = wait_for(&rig, |s| {
            s.desired
                .matrix
                .cells
                .get("game.personal")
                .is_some_and(|c| c.volume == 0.3)
        });
        view.render(snapshot);
        let trim = view.state.rows.borrow()[&game].fader.clone();
        trim.scale.set_value(0.5);
        wait_for(&rig, |s| s.desired.sources[&game].level == 0.5);
        trim.mute.set_active(true);
        let snapshot = wait_for(&rig, |s| s.desired.sources[&game].muted);
        view.render(snapshot);

        // A muted grouped source's switch unmutes it.
        view.state.rows.borrow()[&music].switch.emit_clicked();
        let snapshot = wait_for(&rig, |s| !s.desired.sources[&music].muted);
        view.render(snapshot);
        // A live member's switch hands the group to its next member.
        view.state.rows.borrow()[&music].switch.emit_clicked();
        let snapshot = wait_for(&rig, |s| {
            !s.desired.sources[&game].muted && s.desired.sources[&music].muted
        });
        view.render(snapshot);

        strip_button(&view, "game", "Move right").emit_clicked();
        let snapshot = wait_for(&rig, |s| s.desired.sources.keys().next() == Some(&music));
        view.render(snapshot);
        strip_button(&view, "game", "Move left").emit_clicked();
        let snapshot = wait_for(&rig, |s| s.desired.sources.keys().next() == Some(&game));
        view.render(snapshot);
        strip_button(&view, "music", "Leave group").emit_clicked();
        let snapshot = wait_for(&rig, |s| s.desired.sources[&music].group.is_empty());
        view.render(snapshot);

        let mut shown = None;
        strip_button(&view, "game", "Edit source…").emit_clicked();
        opened(&window, &mut shown, "Edit Source");
        strip_button(&view, "game", "Remove source").emit_clicked();
        opened(&window, &mut shown, "Remove Source");
        view.state.add_source.emit_clicked();
        opened(&window, &mut shown, "Add Source");
        view.state.add_mix.emit_clicked();
        opened(&window, &mut shown, "Add Mix");
        let master = |label: &'static str| {
            let headers = view.state.masters.clone();
            descendants::<gtk::Button>(&headers)
                .into_iter()
                .find(|button| button.label().as_deref() == Some(tr(label)))
                .unwrap_or_else(|| panic!("no {label} in the masters"))
        };
        master("Rename Mix…").emit_clicked();
        opened(&window, &mut shown, "Rename Mix");
        master("Delete Mix").emit_clicked();
        opened(&window, &mut shown, "Delete Mix");

        // Dropping on a strip's middle groups; on its edge it reorders.
        let target = view.state.rows.borrow()[&music].widget.clone();
        let drop = target
            .observe_controllers()
            .into_iter()
            .filter_map(|controller| controller.ok()?.downcast::<gtk::DropTarget>().ok())
            .next()
            .expect("strip drop target");
        let middle = f64::from(target.width()) / 2.0;
        let value = glib::BoxedValue("game".to_value());
        let _: gdk::DragAction = drop.emit_by_name("motion", &[&middle, &10.0]);
        let _: gdk::DragAction = drop.emit_by_name("motion", &[&1.0, &10.0]);
        drop.emit_by_name::<()>("leave", &[]);
        assert!(drop.emit_by_name::<bool>("drop", &[&value, &middle, &10.0]));
        let snapshot = wait_for(&rig, |s| {
            s.desired.sources[&game].group == s.desired.sources[&music].group
                && !s.desired.sources[&game].group.is_empty()
        });
        view.render(snapshot);
        let target = view.state.rows.borrow()[&music].widget.clone();
        let drop = target
            .observe_controllers()
            .into_iter()
            .filter_map(|controller| controller.ok()?.downcast::<gtk::DropTarget>().ok())
            .next()
            .unwrap();
        // At the edge, the dragged strip takes the target's place in the order.
        assert!(drop.emit_by_name::<bool>("drop", &[&value, &1.0, &10.0]));
        let snapshot = wait_for(&rig, |s| s.desired.sources.keys().next() == Some(&music));
        view.render(snapshot);
        assert!(
            !drop.emit_by_name::<bool>(
                "drop",
                &[&glib::BoxedValue("music".to_value()), &1.0, &10.0]
            ),
            "a strip cannot be dropped on itself"
        );
        assert!(
            !drop
                .emit_by_name::<bool>("drop", &[&glib::BoxedValue("gone".to_value()), &1.0, &10.0])
        );

        let preview = drag_preview(&target);
        let (width, height) = preview.size_request();
        assert!(width >= 120 && height >= 240);

        // Renaming a mix relabels the sends that feed it.
        let mut renamed = (*rig.snapshot()).clone();
        let mut desired = (*renamed.desired).clone();
        desired.mixes.get_mut(&personal).unwrap().name = "Monitor Mix".into();
        renamed.desired = Arc::new(desired);
        view.render(Arc::new(renamed));
        let captions = view.state.send_captions.borrow()[&personal].clone();
        assert!(captions.iter().all(|caption| caption.label() == "Monitor"));

        // A menu choice whose view is gone by the time it runs does nothing.
        let before = window.visible_dialog();
        assert_eq!(before, shown);
        strip_button(&view, "game", "Edit source…").emit_clicked();
        strip_button(&view, "game", "Remove source").emit_clicked();
        std::mem::drop(view);
        settle();
        assert_eq!(window.visible_dialog(), before, "no dialog opened");
        window.destroy();
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn paired_master_edits_preserve_level_and_mute() {
        crate::ui::test_support::init_gtk();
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
        crate::ui::test_support::init_gtk();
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
