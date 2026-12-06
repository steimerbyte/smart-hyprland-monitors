//! Fenster und Aufbau: was einmal gebaut wird und danach nur noch Daten bekommt.

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

pub(crate) struct Chrome {
    pub(crate) window: gtk::ApplicationWindow,
    pub(crate) status: gtk::Label,
    pub(crate) list: gtk::ListBox,
    /// Die Workspaces je Rolle — nur lesend (Scope b).
    pub(crate) workspace_list: gtk::ListBox,
    pub(crate) area: gtk::DrawingArea,
    pub(crate) settings: gtk::Box,
    pub(crate) apply: gtk::Button,
    pub(crate) reload: gtk::Button,
}

pub(crate) fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(".arrangement { background-color: #14161b; border-radius: 8px; }");
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

pub(crate) fn build(app: &adw::Application) -> Chrome {
    let status = gtk::Label::new(None);
    status.add_css_class("dim-label");
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);

    let header = gtk::HeaderBar::new();
    header.set_title_widget(Some(&status));

    let apply = gtk::Button::with_label("Anwenden");
    apply.add_css_class("suggested-action");
    let reload = gtk::Button::with_label("Neu laden");
    header.pack_end(&apply);
    header.pack_end(&reload);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.add_css_class("navigation-sidebar");

    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.set_content_height(260);
    area.add_css_class("arrangement");

    let left = gtk::Box::new(gtk::Orientation::Vertical, 8);
    left.set_margin_top(12);
    left.set_margin_bottom(12);
    left.set_margin_start(12);
    left.set_margin_end(12);
    let outputs_label = gtk::Label::new(Some("Ausgänge"));
    outputs_label.set_xalign(0.0);
    outputs_label.add_css_class("heading");
    let list_scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .min_content_height(160)
        .vexpand(true)
        .build();
    let hint = gtk::Label::new(Some("Ziehen verschiebt den Ausgang."));
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    // Die Workspace-Liste — nur lesend (Scope b), keine Editier-Widgets.
    let workspace_list = gtk::ListBox::new();
    workspace_list.add_css_class("navigation-sidebar");
    let workspaces_label = gtk::Label::new(Some("Workspaces"));
    workspaces_label.set_xalign(0.0);
    workspaces_label.add_css_class("heading");
    let workspace_scroll = gtk::ScrolledWindow::builder()
        .child(&workspace_list)
        .min_content_height(160)
        .vexpand(true)
        .build();
    left.append(&outputs_label);
    left.append(&list_scroll);
    left.append(&workspaces_label);
    left.append(&workspace_scroll);
    left.append(&area);
    left.append(&hint);

    let settings = gtk::Box::new(gtk::Orientation::Vertical, 12);
    settings.set_margin_top(18);
    settings.set_margin_bottom(18);
    settings.set_margin_start(18);
    settings.set_margin_end(18);
    let settings_scroll = gtk::ScrolledWindow::builder()
        .child(&settings)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(560)
        .min_content_height(240)
        .build();

    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.set_position(380);
    paned.set_start_child(Some(&left));
    paned.set_end_child(Some(&settings_scroll));

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Smart Hyprland Monitors")
        .default_width(1180)
        .default_height(720)
        .build();
    window.set_titlebar(Some(&header));
    window.set_child(Some(&paned));

    Chrome {
        window,
        status,
        list,
        workspace_list,
        area,
        settings,
        apply,
        reload,
    }
}
