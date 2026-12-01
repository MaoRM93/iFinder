//! Dates and times written the way the user's Mac writes them, the macOS half of
//! `rf-win::datefmt`. The columns show the short date and the short time of the regional
//! format, exactly as the Finder does. The REGION (`AppleLocale`) decides this; the preferred
//! language list does not (see `encoding::preferred_language_tag`).

use chrono::{DateTime, Datelike, Local, Timelike};

static CHINESE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_chinese(value: bool) {
    CHINESE.store(value, std::sync::atomic::Ordering::Relaxed);
}

/// Formats date/time as `yyyy年mm月dd日 hh:mm` or `dd/mm, yyyy hh:mm`.
pub fn short_date_time(dt: &DateTime<Local>) -> Option<String> {
    let (y, mo, d, h, mi) = (dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute());
    Some(if CHINESE.load(std::sync::atomic::Ordering::Relaxed) {
        format!("{y}年{mo:02}月{d:02}日 {h:02}:{mi:02}")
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
        assert_eq!(s, "2026年11月01日 09:30");
    }
}