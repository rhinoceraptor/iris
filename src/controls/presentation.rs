//! How controls are shown: friendlier names than the drivers give, the
//! order within each group, units for values, and the steps a photographer
//! would expect for ISO, shutter speed and exposure compensation.
//!
//! Controls are recognised by their generic keys, so this works the same
//! for a standard control and a vendor one with the same meaning.

use super::{Kind, MenuItem};

/// How to show a control's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// The number as it is.
    Plain,
    Percent,
    /// A shutter speed held as the denominator of the exposure time: 250
    /// is 1/250 s.
    ShutterDenominator,
    /// An exposure time in units of 100 µs, as V4L2's
    /// `exposure_time_absolute` is.
    ExposureTime100us,
    /// Exposure compensation in hundredths of an EV.
    HundredthsOfEv,
    /// An angle in arc seconds, as V4L2's pan and tilt are.
    ArcSeconds,
    /// A colour temperature in kelvin.
    Kelvin,
    /// A magnification held as a percentage: 150 is 1.5×.
    Magnification,
}

impl Format {
    /// Formats `value` for the GUI.
    pub fn show(self, value: i64) -> String {
        match self {
            Format::Plain => value.to_string(),
            Format::Percent => format!("{value}%"),
            Format::ShutterDenominator => shutter(value as f64),
            Format::ExposureTime100us if value > 0 => shutter(10_000.0 / value as f64),
            Format::ExposureTime100us => "0 s".to_string(),
            Format::HundredthsOfEv => {
                if value == 0 {
                    "0 EV".to_string()
                } else {
                    format!("{:+.1} EV", value as f64 / 100.0)
                }
            }
            Format::ArcSeconds => format!("{}°", value / 3600),
            Format::Kelvin => format!("{value} K"),
            Format::Magnification => format!("{:.1}×", value as f64 / 100.0),
        }
    }
}

/// Shows an exposure of 1/`denominator` seconds the way cameras do: 1/250,
/// or 0.5″ for times of a second or longer.
fn shutter(denominator: f64) -> String {
    if denominator >= 1.0 {
        format!("1/{} s", denominator.round())
    } else {
        format!("{:.1} s", 1.0 / denominator)
    }
}

/// ISO speeds in third stops.
const ISO_STOPS: &[i64] = &[
    100, 125, 160, 200, 250, 320, 400, 500, 640, 800, 1000, 1250, 1600, 2000, 2500, 3200, 4000,
    5000, 6400, 8000, 10000, 12800,
];

/// Shutter speeds, as denominators: third stops, with 1/25, 1/50 and 1/100
/// (flicker free under 50 Hz light) and 1/30, 1/60 and 1/120 (under 60 Hz)
/// alongside them.
const SHUTTER_STOPS: &[i64] = &[
    2, 3, 4, 5, 6, 8, 10, 13, 15, 20, 25, 30, 40, 50, 60, 80, 100, 120, 125, 160, 200, 250, 320,
    400, 500, 640, 800, 1000, 1250, 1600, 2000, 2500, 3200, 4000, 5000, 6400, 8000,
];

/// Third stops from -3 to +3 EV, in hundredths of an EV.
const EV_STOPS: &[i64] = &[
    -300, -267, -233, -200, -167, -133, -100, -67, -33, 0, 33, 67, 100, 133, 167, 200, 233, 267,
    300,
];

/// What `present` decides for one control.
pub struct Presentation {
    pub label: String,
    pub kind: Kind,
    pub format: Format,
}

/// Picks a label, kind and format for a control from its key, given the
/// label and kind its provider reports.
pub fn present(key: &str, label: String, kind: Kind) -> Presentation {
    let label = match friendly_label(key) {
        Some(friendly) => friendly.to_string(),
        None => label,
    };
    let (kind, format) = match (key, kind) {
        ("iso", kind) => (stops(ISO_STOPS, kind), Format::Plain),
        ("shutter", kind) => (stops(SHUTTER_STOPS, kind), Format::ShutterDenominator),
        ("exposure_time_absolute", kind) => {
            let mut times: Vec<i64> = SHUTTER_STOPS
                .iter()
                .rev()
                .map(|denominator| (10_000 + denominator / 2) / denominator)
                .collect();
            // The shortest times round to the same number of units.
            times.dedup();
            (stops(&times, kind), Format::ExposureTime100us)
        }
        ("exposure_compensation", kind) => (stops(EV_STOPS, kind), Format::HundredthsOfEv),
        ("white_balance_temperature", kind) => (kind, Format::Kelvin),
        ("pan_absolute" | "tilt_absolute", kind) => (kind, Format::ArcSeconds),
        ("auto_exposure", Kind::Menu { items }) => (
            Kind::Menu {
                items: items.into_iter().map(exposure_mode_item).collect(),
            },
            Format::Plain,
        ),
        ("power_line_frequency", Kind::Menu { items }) => (
            Kind::Menu {
                items: items
                    .into_iter()
                    .map(|item| match item.label.as_str() {
                        "Disabled" => MenuItem {
                            label: "Off".to_string(),
                            ..item
                        },
                        _ => item,
                    })
                    .collect(),
            },
            Format::Plain,
        ),
        ("digital_pan" | "digital_tilt", kind) => (kind, Format::Percent),
        (_, kind) => (kind, Format::Plain),
    };
    Presentation {
        label,
        kind,
        format,
    }
}

/// Turns a range into the stops from `values` that fall inside it. Leaves
/// anything else, or a range with fewer than two stops in it, as it is.
fn stops(values: &[i64], kind: Kind) -> Kind {
    let Kind::Range {
        minimum, maximum, ..
    } = kind
    else {
        return kind;
    };
    let inside: Vec<i64> = values
        .iter()
        .copied()
        .filter(|value| (minimum..=maximum).contains(value))
        .collect();
    if inside.len() < 2 {
        return kind;
    }
    Kind::Stops { values: inside }
}

/// The names uvcvideo gives the UVC exposure modes, as a photographer would
/// say them. Webcams have a fixed aperture, so aperture priority is the
/// fully automatic mode.
fn exposure_mode_item(item: MenuItem) -> MenuItem {
    let label = match item.label.as_str() {
        "Auto Mode" => "Auto",
        "Manual Mode" => "Manual",
        "Shutter Priority Mode" => "Shutter priority",
        "Aperture Priority Mode" => "Auto (aperture priority)",
        _ => return item,
    };
    MenuItem {
        label: label.to_string(),
        ..item
    }
}

/// Names for standard controls that read better than the driver's.
fn friendly_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "auto_exposure" => "Exposure mode",
        "exposure_time_absolute" => "Shutter speed",
        "exposure_dynamic_framerate" => "Lower frame rate in low light",
        "power_line_frequency" => "Anti-flicker",
        "white_balance_automatic" => "Automatic",
        "white_balance_temperature" => "Temperature",
        "focus_automatic_continuous" => "Autofocus",
        "focus_absolute" => "Focus distance",
        "zoom_absolute" => "Zoom",
        "pan_absolute" => "Pan",
        "tilt_absolute" => "Tilt",
        _ => return None,
    })
}

/// Where a control goes within its group: modes before the settings they
/// unlock, then the rest. Controls with the same rank keep their order.
pub fn rank(key: &str) -> u8 {
    match key {
        "exposure_mode" | "auto_exposure" => 0,
        "iso" | "gain" => 1,
        "shutter" | "exposure_time_absolute" => 2,
        "exposure_dynamic_framerate" => 3,
        "exposure_compensation" => 4,
        "hdr" => 5,
        "backlight_compensation" => 6,
        "power_line_frequency" => 7,
        "white_balance_automatic" => 0,
        "white_balance_temperature" => 1,
        "focus_automatic_continuous" => 0,
        "focus_absolute" => 1,
        "zoom_absolute" | "iris_zoom" => 0,
        "digital_pan" | "pan_absolute" | "iris_pan" => 1,
        "digital_tilt" | "tilt_absolute" | "iris_tilt" => 2,
        "mirror" | "iris_mirror" => 3,
        "flip" | "iris_vertical" => 4,
        _ => 10,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(minimum: i64, maximum: i64) -> Kind {
        Kind::Range {
            minimum,
            maximum,
            step: 1,
        }
    }

    #[test]
    fn iso_snaps_to_the_stops_in_the_camera_range() {
        let presented = present("iso", "ISO".to_string(), range(100, 6400));
        let Kind::Stops { values } = presented.kind else {
            panic!("ISO should be in stops");
        };
        assert_eq!(values.first(), Some(&100));
        assert_eq!(values.last(), Some(&6400));
        assert!(values.contains(&800));
        assert!(!values.contains(&8000));
    }

    #[test]
    fn exposure_time_stops_are_in_units_of_100_microseconds() {
        // The C920's range.
        let presented = present("exposure_time_absolute", String::new(), range(3, 2047));
        let Kind::Stops { values } = presented.kind else {
            panic!("exposure time should be in stops");
        };
        // 1/30 s is 333 units, 1/4000 s rounds to 3, and it runs from short
        // to long.
        assert!(values.contains(&333));
        assert_eq!(values.first(), Some(&3));
        assert!(values.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(Format::ExposureTime100us.show(333), "1/30 s");
    }

    #[test]
    fn a_range_with_no_room_for_stops_stays_a_range() {
        let presented = present("iso", String::new(), range(100, 110));
        assert_eq!(presented.kind, range(100, 110));
    }

    #[test]
    fn values_are_shown_with_their_units() {
        assert_eq!(Format::ShutterDenominator.show(250), "1/250 s");
        assert_eq!(Format::ShutterDenominator.show(2), "1/2 s");
        assert_eq!(Format::HundredthsOfEv.show(-33), "-0.3 EV");
        assert_eq!(Format::HundredthsOfEv.show(100), "+1.0 EV");
        assert_eq!(Format::HundredthsOfEv.show(0), "0 EV");
        assert_eq!(Format::ArcSeconds.show(-388800), "-108°");
        assert_eq!(Format::Magnification.show(150), "1.5×");
    }

    #[test]
    fn exposure_modes_get_plain_names() {
        let items = vec![
            MenuItem {
                value: 1,
                label: "Manual Mode".to_string(),
            },
            MenuItem {
                value: 3,
                label: "Aperture Priority Mode".to_string(),
            },
        ];
        let presented = present("auto_exposure", String::new(), Kind::Menu { items });
        let Kind::Menu { items } = presented.kind else {
            panic!("still a menu");
        };
        assert_eq!(items[0].label, "Manual");
        assert_eq!(items[1].label, "Auto (aperture priority)");
        assert_eq!(presented.label, "Exposure mode");
    }
}
