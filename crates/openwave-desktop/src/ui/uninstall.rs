//! Inspection is read-only; only the explicit destructive button admits removal.
use crate::i18n::{tr, trf};
use adw::prelude::*;
use openwave_runtime::{
    paths::RuntimePaths,
    uninstall::{self, UninstallPlan, UninstallResult},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    thread::JoinHandle,
};

type Confirm = Rc<dyn Fn(Arc<UninstallPlan>, bool) -> Result<(), String>>;

pub struct UninstallDialog {
    pub window: adw::Window,
    heading: gtk::Label,
    details: gtk::Label,
    settings: gtk::CheckButton,
    status: gtk::Label,
    accept: gtk::Button,
    cancel: gtk::Button,
    plan: RefCell<Option<Arc<UninstallPlan>>>,
    busy: Cell<bool>,
    confirmed: Cell<bool>,
    delete_settings: Cell<bool>,
    closed: Cell<bool>,
}

impl UninstallDialog {
    pub fn new(
        parent: &gtk::Window,
        paths: RuntimePaths,
        confirm: Confirm,
        on_close: Rc<dyn Fn(bool)>,
        workers: Rc<RefCell<Vec<JoinHandle<()>>>>,
    ) -> Rc<Self> {
        let window = adw::Window::builder()
            .title(tr("Uninstall OpenWave"))
            .transient_for(parent)
            .modal(true)
            .default_width(620)
            .default_height(520)
            .build();
        if let Some(application) = parent.application() {
            window.set_application(Some(&application));
        }
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        let heading = gtk::Label::builder()
            .label(tr("Inspecting installation…"))
            .xalign(0.0)
            .build();
        heading.add_css_class("title-2");
        content.append(&heading);
        let details = gtk::Label::builder()
            .xalign(0.0)
            .yalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&details)
            .build();
        content.append(&scroll);
        let settings = gtk::CheckButton::with_label(tr("Delete settings and saved scenes"));
        settings.set_sensitive(false);
        content.append(&settings);
        let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
        content.append(&status);
        let buttons = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::End)
            .build();
        let cancel = gtk::Button::with_label(tr("Cancel"));
        let accept = gtk::Button::with_label(tr("Uninstall"));
        accept.add_css_class("destructive-action");
        accept.set_sensitive(false);
        buttons.append(&cancel);
        buttons.append(&accept);
        content.append(&buttons);
        window.set_content(Some(&content));
        window.set_default_widget(Some(&cancel));
        let dialog = Rc::new(Self {
            window,
            heading,
            details,
            settings,
            status,
            accept,
            cancel,
            plan: RefCell::new(None),
            busy: Cell::new(false),
            confirmed: Cell::new(false),
            delete_settings: Cell::new(false),
            closed: Cell::new(false),
        });
        let weak = Rc::downgrade(&dialog);
        dialog.cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.window.close();
            }
        });
        let weak = Rc::downgrade(&dialog);
        dialog.window.connect_close_request(move |_| {
            let Some(dialog) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if dialog.busy.get() {
                return glib::Propagation::Stop;
            }
            dialog.closed.set(true);
            on_close(dialog.confirmed.get());
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(&dialog);
        dialog.accept.connect_clicked(move |_| {
            let Some(dialog) = weak.upgrade() else {
                return;
            };
            if dialog.busy.get() {
                return;
            }
            let Some(plan) = dialog.plan.borrow().clone() else {
                return;
            };
            if !plan.can_execute() {
                return;
            }
            if !dialog.confirmed.get() {
                dialog.delete_settings.set(dialog.settings.is_active());
            }
            dialog.busy.set(true);
            dialog.accept.set_sensitive(false);
            dialog.cancel.set_sensitive(false);
            dialog.settings.set_sensitive(false);
            dialog.heading.set_label(tr("Stopping OpenWave…"));
            dialog.status.set_label(tr(
                "Waiting for device and audio workers. This window will remain responsive.",
            ));
            match confirm(plan, dialog.delete_settings.get()) {
                Ok(()) => dialog.confirmed.set(true),
                Err(error) => dialog.failed(&error),
            }
        });
        let (sender, receiver) = async_channel::bounded(1);
        match std::thread::Builder::new()
            .name("openwave-removal-inspect".into())
            .spawn(move || {
                let plan = uninstall::inspect(&paths);
                let description = uninstall::describe(&plan);
                let _ = sender.send_blocking((plan, description));
            }) {
            Ok(worker) => workers.borrow_mut().push(worker),
            Err(error) => dialog.inspection_failed(&error.to_string()),
        }
        let weak = Rc::downgrade(&dialog);
        glib::MainContext::default().spawn_local(async move {
            let result = receiver.recv().await.map_err(|error| error.to_string());
            if let Some(dialog) = weak.upgrade() {
                dialog.receive(result);
            }
        });
        dialog.window.present();
        dialog.cancel.grab_focus();
        dialog
    }

    pub fn present(&self) {
        self.window.present();
    }
    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }
    pub fn is_busy(&self) -> bool {
        self.busy.get()
    }
    /// Shows the inspected plan, unless the window was closed meanwhile.
    fn receive(&self, result: std::result::Result<(UninstallPlan, String), String>) {
        if self.closed.get() {
            return;
        }
        match result {
            Ok((plan, description)) => {
                self.heading.set_label(if plan.remove_application() {
                    tr("Uninstall OpenWave?")
                } else {
                    tr("Prepare OpenWave removal?")
                });
                self.accept.set_label(if plan.remove_application() {
                    tr("Uninstall")
                } else {
                    tr("Prepare removal")
                });
                self.details.set_label(&description);
                self.accept.set_sensitive(plan.can_execute());
                self.settings.set_sensitive(plan.can_execute());
                self.status.set_label(if plan.can_execute() {
                    tr("Settings and saved scenes are preserved unless selected above.")
                } else {
                    tr("Removal is blocked. Follow the guidance above.")
                });
                *self.plan.borrow_mut() = Some(Arc::new(plan));
            }
            Err(error) => self.inspection_failed(&trf(
                "Installation inspection did not complete: {error}",
                &[("error", &error)],
            )),
        }
    }
    fn inspection_failed(&self, message: &str) {
        self.heading
            .set_label(tr("Cannot inspect this installation"));
        self.details.set_label(message);
        self.settings.set_sensitive(false);
        self.accept.set_sensitive(false);
        self.cancel.set_label(tr("Close"));
    }
    pub fn failed(&self, message: &str) {
        self.busy.set(false);
        self.heading.set_label(tr("Removal did not complete"));
        self.details.set_label(message);
        self.status.set_label(tr("Routing may be stopped. Retry the remaining steps, or close OpenWave. Restart OpenWave to resume normal operation if it is still installed."));
        self.accept.set_label(tr("Retry"));
        self.accept.set_sensitive(true);
        self.cancel.set_label(if self.confirmed.get() {
            tr("Close OpenWave")
        } else {
            tr("Cancel")
        });
        self.cancel.set_sensitive(true);
        self.cancel.grab_focus();
    }
    pub fn completed(&self, result: &UninstallResult) {
        let mut details = result.removed.join("\n");
        if !result.guidance.is_empty() {
            details.push_str("\n\n");
            details.push_str(&result.guidance);
        }
        if !result.success {
            let error = result
                .error
                .as_deref()
                .unwrap_or(tr("Some removal steps did not complete."));
            self.failed(&trf(
                "{error}\n\nAlready completed:\n{details}",
                &[("error", &error), ("details", &details)],
            ));
            return;
        }
        self.busy.set(false);
        self.heading.set_label(if result.app_removed {
            tr("OpenWave uninstalled")
        } else {
            tr("Removal preparation complete")
        });
        if !result.app_removed {
            details.push_str(&format!(
                "\n\n{}",
                tr("The application has not been removed.")
            ));
        }
        self.details.set_label(details.trim());
        self.status.set_label(if self.delete_settings.get() {
            tr("Settings deletion was requested.")
        } else {
            tr("Your settings and saved scenes were preserved.")
        });
        self.accept.set_visible(false);
        self.cancel.set_label(tr("Close OpenWave"));
        self.cancel.set_sensitive(true);
        self.cancel.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::Rig;
    use openwave_runtime::installation::InstallMethod;

    fn settle() {
        while glib::MainContext::default().iteration(false) {}
    }
    fn plan(paths: &RuntimePaths, method: InstallMethod, blocked: bool) -> UninstallPlan {
        let mut plan = uninstall::inspect(paths);
        plan.installation.method = method;
        plan.blockers = if blocked { vec!["held".into()] } else { vec![] };
        plan
    }

    #[test]
    #[ignore = "requires the isolated installed GTK test runner"]
    fn every_removal_outcome_is_explained() {
        crate::ui::test_support::init_gtk();
        let rig = Rig::new(serde_json::json!({}), vec![]);
        let parent = adw::Window::new();
        let confirmations = Rc::new(Cell::new(0));
        let seen = confirmations.clone();
        let refuse = Rc::new(Cell::new(true));
        let refusing = refuse.clone();
        let confirm: Confirm = Rc::new(move |_, _| {
            seen.set(seen.get() + 1);
            if refusing.get() {
                Err("busy".into())
            } else {
                Ok(())
            }
        });
        let dialog = UninstallDialog::new(
            parent.upcast_ref(),
            rig.paths(),
            confirm,
            Rc::new(|_| {}),
            Rc::default(),
        );
        settle();
        let paths = rig.paths();

        dialog.receive(Ok((
            plan(&paths, InstallMethod::Manual, false),
            "steps".into(),
        )));
        assert_eq!(dialog.heading.label(), tr("Uninstall OpenWave?"));
        assert_eq!(dialog.accept.label().as_deref(), Some(tr("Uninstall")));
        assert_eq!(
            dialog.status.label(),
            tr("Settings and saved scenes are preserved unless selected above.")
        );
        dialog.receive(Ok((plan(&paths, InstallMethod::Rpm, true), "held".into())));
        assert_eq!(dialog.heading.label(), tr("Prepare OpenWave removal?"));
        assert_eq!(
            dialog.accept.label().as_deref(),
            Some(tr("Prepare removal"))
        );
        assert_eq!(
            dialog.status.label(),
            tr("Removal is blocked. Follow the guidance above.")
        );
        dialog.receive(Err("worker gone".into()));
        assert_eq!(
            dialog.heading.label(),
            tr("Cannot inspect this installation")
        );
        assert!(dialog.details.label().contains("worker gone"));

        // Accepting stops the app; a refusal is reported and can be retried.
        dialog.receive(Ok((
            plan(&paths, InstallMethod::Manual, false),
            "steps".into(),
        )));
        dialog.accept.emit_clicked();
        assert_eq!(confirmations.get(), 1);
        assert_eq!(dialog.heading.label(), tr("Removal did not complete"));
        assert_eq!(dialog.cancel.label().as_deref(), Some(tr("Cancel")));
        refuse.set(false);
        dialog.accept.emit_clicked();
        assert!(dialog.is_busy());
        assert_eq!(dialog.heading.label(), tr("Stopping OpenWave…"));

        dialog.completed(&UninstallResult {
            success: false,
            removed: vec!["receipt".into()],
            error: None,
            guidance: "hint".into(),
            app_removed: false,
        });
        assert!(
            dialog
                .details
                .label()
                .starts_with(tr("Some removal steps did not complete."))
        );
        assert_eq!(dialog.cancel.label().as_deref(), Some(tr("Close OpenWave")));
        for (app_removed, delete, heading, status) in [
            (
                true,
                false,
                tr("OpenWave uninstalled"),
                tr("Your settings and saved scenes were preserved."),
            ),
            (
                false,
                true,
                tr("Removal preparation complete"),
                tr("Settings deletion was requested."),
            ),
        ] {
            dialog.delete_settings.set(delete);
            dialog.completed(&UninstallResult {
                success: true,
                removed: vec!["receipt".into()],
                error: None,
                guidance: String::new(),
                app_removed,
            });
            assert_eq!(dialog.heading.label(), heading);
            assert_eq!(dialog.status.label(), status);
            assert_eq!(
                dialog
                    .details
                    .label()
                    .contains(tr("The application has not been removed.")),
                !app_removed
            );
        }
        dialog.closed.set(true);
        dialog.receive(Err("late".into()));
        assert!(
            !dialog.details.label().contains("late"),
            "a closed dialog ignores results"
        );
        dialog.window.destroy();
        parent.destroy();
    }
}
