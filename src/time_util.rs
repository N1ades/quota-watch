use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_utc() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Parses RFC-3339 UTC timestamps like `2026-12-13T03:34:00Z` or with fractional seconds.
pub fn parse_iso_utc(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || min > 59
        || sec > 60
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let mut ts = days * 86400 + hour * 3600 + min * 60 + sec.min(59);

    // Optional fractional seconds followed by Z or +/-HH:MM
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot
            .bytes()
            .take_while(|c| c.is_ascii_digit())
            .count();
        rest = &after_dot[digits..];
    }
    if rest.is_empty() || rest == "Z" || rest == "z" {
        return Some(ts);
    }
    if rest.len() >= 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        ts -= sign * (oh * 3600 + om * 60);
        return Some(ts);
    }
    Some(ts)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Inverse of `days_from_civil`: Unix days -> (year, month 1..=12, day 1..=31).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn format_date_short(ts_utc: i64, offset_secs: i64) -> String {
    let local = ts_utc + offset_secs;
    let day_num = local.div_euclid(86400);
    let (_, mon, day) = civil_from_days(day_num);
    let mon_name = MONTHS.get((mon - 1) as usize).copied().unwrap_or("???");
    format!("{mon_name} {day:02}")
}

pub fn format_month_label(year: i64, month: u32) -> String {
    let mon_name = MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("???");
    format!("{mon_name} {year}")
}

pub fn format_local_hm(ts_utc: i64, offset_secs: i64) -> String {
    let local = ts_utc + offset_secs;
    let sod = local.rem_euclid(86400);
    let h = sod / 3600;
    let m = (sod % 3600) / 60;
    format!("{h:02}:{m:02}")
}

pub fn format_local_short(ts_utc: i64, now_utc: i64, offset_secs: i64) -> String {
    let local = ts_utc + offset_secs;
    let local_now = now_utc + offset_secs;
    let day_then = local.div_euclid(86400);
    let day_now = local_now.div_euclid(86400);
    let sod = local.rem_euclid(86400);
    let h = sod / 3600;
    let m = (sod % 3600) / 60;
    if day_then == day_now {
        format!("{h:02}:{m:02}")
    } else {
        let (_, mon, day) = civil_from_days(day_then);
        let mon_name = MONTHS.get((mon - 1) as usize).copied().unwrap_or("???");
        format!("{mon_name} {day:02} {h:02}:{m:02}")
    }
}

pub fn format_countdown(reset_ts: i64, now: i64) -> String {
    let rem = reset_ts - now;
    if rem <= 0 {
        return "refreshing".into();
    }
    let days = rem / 86400;
    let hours = (rem % 86400) / 3600;
    let mins = (rem % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else {
        format!("{}m", mins.max(1))
    }
}

pub fn format_age(ts: i64, now: i64) -> String {
    let d = (now - ts).max(0);
    if d < 5 {
        "just now".into()
    } else if d < 60 {
        format!("{d}s ago")
    } else if d < 3600 {
        format!("{}m ago", d / 60)
    } else {
        format!("{}h ago", d / 3600)
    }
}

pub fn format_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.)
    } else if tokens >= 1_000 {
        format!("{:.0}k", tokens as f64 / 1_000.)
    } else {
        tokens.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso_and_formats_local_timestamps() {
        let ts = parse_iso_utc("2026-12-07T04:15:49Z").unwrap();
        let ts_frac = parse_iso_utc("2026-12-07T04:15:49.333Z").unwrap();
        assert_eq!(ts, ts_frac);
        assert_eq!(format_local_hm(ts, 3 * 3600), "07:15");
        assert_eq!(
            format_local_short(ts - 86400, ts, 3 * 3600),
            "Dec 06 07:15"
        );
        assert_eq!(format_countdown(ts + 5 * 86400 + 23 * 3600, ts), "5d 23h");
        assert_eq!(format_countdown(ts + 3600 + 25 * 60, ts), "1h 25m");
    }
}
