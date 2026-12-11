//! Local date and time formats for file metadata.

use chrono::{DateTime, Datelike, Local, Timelike};

static YEAR_FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_year_first(value: bool) {
    YEAR_FIRST.store(value, std::sync::atomic::Ordering::Relaxed);
}

/// Formats date/time as `yyyy/mm/dd hh:mm` or `dd/mm, yyyy hh:mm`.
pub fn short_date_time(dt: &DateTime<Local>) -> Option<String> {
    let (y, mo, d, h, mi) = (dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute());
    Some(if YEAR_FIRST.load(std::sync::atomic::Ordering::Relaxed) {
        format!("{y:04}/{mo:02}/{d:02} {h:02}:{mi:02}")
    } else {
        format!("{d:02}/{mo:02}, {y} {h:02}:{mi:02}")
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    #[test]
    fn writes_a_date_with_its_year_and_minutes() {
        let dt = chrono::Local.with_ymd_and_hms(2026, 11, 1, 9, 30, 0).unwrap();
        let s = super::short_date_time(&dt).expect("a date");
        assert_eq!(s, "2026/11/01 09:30");
    }
}