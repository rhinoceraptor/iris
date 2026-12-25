//! The controls panel: one row per camera control, grouped as in the control
//! model, built from `iris::controls`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use relm4::adw::prelude::*;
use relm4::{adw, gtk};

use iris::controls::{CameraControl, Group, Kind};

/// How long after the user touches a row we leave it alone when showing
/// values read from the camera, so a slider doesn't jump back to an older
/// value while it's being dragged.
const USER_HOLD: Duration = Duration::from_secs(1);

pub struct ControlsPanel {
    pub page: adw::PreferencesPage,
    rows: Vec<Row>,
    /// Set while we're showing values read from the camera, so the widgets'
    /// change handlers know the change didn't come from the user.
    updating: Rc<Cell<bool>>,
}

struct Row {
    key: String,
    widget: RowWidget,
    /// The row itself, to grey out when the control is inactive.
    row: gtk::Widget,
    /// When the user last changed this row.
    touched: Rc<Cell<Option<Instant>>>,
}

enum RowWidget {
    Range(gtk::Adjustment),
    Toggle(adw::SwitchRow),
    /// The drop-down, its items, and the control value of each item. When
    /// the camera reports a value that isn't in the menu, one more item is
    /// added at the end to show it.
    Menu(adw::ComboRow, gtk::StringList, Vec<i64>),
    Button,
}

impl ControlsPanel {
    /// Builds the panel. `on_change` is called with the control's index in
    /// `controls` and its new value whenever the user changes a row.
    pub fn new(
        controls: &[CameraControl],
        on_change: impl Fn(usize, i64) + Clone + 'static,
    ) -> Self {
        let page = adw::PreferencesPage::new();
        let updating = Rc::new(Cell::new(false));
        let mut rows = Vec::new();

        let mut groups: Vec<Group> = controls.iter().map(|control| control.group).collect();
        groups.sort();
        groups.dedup();
        let mut group_widgets = Vec::new();
        for group in &groups {
            let widget = adw::PreferencesGroup::builder()
                .title(group.label())
                .build();
            page.add(&widget);
            group_widgets.push((*group, widget));
        }

        for (index, control) in controls.iter().enumerate() {
            let touched = Rc::new(Cell::new(None));
            // Called by every kind of row when the user changes it.
            let changed = {
                let updating = updating.clone();
                let touched = touched.clone();
                let on_change = on_change.clone();
                move |value: i64| {
                    if updating.get() {
                        return;
                    }
                    touched.set(Some(Instant::now()));
                    on_change(index, value);
                }
            };
            let (row, widget) = build_row(control, changed);
            // unwrap(): `groups` was built from these controls' groups.
            let (_, group_widget) = group_widgets
                .iter()
                .find(|(group, _)| *group == control.group)
                .unwrap();
            group_widget.add(&row);
            rows.push(Row {
                key: control.key.clone(),
                widget,
                row,
                touched,
            });
        }

        ControlsPanel {
            page,
            rows,
            updating,
        }
    }

    /// Returns whether this panel was built for these controls, in this
    /// order.
    pub fn matches(&self, controls: &[CameraControl]) -> bool {
        self.rows.len() == controls.len()
            && self
                .rows
                .iter()
                .zip(controls)
                .all(|(row, control)| row.key == control.key)
    }

    /// Shows values read from the camera. `values` holds one entry per
    /// control, in the order the panel was built with; `None` means the value
    /// couldn't be read. Rows the user changed in the last second are left
    /// as they are.
    pub fn show(&self, controls: &[CameraControl], values: &[Option<i64>]) {
        self.updating.set(true);
        let value_of = |key: &str| {
            let index = controls.iter().position(|control| control.key == key)?;
            values.get(index).copied().flatten()
        };
        for ((row, control), value) in self.rows.iter().zip(controls).zip(values) {
            row.row.set_sensitive(!control.is_inactive(value_of));
            let recently_touched = row
                .touched
                .get()
                .is_some_and(|touched| touched.elapsed() < USER_HOLD);
            let Some(value) = *value else { continue };
            if recently_touched {
                continue;
            }
            match &row.widget {
                RowWidget::Range(adjustment) => adjustment.set_value(value as f64),
                RowWidget::Toggle(switch) => switch.set_active(value != 0),
                RowWidget::Menu(combo, items, values) => {
                    let position = match values.iter().position(|item| *item == value) {
                        Some(position) => position as u32,
                        // A value not in the menu (the Link 2C Pro's power
                        // line frequency reads 3) gets an item of its own,
                        // after the menu's, which writes nothing if chosen.
                        None => {
                            let label = format!("Other ({value})");
                            let extra = values.len() as u32;
                            let removed = items.n_items() - extra;
                            items.splice(extra, removed, &[label.as_str()]);
                            extra
                        }
                    };
                    combo.set_selected(position);
                }
                RowWidget::Button => {}
            }
        }
        self.updating.set(false);
    }
}

fn build_row(control: &CameraControl, changed: impl Fn(i64) + 'static) -> (gtk::Widget, RowWidget) {
    match &control.kind {
        Kind::Range {
            minimum,
            maximum,
            step,
        } => {
            let minimum = *minimum;
            let step = *step;
            let adjustment = gtk::Adjustment::new(
                minimum as f64,
                minimum as f64,
                *maximum as f64,
                step as f64,
                (step * 10) as f64,
                0.0,
            );
            let scale = gtk::Scale::builder()
                .adjustment(&adjustment)
                .draw_value(true)
                .value_pos(gtk::PositionType::Left)
                .digits(0)
                .hexpand(true)
                .width_request(180)
                .valign(gtk::Align::Center)
                .build();
            adjustment.connect_value_changed(move |adjustment| {
                // Snap to the control's step: V4L2 rejects values off it.
                let steps = ((adjustment.value() - minimum as f64) / step as f64).round() as i64;
                changed(minimum + steps * step);
            });
            let row = adw::ActionRow::builder().title(&control.label).build();
            row.add_suffix(&scale);
            (row.upcast(), RowWidget::Range(adjustment))
        }
        Kind::Toggle => {
            let row = adw::SwitchRow::builder().title(&control.label).build();
            row.connect_active_notify(move |row| changed(i64::from(row.is_active())));
            (row.clone().upcast(), RowWidget::Toggle(row))
        }
        Kind::Menu { items } => {
            let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
            let values: Vec<i64> = items.iter().map(|item| item.value).collect();
            let list = gtk::StringList::new(&labels);
            let row = adw::ComboRow::builder()
                .title(&control.label)
                .model(&list)
                .build();
            {
                let values = values.clone();
                row.connect_selected_notify(move |row| {
                    // The extra "Other" item has no value, so choosing it
                    // writes nothing.
                    if let Some(value) = values.get(row.selected() as usize) {
                        changed(*value);
                    }
                });
            }
            (row.clone().upcast(), RowWidget::Menu(row, list, values))
        }
        Kind::Button => {
            let button = gtk::Button::builder()
                .label("Press")
                .valign(gtk::Align::Center)
                .build();
            button.connect_clicked(move |_| changed(1));
            let row = adw::ActionRow::builder().title(&control.label).build();
            row.add_suffix(&button);
            (row.upcast(), RowWidget::Button)
        }
    }
}
