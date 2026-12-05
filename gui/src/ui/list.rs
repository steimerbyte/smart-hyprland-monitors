//! Ausgangsliste: eine Zeile je Ausgang, Auswahl meldet sich an die App.

use gtk::prelude::*;
use gtk4 as gtk;

use shm_gui::model::Output;

use super::App;

pub(crate) fn wire(app: &App) {
    app.list.connect_row_selected({
        let ui = app.clone();
        move |_, row| {
            let Some(row) = row else { return };
            let index = row.index();
            if index < 0 {
                return;
            }
            let name = ui
                .canvas
                .borrow()
                .outputs
                .get(index as usize)
                .map(|o| o.name.clone());
            if let Some(name) = name {
                ui.select(&name);
            }
        }
    });
}

pub(crate) fn row_for(output: &Output) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
    body.set_margin_top(6);
    body.set_margin_bottom(6);
    body.set_margin_start(10);
    body.set_margin_end(10);

    let title = gtk::Label::new(Some(&output.name));
    title.set_xalign(0.0);
    title.add_css_class("heading");
    body.append(&title);

    let mode = output
        .mode()
        .map(|(w, h)| format!("{w}x{h}"))
        .unwrap_or_else(|| "–".to_string());
    let detail = gtk::Label::new(Some(&format!(
        "{mode} · {} · {}",
        shm_gui::model::format_refresh(output.refresh()),
        output.transform()
    )));
    detail.set_xalign(0.0);
    detail.add_css_class("dim-label");
    body.append(&detail);

    let mismatches = output.mismatches();
    if !mismatches.is_empty() {
        let warn = gtk::Label::new(Some(&format!("weicht ab: {}", mismatches.join(", "))));
        warn.set_xalign(0.0);
        warn.add_css_class("warning");
        body.append(&warn);
    }

    row.set_child(Some(&body));
    row
}
