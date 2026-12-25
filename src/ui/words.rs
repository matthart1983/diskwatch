//! Numbers as people read them. Every view uses these, so a size, a rate or
//! a wait looks the same wherever it shows up.

/// "640 GB", "1.5 TB", "8.0 TB", "607 MB". Drives are sold in powers of ten.
pub fn size(b: u64) -> String {
    let b = b as f64;
    for (unit, name) in [(1e12, "TB"), (1e9, "GB"), (1e6, "MB"), (1e3, "KB")] {
        // Against what will be printed, so 999.7 GB is "1.0 TB".
        if b >= unit * 0.9995 {
            let v = b / unit;
            let dp = usize::from(name == "TB" || (name == "GB" && v < 9.95));
            return format!("{v:.dp$} {name}");
        }
    }
    format!("{b:.0} B")
}

/// A drive's nominal size: "8 TB", "1.9 TB", "500 GB".
pub fn nominal(b: u64) -> String {
    size(b).replace(".0 ", " ")
}

/// "22.0 MB/s", "29 KB/s", "0 KB/s".
pub fn rate(bps: f64) -> String {
    let bps = if bps.is_finite() { bps.max(0.0) } else { 0.0 };
    if bps >= 0.9995e9 {
        format!("{:.1} GB/s", bps / 1e9)
    } else if bps >= 0.9995e6 {
        format!("{:.1} MB/s", bps / 1e6)
    } else {
        format!("{:.0} KB/s", bps / 1e3)
    }
}

/// The top of a graph's axis: "26 MB/s", "250 KB/s".
pub fn axis(bps: f64) -> String {
    rate(bps).replace(".0 ", " ")
}

/// MB/s without the unit, for a column that says so once. Blank when idle,
/// and never "0.0" for something that isn't zero.
pub fn mb(bps: f64) -> String {
    let m = bps / 1e6;
    match m {
        m if m >= 99.95 => format!("{m:.0}"),
        m if m >= 0.05 => format!("{m:.1}"),
        m if m > 0.0005 => "<0.1".into(),
        _ => "0".into(),
    }
}

/// "0.4 ms", "6 ms", "1.2 s".
pub fn ms(v: f64) -> String {
    match v {
        v if v >= 999.5 => format!("{:.1} s", v / 1000.0),
        v if v >= 0.95 => format!("{v:.0} ms"),
        v if v >= 0.095 => format!("{v:.1} ms"),
        v => format!("{v:.2} ms"),
    }
}

/// Time to full: "40 min", "9h", "3 days".
pub fn left(days: f64) -> String {
    let hours = days * 24.0;
    if hours < 1.0 {
        format!("{:.0} min", (hours * 60.0).max(1.0))
    } else if hours < 48.0 {
        format!("{hours:.0}h")
    } else {
        format!("{days:.0} days")
    }
}

/// How long a graph or trend reaches back: "40s", "2 min", "7 days".
pub fn span(secs: f64) -> String {
    if secs < 55.0 {
        format!("{:.0}s", secs.max(0.0))
    } else if secs < 5400.0 {
        format!("{:.0} min", secs / 60.0)
    } else if secs < 36.0 * 3600.0 {
        format!("{:.0}h", secs / 3600.0)
    } else {
        format!("{:.0} days", secs / 86_400.0)
    }
}

pub fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else {
        format!("{h}h {m:02}m")
    }
}

/// Hours powered on: "163 h", "37,214 h, 4.2 years".
pub fn hours_on(h: u64) -> String {
    if h < 8766 {
        format!("{} h", thousands(h))
    } else {
        format!("{} h, {:.1} years", thousands(h), h as f64 / 8766.0)
    }
}

/// "4.2 years on", "163 h on".
pub fn age(h: u64) -> String {
    if h < 8766 {
        format!("{} h on", thousands(h))
    } else {
        format!("{:.1} years on", h as f64 / 8766.0)
    }
}

pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// "a", "a and b", "a, b and c".
pub fn list<S: AsRef<str>>(items: &[S]) -> String {
    let items: Vec<&str> = items.iter().map(AsRef::as_ref).collect();
    match items.split_last() {
        None => String::new(),
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

pub fn pct(f: f64) -> String {
    let f = if f.is_finite() {
        f.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if f > 0.0 && f < 0.005 {
        "<1%".into()
    } else {
        format!("{:.0}%", f * 100.0)
    }
}

/// A calendar day: "3 Dec".
pub fn day(epoch: u64) -> String {
    jiff::Timestamp::from_second(epoch as i64)
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%-d %b")
                .to_string()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_round_to_the_unit_they_print() {
        assert_eq!(size(640_000_000_000), "640 GB");
        assert_eq!(size(999_700_000_000), "1.0 TB");
        assert_eq!(size(1_400_000_000), "1.4 GB");
        assert_eq!(size(607_000_000), "607 MB");
        assert_eq!(size(12), "12 B");
        assert_eq!(nominal(8_001_563_222_016), "8 TB");
        assert_eq!(nominal(1_920_383_410_176), "1.9 TB");
        assert_eq!(nominal(500_107_862_016), "500 GB");
    }

    #[test]
    fn rates_and_waits_keep_small_values_visible() {
        assert_eq!(rate(22e6), "22.0 MB/s");
        assert_eq!(rate(29_400.0), "29 KB/s");
        assert_eq!(rate(f64::NAN), "0 KB/s");
        assert_eq!(
            (mb(22e6), mb(3e3), mb(0.0)),
            ("22.0".into(), "<0.1".into(), "0".into())
        );
        assert_eq!(
            (ms(45.2), ms(0.43), ms(0.034)),
            ("45 ms".into(), "0.4 ms".into(), "0.03 ms".into())
        );
        assert_eq!(ms(1200.0), "1.2 s");
        assert_eq!(
            (pct(0.001), pct(0.0), pct(2.0)),
            ("<1%".into(), "0%".into(), "100%".into())
        );
    }

    #[test]
    fn time_left_is_given_at_an_honest_resolution() {
        assert_eq!(left(9.2 / 24.0), "9h");
        assert_eq!(left(0.4 / 24.0), "24 min");
        assert_eq!(left(0.0), "1 min", "never 0");
        assert_eq!(left(3.4), "3 days");
        assert_eq!(span(120.0), "2 min");
        assert_eq!(span(604_800.0), "7 days");
    }

    #[test]
    fn lists_and_counts_read_as_sentences() {
        assert_eq!(list(&["a"]), "a");
        assert_eq!(list(&["a", "b", "c"]), "a, b and c");
        assert_eq!(list::<&str>(&[]), "");
        assert_eq!(plural(1, "drive"), "1 drive");
        assert_eq!(hours_on(37_214), "37,214 h, 4.2 years");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
