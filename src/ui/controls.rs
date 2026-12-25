//! The controls panel: one row per camera control, grouped as in the control
//! model, built from `iris::controls`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use relm4::adw::prelude::*;
use relm4::{adw, gtk};

use iris::controls::{CameraControl, Format, Group, Kind};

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
    /// The slider's adjustment, which holds the control's value, and the
    /// label that shows it.
    Range(gtk::Adjustment, gtk::Label, Format),
    /// The slider's adjustment, which holds the index of a stop in `values`,
    /// and the label that shows the value.
    Stops(gtk::Adjustment, gtk::Label, Format, Vec<i64>),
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
            if let Some(description) = group.description() {
                widget.set_description(Some(description));
            }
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
                RowWidget::Range(adjustment, label, format) => {
                    adjustment.set_value(value as f64);
                    label.set_text(&format.show(value));
                }
                RowWidget::Stops(adjustment, label, format, values) => {
                    adjustment.set_value(nearest_stop(values, value) as f64);
                    // The camera may report a value between stops, such as
                    // the ISO automatic exposure chose: show it as it is.
                    label.set_text(&format.show(value));
                }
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
            let (minimum, step, format) = (*minimum, *step, control.format);
            let adjustment = gtk::Adjustment::new(
                minimum as f64,
                minimum as f64,
                *maximum as f64,
                step as f64,
                (step * 10) as f64,
                0.0,
            );
            let (row, label) = slider_row(&control.label, &adjustment);
            {
                let label = label.clone();
                adjustment.connect_value_changed(move |adjustment| {
                    // Snap to the control's step: V4L2 rejects values off it.
                    let steps =
                        ((adjustment.value() - minimum as f64) / step as f64).round() as i64;
                    let value = minimum + steps * step;
                    label.set_text(&format.show(value));
                    changed(value);
                });
            }
            label.set_text(&format.show(minimum));
            (row, RowWidget::Range(adjustment, label, format))
        }
        Kind::Stops { values } => {
            let format = control.format;
            let last = values.len().saturating_sub(1);
            let adjustment = gtk::Adjustment::new(0.0, 0.0, last as f64, 1.0, 3.0, 0.0);
            let (row, label) = slider_row(&control.label, &adjustment);
            {
                let label = label.clone();
                let values = values.clone();
                adjustment.connect_value_changed(move |adjustment| {
                    let index = (adjustment.value().round() as usize).min(last);
                    let value = values[index];
                    label.set_text(&format.show(value));
                    changed(value);
                });
            }
            if let Some(first) = values.first() {
                label.set_text(&format.show(*first));
            }
            (
                row,
                RowWidget::Stops(adjustment, label, format, values.clone()),
            )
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

/// Builds a row with a slider on `adjustment`, and a label for its value
/// beside it. Both have a fixed width, so the sliders of a group line up.
fn slider_row(title: &str, adjustment: &gtk::Adjustment) -> (gtk::Widget, gtk::Label) {
    let scale = gtk::Scale::builder()
        .adjustment(adjustment)
        .draw_value(false)
        // Whole steps only, while dragging too.
        .round_digits(0)
        .width_request(150)
        .valign(gtk::Align::Center)
        .build();
    let label = gtk::Label::builder()
        .width_chars(8)
        .xalign(1.0)
        .css_classes(["dim-label", "numeric"])
        .build();
    let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    suffix.append(&label);
    suffix.append(&scale);
    let row = adw::ActionRow::builder().title(title).build();
    row.add_suffix(&suffix);
    (row.upcast(), label)
}

/// Returns the index of the stop closest to `value`.
fn nearest_stop(values: &[i64], value: i64) -> usize {
    values
        .iter()
        .enumerate()
        .min_by_key(|(_, stop)| (**stop - value).abs())
        .map_or(0, |(index, _)| index)
}
