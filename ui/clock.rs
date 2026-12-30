//! Local times and dates, as the queue and log show them.
use std::time::{SystemTime, UNIX_EPOCH};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn local(at: u64) -> libc::tm {
    let at = at as libc::time_t;
    // SAFETY: both pointers are valid for the call, and tm is plain data.
    unsafe {
        let mut tm = std::mem::zeroed();
        libc::localtime_r(&at, &mut tm);
        tm
    }
}
/// 9:41:02
pub fn seconds(at: u64) -> String {
    let t = local(at);
    format!("{}:{:02}:{:02}", t.tm_hour, t.tm_min, t.tm_sec)
}
/// 9:41
pub fn minutes(at: u64) -> String {
    let t = local(at);
    format!("{}:{:02}", t.tm_hour, t.tm_min)
}
fn month(n: usize) -> &'static str {
    MONTHS.get(n).copied().unwrap_or("")
}
/// The time today, "Yesterday", or the date.
pub fn day(at: u64, now: u64) -> String {
    let (t, n) = (local(at), local(now));
    let same = |a: &libc::tm, b: &libc::tm| (a.tm_year, a.tm_yday) == (b.tm_year, b.tm_yday);
    if same(&t, &n) {
        minutes(at)
    } else if same(&t, &local(now.saturating_sub(86400))) {
        "Yesterday".into()
    } else {
        let short = &month(t.tm_mon as usize)[..3];
        if t.tm_year == n.tm_year {
            format!("{} {short}", t.tm_mday)
        } else {
            format!("{} {short} {}", t.tm_mday, t.tm_year + 1900)
        }
    }
}
/// 12 October 2026, from yt-dlp's YYYYMMDD.
pub fn published(date: &str) -> Option<String> {
    let n: usize = date.parse().ok().filter(|_| date.len() == 8)?;
    let name = month((n / 100 % 100).checked_sub(1)?);
    (!name.is_empty()).then(|| format!("{} {name} {}", n % 100, n / 10000))
}
/// 6:40, or 1:02:03
pub fn length(seconds: f64) -> String {
    let n = seconds.round() as u64;
    let (h, m, s) = (n / 3600, n / 60 % 60, n % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[test]
fn dates_read_naturally() {
    let now = 1_798_700_000;
    assert_eq!(day(now, now), minutes(now));
    assert_eq!(day(now - 86400, now), "Yesterday");
    assert!(!day(now - 5 * 86400, now).contains(':'));
    assert_eq!(published("20261012").as_deref(), Some("12 October 2026"));
    assert_eq!(published("20261312"), None);
    assert_eq!(
        (length(400.), length(3723.)),
        ("6:40".into(), "1:02:03".into())
    );
}
