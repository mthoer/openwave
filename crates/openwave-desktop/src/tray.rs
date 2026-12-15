use crate::{
    i18n::{tr, trf},
    icons::Icons,
};
use glib::{
    Variant,
    variant::{ObjectPath, StaticVariantType, ToVariant},
};
use openwave_core::{
    model::{AppSnapshot, Lifecycle, OperationError, OutputSnapshot, Result, UnitId},
    output_switch::{OutputSide, OutputSwitch},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
};

/// Menu item ids, in the order the menu lists them.
const OPEN: i32 = 1;
const MUTE: i32 = 2;
const SEPARATOR: i32 = 3;
const QUIT: i32 = 4;
const SWITCH_OUTPUT: i32 = 5;
const ITEMS: [i32; 5] = [OPEN, MUTE, SWITCH_OUTPUT, SEPARATOR, QUIT];

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/MenuBar";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

const ITEM_XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/>
<property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/>
<property name="Status" type="s" access="read"/>
<property name="IconName" type="s" access="read"/>
<property name="IconThemePath" type="s" access="read"/>
<property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
<property name="Menu" type="o" access="read"/>
<property name="ItemIsMenu" type="b" access="read"/>
<method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<signal name="NewIcon"/><signal name="NewToolTip"/>
<signal name="NewStatus"><arg name="status" type="s" direction="out"/></signal>
</interface></node>"#;

const MENU_XML: &str = r#"<node><interface name="com.canonical.dbusmenu">
<property name="Version" type="u" access="read"/>
<property name="TextDirection" type="s" access="read"/>
<property name="Status" type="s" access="read"/>
<property name="IconThemePath" type="as" access="read"/>
<method name="GetLayout">
<arg name="parentId" type="i" direction="in"/><arg name="recursionDepth" type="i" direction="in"/><arg name="propertyNames" type="as" direction="in"/>
<arg name="revision" type="u" direction="out"/><arg name="layout" type="(ia{sv}av)" direction="out"/>
</method>
<method name="GetGroupProperties"><arg name="ids" type="ai" direction="in"/><arg name="propertyNames" type="as" direction="in"/><arg name="properties" type="a(ia{sv})" direction="out"/></method>
<method name="GetProperty"><arg name="id" type="i" direction="in"/><arg name="name" type="s" direction="in"/><arg name="value" type="v" direction="out"/></method>
<method name="Event"><arg name="id" type="i" direction="in"/><arg name="eventId" type="s" direction="in"/><arg name="data" type="v" direction="in"/><arg name="timestamp" type="u" direction="in"/></method>
<method name="AboutToShow"><arg name="id" type="i" direction="in"/><arg name="needUpdate" type="b" direction="out"/></method>
<method name="AboutToShowGroup"><arg name="ids" type="ai" direction="in"/><arg name="updatesNeeded" type="ai" direction="out"/><arg name="idErrors" type="ai" direction="out"/></method>
<signal name="ItemsPropertiesUpdated"><arg name="updatedProps" type="a(ia{sv})" direction="out"/><arg name="removedProps" type="a(ias)" direction="out"/></signal>
<signal name="LayoutUpdated"><arg name="revision" type="u"/><arg name="parent" type="i"/></signal>
<signal name="ItemActivationRequested"><arg name="id" type="i"/><arg name="timestamp" type="u"/></signal>
</interface></node>"#;

type Properties = BTreeMap<String, Variant>;

pub struct TrayCallbacks {
    pub open: Rc<dyn Fn()>,
    pub toggle_mute: Rc<dyn Fn(UnitId)>,
    /// Runs commands such as the output switch through the app's controller.
    pub submit: crate::Submit,
    pub quit: Rc<dyn Fn()>,
    pub host_changed: Rc<dyn Fn(bool)>,
}

pub struct Tray {
    inner: Rc<Inner>,
}

struct Inner {
    connection: gio::DBusConnection,
    icons: Rc<Icons>,
    callbacks: TrayCallbacks,
    item_info: gio::DBusInterfaceInfo,
    menu_info: gio::DBusInterfaceInfo,
    menu_path: ObjectPath,
    state: RefCell<Presentation>,
    inputs: RefCell<Option<PresentationInputs>>,
    menu: RefCell<BTreeMap<i32, Properties>>,
    // gio 0.22 exposes two distinct WatcherId types under one root name.
    watch: RefCell<Option<Box<dyn FnOnce()>>>,
    signals: RefCell<Vec<gio::SignalSubscription>>,
    owner: RefCell<Option<String>>,
    exports: RefCell<Vec<gio::RegistrationId>>,
    active: Cell<bool>,
    known: Cell<bool>,
    stopped: Cell<bool>,
    generation: Cell<u64>,
    query: Cell<u64>,
}

#[derive(PartialEq, Eq)]
struct Presentation {
    icon: String,
    tooltip: String,
    label: String,
    selected: Option<UnitId>,
    enabled: bool,
    output_label: String,
    output_enabled: bool,
}

/// Keep meter-only snapshots allocation-free on the tray path.
struct PresentationInputs {
    units: Vec<(UnitId, Option<bool>, String)>,
    selected: Option<UnitId>,
    black: bool,
    writable: bool,
    outputs: Arc<Vec<OutputSnapshot>>,
    default_output: Option<String>,
    switch_choices: (String, String),
}

impl PresentationInputs {
    fn matches(&self, snapshot: &AppSnapshot) -> bool {
        self.selected == snapshot.selected_unit
            && self.black == (snapshot.preferences.tray_icon_color == "black")
            && self.writable
                == matches!(snapshot.lifecycle, Lifecycle::Starting | Lifecycle::Running)
            && Arc::ptr_eq(&self.outputs, &snapshot.outputs)
            && self.default_output == snapshot.default_output
            && self.switch_choices.0 == snapshot.preferences.headset_output
            && self.switch_choices.1 == snapshot.preferences.speaker_output
            && self.units.len() == snapshot.units.len()
            && self
                .units
                .iter()
                .zip(snapshot.units.iter())
                .all(|((id, mute, serial), unit)| {
                    *id == unit.id && *mute == unit.effective_mute() && *serial == unit.info.serial
                })
    }

    fn capture(snapshot: &AppSnapshot) -> Self {
        Self {
            units: snapshot
                .units
                .iter()
                .map(|unit| (unit.id, unit.effective_mute(), unit.info.serial.clone()))
                .collect(),
            selected: snapshot.selected_unit,
            black: snapshot.preferences.tray_icon_color == "black",
            writable: matches!(snapshot.lifecycle, Lifecycle::Starting | Lifecycle::Running),
            outputs: snapshot.outputs.clone(),
            default_output: snapshot.default_output.clone(),
            switch_choices: (
                snapshot.preferences.headset_output.clone(),
                snapshot.preferences.speaker_output.clone(),
            ),
        }
    }
}

impl Presentation {
    fn from_snapshot(snapshot: &AppSnapshot) -> Self {
        let selected = snapshot
            .selected_unit
            .and_then(|id| snapshot.units.iter().find(|unit| unit.id == id));
        let muted_count = snapshot
            .units
            .iter()
            .filter(|unit| unit.effective_mute() == Some(true))
            .count();
        let color = if snapshot.preferences.tray_icon_color == "black" {
            "black"
        } else {
            "white"
        };
        let icon = if muted_count > 0 {
            "openwave-red".into()
        } else {
            format!("openwave-{color}")
        };
        let (mut tooltip, label, enabled) = if let Some(unit) = selected {
            let profile = unit.id.profile.profile().display_name;
            let name = if unit.info.serial.is_empty() {
                format!("{profile} (USB {}:{})", unit.id.bus, unit.id.address)
            } else {
                format!("{profile} ({})", unit.info.serial)
            };
            let muted = unit.effective_mute();
            let detail = match muted {
                Some(true) => tr("Muted"),
                Some(false) => tr("Live"),
                None => tr("Status unavailable"),
            };
            (
                trf(
                    "Selected {device}: {state}",
                    &[("device", &name), ("state", &detail)],
                ),
                if muted == Some(true) {
                    trf("Unmute {device}", &[("device", &name)])
                } else {
                    trf("Mute {device}", &[("device", &name)])
                },
                muted.is_some(),
            )
        } else {
            (
                if snapshot.units.is_empty() {
                    tr("No device connected").into()
                } else {
                    tr("No device selected").into()
                },
                tr("Mute Mic (no device selected)").into(),
                false,
            )
        };
        let others = muted_count.saturating_sub(usize::from(
            selected.is_some_and(|unit| unit.effective_mute() == Some(true)),
        ));
        if others > 0 {
            let count: &[(&str, &dyn std::fmt::Display)] = &[("count", &others)];
            tooltip.push('\n');
            tooltip.push_str(&if others == 1 {
                trf("{count} other connected device is muted", count)
            } else {
                trf("{count} other connected devices are muted", count)
            });
        }
        let writable = matches!(snapshot.lifecycle, Lifecycle::Starting | Lifecycle::Running);
        let target = OutputSwitch::resolve(
            &snapshot.outputs,
            snapshot.default_output.as_deref(),
            &snapshot.preferences.headset_output,
            &snapshot.preferences.speaker_output,
        )
        .toggle_target();
        let output_label = match target {
            Some(OutputSide::Headset) => tr("Switch to headset"),
            Some(OutputSide::Speakers) => tr("Switch to speakers"),
            None => tr("Switch output (choose speakers in OpenWave)"),
        }
        .to_owned();
        Self {
            icon,
            tooltip,
            label,
            selected: selected.map(|unit| unit.id),
            enabled: enabled && writable,
            output_label,
            output_enabled: target.is_some() && writable,
        }
    }
}

impl Tray {
    pub fn new(
        connection: gio::DBusConnection,
        icons: Rc<Icons>,
        callbacks: TrayCallbacks,
    ) -> Result<Self> {
        let item_info = gio::DBusNodeInfo::for_xml(ITEM_XML)
            .map_err(bus_error)?
            .lookup_interface(ITEM)
            .ok_or_else(|| OperationError::invalid("Missing tray interface"))?;
        let menu_info = gio::DBusNodeInfo::for_xml(MENU_XML)
            .map_err(bus_error)?
            .lookup_interface(MENU)
            .ok_or_else(|| OperationError::invalid("Missing menu interface"))?;
        let menu_path = ObjectPath::try_from(MENU_PATH)
            .map_err(|error| OperationError::invalid(error.to_string()))?;
        let inner = Rc::new(Inner {
            connection,
            icons,
            callbacks,
            item_info,
            menu_info,
            menu_path,
            state: RefCell::new(Presentation::from_snapshot(&AppSnapshot::default())),
            menu: RefCell::new(BTreeMap::new()),
            watch: RefCell::new(None),
            signals: RefCell::new(Vec::new()),
            owner: RefCell::new(None),
            exports: RefCell::new(Vec::new()),
            active: Cell::new(false),
            known: Cell::new(false),
            stopped: Cell::new(false),
            generation: Cell::new(0),
            query: Cell::new(0),
            inputs: RefCell::new(None),
        });
        inner.rebuild_menu();
        let appeared = Rc::downgrade(&inner);
        let vanished = Rc::downgrade(&inner);
        let watch = gio::bus_watch_name_on_connection(
            &inner.connection,
            WATCHER,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, owner| {
                if let Some(inner) = appeared.upgrade() {
                    inner.watcher_appeared(owner);
                }
            },
            move |_, _| {
                if let Some(inner) = vanished.upgrade() {
                    inner.watcher_vanished();
                }
            },
        );
        *inner.watch.borrow_mut() = Some(Box::new(move || gio::bus_unwatch_name(watch)));
        Ok(Self { inner })
    }

    pub fn host_active(&self) -> bool {
        self.inner.active.get()
    }
    pub fn host_known(&self) -> bool {
        self.inner.known.get()
    }

    pub fn update(&self, snapshot: &AppSnapshot) {
        if self.inner.stopped.get()
            || self
                .inner
                .inputs
                .borrow()
                .as_ref()
                .is_some_and(|inputs| inputs.matches(snapshot))
        {
            return;
        }
        *self.inner.inputs.borrow_mut() = Some(PresentationInputs::capture(snapshot));
        let next = Presentation::from_snapshot(snapshot);
        let (icon, tooltip, mute, switch) = {
            let previous = self.inner.state.borrow();
            if *previous == next {
                return;
            }
            (
                previous.icon != next.icon,
                previous.tooltip != next.tooltip,
                previous.label != next.label || previous.enabled != next.enabled,
                previous.output_label != next.output_label
                    || previous.output_enabled != next.output_enabled,
            )
        };
        let menu = mute || switch;
        *self.inner.state.borrow_mut() = next;
        if menu {
            self.inner.rebuild_menu();
        }
        if !self.host_active() {
            return;
        }
        if icon {
            self.inner.emit(ITEM_PATH, ITEM, "NewIcon", None);
        }
        if tooltip {
            self.inner.emit(ITEM_PATH, ITEM, "NewToolTip", None);
        }
        if menu {
            let changed: Vec<(i32, Properties)> = [(MUTE, mute), (SWITCH_OUTPUT, switch)]
                .into_iter()
                .filter(|(_, changed)| *changed)
                .map(|(id, _)| {
                    let properties = self.inner.menu.borrow().get(&id).cloned();
                    (id, properties.unwrap_or_default())
                })
                .collect();
            self.inner.emit(
                MENU_PATH,
                MENU,
                "ItemsPropertiesUpdated",
                Some(&(changed, Vec::<(i32, Vec<String>)>::new()).to_variant()),
            );
        }
    }

    pub fn shutdown(&self) {
        if self.inner.stopped.replace(true) {
            return;
        }
        if let Some(unwatch) = self.inner.watch.borrow_mut().take() {
            unwatch();
        }
        self.inner.watcher_vanished();
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn bus_error(error: glib::Error) -> OperationError {
    OperationError::unavailable(error.to_string())
}

impl Inner {
    fn watcher_appeared(self: &Rc<Self>, owner: &str) {
        if self.stopped.get() {
            return;
        }
        self.signals.borrow_mut().clear();
        self.owner.borrow_mut().take();
        self.query.set(self.query.get().wrapping_add(1));
        self.deactivate_pending();
        *self.owner.borrow_mut() = Some(owner.to_owned());
        for interface in [WATCHER, PROPERTIES] {
            let weak = Rc::downgrade(self);
            let subscription = self.connection.subscribe_to_signal(
                Some(owner),
                Some(interface),
                None,
                Some(WATCHER_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    if inner.stopped.get() {
                        return;
                    }
                    match signal.signal_name {
                        "StatusNotifierHostRegistered" => inner.query_host(),
                        "StatusNotifierHostUnregistered" => {
                            inner.deactivate();
                            inner.query_host();
                        }
                        "PropertiesChanged" => {
                            if let Some((interface, changes, invalidated)) =
                                signal.parameters.get::<(String, Properties, Vec<String>)>()
                            {
                                if interface != WATCHER {
                                    return;
                                }
                                if changes.contains_key("IsStatusNotifierHostRegistered")
                                    || invalidated
                                        .iter()
                                        .any(|name| name == "IsStatusNotifierHostRegistered")
                                {
                                    if changes
                                        .get("IsStatusNotifierHostRegistered")
                                        .and_then(|value| value.get::<bool>())
                                        != Some(true)
                                    {
                                        inner.deactivate();
                                    }
                                    inner.query_host();
                                }
                            }
                        }
                        _ => {}
                    }
                },
            );
            self.signals.borrow_mut().push(subscription);
        }
        self.query_host();
    }

    fn watcher_vanished(&self) {
        self.signals.borrow_mut().clear();
        self.owner.borrow_mut().take();
        self.query.set(self.query.get().wrapping_add(1));
        self.deactivate();
    }

    fn deactivate_pending(&self) {
        self.known.set(false);
        self.generation.set(self.generation.get().wrapping_add(1));
        let registrations = self.exports.take();
        for registration in registrations {
            if let Err(error) = self.connection.unregister_object(registration) {
                log::debug!("Unregistering tray: {error}");
            }
        }
        if self.active.replace(false) {
            (self.callbacks.host_changed)(false);
        }
    }
    fn deactivate(&self) {
        let was_known = self.known.get();
        let was_active = self.active.get();
        self.deactivate_pending();
        self.known.set(true);
        if !was_known && !was_active {
            (self.callbacks.host_changed)(false);
        }
    }

    fn query_host(self: &Rc<Self>) {
        let Some(owner) = self.owner.borrow().clone() else {
            return;
        };
        let query = self.query.get().wrapping_add(1);
        self.query.set(query);
        let weak = Rc::downgrade(self);
        self.connection.call(
            Some(&owner),
            WATCHER_PATH,
            PROPERTIES,
            "Get",
            Some(&(WATCHER, "IsStatusNotifierHostRegistered").to_variant()),
            Some(&<(Variant,)>::static_variant_type()),
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            None::<&gio::Cancellable>,
            move |reply| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                if inner.stopped.get() || inner.query.get() != query {
                    return;
                }
                let available = reply
                    .ok()
                    .and_then(|value| value.get::<(Variant,)>())
                    .and_then(|(value,)| value.get::<bool>())
                    == Some(true);
                if available {
                    inner.register();
                } else {
                    inner.deactivate();
                }
            },
        );
    }

    fn register(self: &Rc<Self>) {
        if self.stopped.get() || !self.exports.borrow().is_empty() {
            return;
        }
        let Some(owner) = self.owner.borrow().clone() else {
            return;
        };
        if let Err(error) = self.export_objects() {
            log::warn!("Exporting tray: {error}");
            self.deactivate();
            return;
        }
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        let Some(name) = self.connection.unique_name() else {
            log::warn!("Tray registration requires a session bus connection");
            self.deactivate();
            return;
        };
        self.connection.call(
            Some(&owner),
            WATCHER_PATH,
            WATCHER,
            "RegisterStatusNotifierItem",
            Some(&(name.as_str(),).to_variant()),
            Some(&<()>::static_variant_type()),
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            None::<&gio::Cancellable>,
            move |reply| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                if inner.stopped.get() || inner.generation.get() != generation {
                    return;
                }
                match reply {
                    Ok(_) => {
                        inner.known.set(true);
                        if !inner.active.replace(true) {
                            (inner.callbacks.host_changed)(true);
                        }
                    }
                    Err(error) => {
                        log::debug!("Registering tray host: {error}");
                        inner.deactivate();
                    }
                }
            },
        );
    }

    fn export_objects(self: &Rc<Self>) -> Result<()> {
        let weak_method = Rc::downgrade(self);
        let weak_property = Rc::downgrade(self);
        let registration = self
            .connection
            .register_object(MENU_PATH, &self.menu_info)
            .method_call(move |_, _, _, _, method, params, invocation| {
                if let Some(inner) = weak_method.upgrade() {
                    inner.menu_call(method, &params, invocation);
                } else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.Disconnected",
                        "Tray retired",
                    );
                }
            })
            .property(move |_, _, _, _, name| {
                weak_property
                    .upgrade()
                    .map(|inner| inner.menu_property(name))
                    .unwrap_or_else(|| "".to_variant())
            })
            .build()
            .map_err(bus_error)?;
        self.exports.borrow_mut().push(registration);
        let weak_method = Rc::downgrade(self);
        let weak_property = Rc::downgrade(self);
        let registration = self
            .connection
            .register_object(ITEM_PATH, &self.item_info)
            .method_call(move |_, _, _, _, method, _, invocation| {
                let Some(inner) = weak_method.upgrade() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.Disconnected",
                        "Tray retired",
                    );
                    return;
                };
                let item = match method {
                    "Activate" | "ContextMenu" => 1,
                    "SecondaryActivate" => 2,
                    _ => {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            "Unknown tray method",
                        );
                        return;
                    }
                };
                invocation.return_value(None);
                inner.dispatch(item);
            })
            .property(move |_, _, _, _, name| {
                weak_property
                    .upgrade()
                    .map(|inner| inner.item_property(name))
                    .unwrap_or_else(|| "".to_variant())
            })
            .build()
            .map_err(bus_error)?;
        self.exports.borrow_mut().push(registration);
        Ok(())
    }

    fn dispatch(&self, item: i32) {
        if self.stopped.get() {
            return;
        }
        match item {
            1 => {
                let callback = self.callbacks.open.clone();
                glib::idle_add_local_once(move || callback());
            }
            2 => {
                let selected = {
                    let state = self.state.borrow();
                    if state.enabled { state.selected } else { None }
                };
                if let Some(unit) = selected {
                    let callback = self.callbacks.toggle_mute.clone();
                    glib::idle_add_local_once(move || callback(unit));
                }
            }
            SWITCH_OUTPUT => {
                if self.state.borrow().output_enabled {
                    let submit = self.callbacks.submit.clone();
                    glib::idle_add_local_once(move || {
                        submit(openwave_runtime::controller::AppCommand::SwitchOutput {
                            side: None,
                        })
                    });
                }
            }
            4 => {
                let callback = self.callbacks.quit.clone();
                glib::idle_add_local_once(move || callback());
            }
            _ => {}
        }
    }

    fn emit(&self, path: &str, interface: &str, name: &str, parameters: Option<&Variant>) {
        if let Err(error) = self
            .connection
            .emit_signal(None, path, interface, name, parameters)
        {
            log::debug!("Tray {name}: {error}");
        }
    }

    fn rebuild_menu(&self) {
        let state = self.state.borrow();
        let item = |label: &str, enabled: bool, icon: &str| -> Properties {
            [
                ("label".into(), label.to_variant()),
                ("visible".into(), true.to_variant()),
                ("enabled".into(), enabled.to_variant()),
                ("icon-name".into(), icon.to_variant()),
            ]
            .into()
        };
        *self.menu.borrow_mut() = [
            (
                0,
                [("children-display".into(), "submenu".to_variant())].into(),
            ),
            (1, item(tr("Open OpenWave"), true, "openwave")),
            (
                2,
                item(
                    &state.label,
                    state.enabled,
                    &self.icons.resolve("microphone-sensitivity-muted-symbolic"),
                ),
            ),
            (
                3,
                [
                    ("type".into(), "separator".to_variant()),
                    ("visible".into(), true.to_variant()),
                ]
                .into(),
            ),
            (4, item(tr("Quit"), true, "application-exit-symbolic")),
            (
                SWITCH_OUTPUT,
                item(
                    &state.output_label,
                    state.output_enabled,
                    "audio-speakers-symbolic",
                ),
            ),
        ]
        .into();
    }

    fn item_property(&self, name: &str) -> Variant {
        let state = self.state.borrow();
        match name {
            "Category" => "Hardware".to_variant(),
            "Id" => "openwave".to_variant(),
            "Title" => "OpenWave".to_variant(),
            "Status" => "Active".to_variant(),
            "IconName" => state.icon.to_variant(),
            "IconThemePath" => self.icons.theme_path(&state.icon).to_variant(),
            "ToolTip" => (
                "",
                Vec::<(i32, i32, Vec<u8>)>::new(),
                "OpenWave",
                state.tooltip.as_str(),
            )
                .to_variant(),
            "Menu" => self.menu_path.to_variant(),
            "ItemIsMenu" => false.to_variant(),
            _ => "".to_variant(),
        }
    }

    fn menu_property(&self, name: &str) -> Variant {
        match name {
            "Version" => 3_u32.to_variant(),
            "TextDirection" => "ltr".to_variant(),
            "Status" => "normal".to_variant(),
            "IconThemePath" => {
                let path = self.icons.theme_path("openwave");
                if path.is_empty() {
                    Vec::<String>::new().to_variant()
                } else {
                    vec![path].to_variant()
                }
            }
            _ => "".to_variant(),
        }
    }

    fn properties(&self, id: i32, requested: &[String]) -> Properties {
        self.menu
            .borrow()
            .get(&id)
            .map(|properties| {
                properties
                    .iter()
                    .filter(|(key, _)| requested.is_empty() || requested.contains(key))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn layout(&self, id: i32, depth: i32, requested: &[String]) -> Variant {
        let children: Vec<Variant> = if id == 0 && depth != 0 {
            ITEMS
                .into_iter()
                .map(|child| self.layout(child, 0, requested))
                .collect()
        } else {
            Vec::new()
        };
        (id, self.properties(id, requested), children).to_variant()
    }

    fn menu_call(&self, method: &str, params: &Variant, invocation: gio::DBusMethodInvocation) {
        let reply = match method {
            "GetLayout" => params
                .get::<(i32, i32, Vec<String>)>()
                .map(|(id, depth, requested)| {
                    Variant::tuple_from_iter([
                        1_u32.to_variant(),
                        self.layout(id, depth, &requested),
                    ])
                }),
            "GetGroupProperties" => {
                params
                    .get::<(Vec<i32>, Vec<String>)>()
                    .map(|(ids, requested)| {
                        let ids = if ids.is_empty() {
                            [0].into_iter().chain(ITEMS).collect()
                        } else {
                            ids
                        };
                        (ids.into_iter()
                            .map(|id| (id, self.properties(id, &requested)))
                            .collect::<Vec<_>>(),)
                            .to_variant()
                    })
            }
            "GetProperty" => params.get::<(i32, String)>().map(|(id, property)| {
                let value = self
                    .menu
                    .borrow()
                    .get(&id)
                    .and_then(|properties| properties.get(&property))
                    .cloned()
                    .unwrap_or_else(|| "".to_variant());
                (value,).to_variant()
            }),
            "Event" => {
                if let Some((id, event, _, _)) = params.get::<(i32, String, Variant, u32)>() {
                    invocation.return_value(None);
                    if event == "clicked" {
                        self.dispatch(id);
                    }
                    return;
                }
                None
            }
            "AboutToShow" => params.get::<(i32,)>().map(|_| (false,).to_variant()),
            "AboutToShowGroup" => params.get::<(Vec<i32>,)>().map(|(ids,)| {
                let errors: Vec<i32> = ids
                    .into_iter()
                    .filter(|id| *id != 0 && !ITEMS.contains(id))
                    .collect();
                (Vec::<i32>::new(), errors).to_variant()
            }),
            _ => {
                invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    "Unknown menu method",
                );
                return;
            }
        };
        match reply {
            Some(reply) => invocation.return_value(Some(&reply)),
            None => invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.InvalidArgs",
                "Invalid menu arguments",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::unit;
    use openwave_core::model::{Observation, UnitSnapshot};
    use std::sync::Arc;

    fn snapshot(units: Vec<UnitSnapshot>, selected: Option<usize>) -> AppSnapshot {
        let selected_unit = selected.map(|index| units[index].id);
        AppSnapshot {
            units: Arc::new(units),
            selected_unit,
            ..AppSnapshot::default()
        }
    }
    fn muted(serial: &str, address: u8, muted: Option<bool>) -> UnitSnapshot {
        let mut unit = unit(serial, address, -12.0);
        match muted {
            Some(value) => {
                if let Observation::Known(state) = &mut unit.state {
                    state.muted = value;
                }
            }
            None => unit.state = Observation::Unknown(OperationError::unavailable("no read")),
        }
        unit
    }

    fn speakers_and_wave(default: &str) -> AppSnapshot {
        let output = |name: &str, wave: bool| OutputSnapshot {
            identity: openwave_core::model::NodeIdentity {
                server_cookie: 1,
                object_serial: name.into(),
            },
            node_id: 1,
            node_name: name.into(),
            name: name.into(),
            priority: 0,
            is_wave: wave,
            properties: Default::default(),
        };
        let mut preferences = openwave_core::model::Preferences::default();
        preferences.speaker_output = "speakers".into();
        AppSnapshot {
            outputs: Arc::new(vec![output("wave", true), output("speakers", false)]),
            default_output: Some(default.into()),
            preferences: Arc::new(preferences),
            ..AppSnapshot::default()
        }
    }

    #[test]
    fn the_output_entry_names_the_other_side_once_speakers_are_chosen() {
        let unset = Presentation::from_snapshot(&snapshot(vec![], None));
        assert_eq!(
            unset.output_label,
            tr("Switch output (choose speakers in OpenWave)")
        );
        assert!(!unset.output_enabled);
        let headset = Presentation::from_snapshot(&speakers_and_wave("wave"));
        assert_eq!(headset.output_label, tr("Switch to speakers"));
        assert!(headset.output_enabled);
        let speakers = Presentation::from_snapshot(&speakers_and_wave("speakers"));
        assert_eq!(speakers.output_label, tr("Switch to headset"));
        let mut stopped = speakers_and_wave("speakers");
        stopped.lifecycle = Lifecycle::Stopped;
        assert!(!Presentation::from_snapshot(&stopped).output_enabled);
        // A new default output or choice is a new input; the same snapshot is not.
        let inputs = PresentationInputs::capture(&speakers_and_wave("wave"));
        let mut same = speakers_and_wave("wave");
        same.outputs = inputs.outputs.clone();
        assert!(inputs.matches(&same));
        let mut moved = same.clone();
        moved.default_output = Some("speakers".into());
        assert!(!inputs.matches(&moved));
        let mut rechosen = same.clone();
        let mut preferences = (*rechosen.preferences).clone();
        preferences.headset_output = "speakers".into();
        rechosen.preferences = Arc::new(preferences);
        assert!(!inputs.matches(&rechosen));
        assert!(
            !inputs.matches(&speakers_and_wave("wave")),
            "a new graph sample"
        );
    }

    #[test]
    fn without_a_selected_unit_the_mute_entry_is_disabled() {
        let none = Presentation::from_snapshot(&snapshot(vec![], None));
        assert_eq!(none.tooltip, tr("No device connected"));
        assert_eq!(none.label, tr("Mute Mic (no device selected)"));
        assert!(!none.enabled);
        assert_eq!(none.icon, "openwave-white");
        let unselected =
            Presentation::from_snapshot(&snapshot(vec![muted("A", 1, Some(false))], None));
        assert_eq!(unselected.tooltip, tr("No device selected"));
    }

    #[test]
    fn the_selected_unit_names_its_state_and_offers_the_opposite() {
        let live =
            Presentation::from_snapshot(&snapshot(vec![muted("A", 1, Some(false))], Some(0)));
        let name = "Wave XLR (A)";
        assert_eq!(
            live.tooltip,
            trf(
                "Selected {device}: {state}",
                &[("device", &name), ("state", &tr("Live"))]
            )
        );
        assert_eq!(live.label, trf("Mute {device}", &[("device", &name)]));
        assert!(live.enabled);

        let silent =
            Presentation::from_snapshot(&snapshot(vec![muted("A", 1, Some(true))], Some(0)));
        assert_eq!(silent.label, trf("Unmute {device}", &[("device", &name)]));
        assert_eq!(silent.icon, "openwave-red");

        let unknown = Presentation::from_snapshot(&snapshot(vec![muted("", 7, None)], Some(0)));
        assert!(unknown.tooltip.ends_with(tr("Status unavailable")));
        assert!(unknown.tooltip.contains("(USB 1:7)"), "{}", unknown.tooltip);
        assert!(!unknown.enabled, "an unknown mute cannot be toggled");
    }

    #[test]
    fn other_muted_units_are_counted_in_the_tooltip() {
        let one = Presentation::from_snapshot(&snapshot(
            vec![muted("A", 1, Some(false)), muted("B", 2, Some(true))],
            Some(0),
        ));
        assert!(one.tooltip.ends_with(&trf(
            "{count} other connected device is muted",
            &[("count", &1)]
        )));
        let two = Presentation::from_snapshot(&snapshot(
            vec![
                muted("A", 1, Some(true)),
                muted("B", 2, Some(true)),
                muted("C", 3, Some(true)),
            ],
            Some(0),
        ));
        assert!(two.tooltip.ends_with(&trf(
            "{count} other connected devices are muted",
            &[("count", &2)]
        )));
    }

    const WATCHER_XML: &str = r#"<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg name="service" type="s" direction="in"/></method>
<property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
<signal name="StatusNotifierHostRegistered"/><signal name="StatusNotifierHostUnregistered"/>
</interface></node>"#;

    struct PrivateBus(std::process::Child, String);
    impl PrivateBus {
        fn start() -> Option<Self> {
            use std::io::BufRead;
            let mut child = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .ok()?;
            let mut address = String::new();
            std::io::BufReader::new(child.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(Self(child, address.trim().into()))
        }
        fn connect(&self) -> gio::DBusConnection {
            gio::DBusConnection::for_address_sync(
                &self.1,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .unwrap()
        }
    }
    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A panel host: owns the watcher name and records registrations.
    struct Host {
        connection: gio::DBusConnection,
        hosting: Rc<Cell<bool>>,
        registered: Rc<RefCell<Vec<String>>>,
        _object: gio::RegistrationId,
    }
    impl Host {
        fn start(bus: &PrivateBus) -> Self {
            let connection = bus.connect();
            let hosting = Rc::new(Cell::new(true));
            let registered = Rc::new(RefCell::new(Vec::new()));
            let info = gio::DBusNodeInfo::for_xml(WATCHER_XML)
                .unwrap()
                .lookup_interface(WATCHER)
                .unwrap();
            let (log, host) = (registered.clone(), hosting.clone());
            let object = connection
                .register_object(WATCHER_PATH, &info)
                .method_call(move |_, _, _, _, _, params, invocation| {
                    log.borrow_mut().push(params.get::<(String,)>().unwrap().0);
                    invocation.return_value(None);
                })
                .property(move |_, _, _, _, _| host.get().to_variant())
                .build()
                .unwrap();
            connection
                .call_sync(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "RequestName",
                    Some(&(WATCHER, 4u32).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    2000,
                    gio::Cancellable::NONE,
                )
                .unwrap();
            Self {
                connection,
                hosting,
                registered,
                _object: object,
            }
        }
        fn signal(&self, interface: &str, name: &str, parameters: Option<&Variant>) {
            self.connection
                .emit_signal(None, WATCHER_PATH, interface, name, parameters)
                .unwrap();
        }
    }

    fn until(condition: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !condition() {
            assert!(std::time::Instant::now() < deadline, "tray bus deadline");
            while glib::MainContext::default().iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Calls the tray from the host's side while this thread serves the tray.
    fn call(
        connection: &gio::DBusConnection,
        tray: &str,
        path: &'static str,
        interface: &'static str,
        method: &'static str,
        parameters: Variant,
    ) -> std::result::Result<Variant, glib::Error> {
        let (connection, tray) = (connection.clone(), tray.to_owned());
        let (sent, received) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = sent.send(connection.call_sync(
                Some(&tray),
                path,
                interface,
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            ));
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let reply = loop {
            while glib::MainContext::default().iteration(false) {}
            if let Ok(reply) = received.try_recv() {
                break reply;
            }
            assert!(std::time::Instant::now() < deadline, "tray call deadline");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        worker.join().unwrap();
        reply
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn a_panel_host_registers_queries_and_drives_the_tray() {
        crate::ui::test_support::init_gtk();
        let Some(bus) = PrivateBus::start() else {
            eprintln!("dbus-daemon is unavailable; skipping");
            return;
        };
        let counter = || Rc::new(Cell::new(0u32));
        let (opened, toggled, quit, hosted, switched) =
            (counter(), counter(), counter(), counter(), counter());
        let (o, t, q, h, s) = (
            opened.clone(),
            toggled.clone(),
            quit.clone(),
            hosted.clone(),
            switched.clone(),
        );
        let tray = Tray::new(
            bus.connect(),
            crate::ui::test_support::icons(),
            TrayCallbacks {
                open: Rc::new(move || o.set(o.get() + 1)),
                toggle_mute: Rc::new(move |_| t.set(t.get() + 1)),
                submit: Rc::new(move |command| {
                    assert!(matches!(
                        command,
                        openwave_runtime::controller::AppCommand::SwitchOutput { side: None }
                    ));
                    s.set(s.get() + 1)
                }),
                quit: Rc::new(move || q.set(q.get() + 1)),
                host_changed: Rc::new(move |active| {
                    if active {
                        h.set(h.get() + 1)
                    }
                }),
            },
        )
        .unwrap();
        assert!(!tray.host_known() && !tray.host_active());

        // A host appears, says it hosts, and receives the registration.
        let host = Host::start(&bus);
        until(|| tray.host_active());
        assert!(tray.host_known());
        assert_eq!(hosted.get(), 1);
        let item = host.registered.borrow()[0].clone();
        let selected = muted("A", 1, Some(false));
        tray.update(&snapshot(vec![selected.clone()], Some(0)));
        tray.update(&snapshot(vec![selected], Some(0)));

        let get = |interface: &str, name: &str| {
            call(
                &host.connection,
                &item,
                if interface == ITEM {
                    ITEM_PATH
                } else {
                    MENU_PATH
                },
                PROPERTIES,
                "Get",
                (interface, name).to_variant(),
            )
            .unwrap()
        };
        for name in [
            "Category",
            "Id",
            "Title",
            "Status",
            "IconName",
            "IconThemePath",
            "ToolTip",
            "Menu",
            "ItemIsMenu",
        ] {
            get(ITEM, name);
        }
        for name in ["Version", "TextDirection", "Status", "IconThemePath"] {
            get(MENU, name);
        }

        // Clicks: primary and context open the app, middle toggles mute.
        for method in ["Activate", "ContextMenu", "SecondaryActivate"] {
            call(
                &host.connection,
                &item,
                ITEM_PATH,
                ITEM,
                method,
                (0i32, 0i32).to_variant(),
            )
            .unwrap();
        }
        assert!(
            call(
                &host.connection,
                &item,
                ITEM_PATH,
                ITEM,
                "Scroll",
                (1i32, "vertical").to_variant()
            )
            .is_err()
        );
        until(|| opened.get() == 2 && toggled.get() == 1);

        // The menu answers its layout and properties and runs Quit on click.
        let menu = |method: &'static str, parameters: Variant| {
            call(&host.connection, &item, MENU_PATH, MENU, method, parameters)
        };
        let layout = menu(
            "GetLayout",
            (0i32, -1i32, Vec::<String>::new()).to_variant(),
        )
        .unwrap();
        assert_eq!(layout.child_value(1).child_value(2).n_children(), 5);
        menu(
            "GetLayout",
            (2i32, 0i32, vec!["label".to_owned()]).to_variant(),
        )
        .unwrap();
        menu(
            "GetGroupProperties",
            (Vec::<i32>::new(), Vec::<String>::new()).to_variant(),
        )
        .unwrap();
        menu(
            "GetGroupProperties",
            (vec![1i32], vec!["label".to_owned()]).to_variant(),
        )
        .unwrap();
        let label = menu("GetProperty", (1i32, "label").to_variant()).unwrap();
        assert_eq!(
            label
                .child_value(0)
                .as_variant()
                .unwrap()
                .get::<String>()
                .unwrap(),
            tr("Open OpenWave")
        );
        menu("GetProperty", (9i32, "label").to_variant()).unwrap();
        menu("AboutToShow", (0i32,).to_variant()).unwrap();
        let group = menu("AboutToShowGroup", (vec![0i32, 9],).to_variant()).unwrap();
        assert_eq!(group.child_value(1).get::<Vec<i32>>().unwrap(), [9]);
        // The output entry runs only while it has somewhere to switch to.
        let click = |id: i32| {
            menu(
                "Event",
                (id, "clicked", 0i32.to_variant(), 0u32).to_variant(),
            )
            .unwrap();
        };
        click(SWITCH_OUTPUT);
        tray.update(&speakers_and_wave("wave"));
        click(SWITCH_OUTPUT);
        until(|| switched.get() == 1);
        let label = menu("GetProperty", (SWITCH_OUTPUT, "label").to_variant()).unwrap();
        assert_eq!(
            label
                .child_value(0)
                .as_variant()
                .unwrap()
                .get::<String>()
                .unwrap(),
            tr("Switch to speakers")
        );
        for event in ["hovered", "clicked"] {
            menu("Event", (4i32, event, 0i32.to_variant(), 0u32).to_variant()).unwrap();
        }
        until(|| quit.get() == 1);
        assert!(
            menu("GetLayout", ("wrong",).to_variant()).is_err(),
            "bad arguments"
        );
        assert!(
            menu("Event", ("wrong",).to_variant()).is_err(),
            "bad event arguments"
        );
        assert!(menu("Unknown", ().to_variant()).is_err());

        // The host stops hosting, starts again, unregisters, then disappears.
        host.hosting.set(false);
        let changed = |value: bool| {
            (
                WATCHER,
                BTreeMap::from([(
                    "IsStatusNotifierHostRegistered".to_owned(),
                    value.to_variant(),
                )]),
                Vec::<String>::new(),
            )
                .to_variant()
        };
        host.signal(PROPERTIES, "PropertiesChanged", Some(&changed(false)));
        until(|| !tray.host_active());
        host.signal(
            PROPERTIES,
            "PropertiesChanged",
            Some(&("other", Properties::new(), Vec::<String>::new()).to_variant()),
        );
        host.hosting.set(true);
        host.signal(WATCHER, "StatusNotifierHostRegistered", None);
        until(|| tray.host_active());
        host.signal(WATCHER, "StatusNotifierHostUnregistered", None);
        until(|| host.registered.borrow().len() >= 3);
        host.connection.close_sync(gio::Cancellable::NONE).unwrap();
        until(|| !tray.host_active());

        tray.shutdown();
        tray.shutdown();
        tray.update(&snapshot(vec![], None));
        assert!(!tray.host_active());
    }
}
