//! Small time schedules for the Settings "Routines" list. A key looks like
//! `08:00 mon-fri` or `20:30 weekends`; the value is a command or a `do:` chain.
//! The special keys `connect` and `unlock` run on those events instead of at a time.

use chrono::{DateTime, Datelike, Local, Timelike};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Days {
    Daily,
    Weekdays,
    Weekends,
    List([bool; 7]), // Monday first
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub hour: u8,
    pub minute: u8,
    pub days: Days,
}

fn day_number(name: &str) -> Option<usize> {
    Some(match name {
        "mon" | "monday" => 0,
        "tue" | "tues" | "tuesday" => 1,
        "wed" | "wednesday" => 2,
        "thu" | "thur" | "thurs" | "thursday" => 3,
        "fri" | "friday" => 4,
        "sat" | "saturday" => 5,
        "sun" | "sunday" => 6,
        _ => return None,
    })
}

fn parse_days(text: &str) -> Result<Days, String> {
    let t = text.trim().to_lowercase();
    if t.is_empty() || t == "daily" || t == "every day" || t == "everyday" {
        return Ok(Days::Daily);
    }
    if t == "weekdays" || t == "mon-fri" || t == "monday-friday" {
        return Ok(Days::Weekdays);
    }
    if t == "weekends" || t == "sat-sun" || t == "saturday-sunday" {
        return Ok(Days::Weekends);
    }
    let mut days = [false; 7];
    for part in t.split([',', ' ']).filter(|p| !p.is_empty()) {
        if let Some((a, b)) = part.split_once('-') {
            let (a, b) = (day_number(a), day_number(b));
            let (a, b) = match (a, b) {
                (Some(a), Some(b)) => (a, b),
                _ => {
                    return Err(format!(
                        "\"{part}\" is not a day range. Use mon-fri, for example."
                    ))
                }
            };
            if a <= b {
                days[a..=b].fill(true);
            } else {
                // fri-mon means the end of the week and the start of the next one.
                days[a..].fill(true);
                days[..=b].fill(true);
            }
        } else {
            let d = day_number(part)
                .ok_or_else(|| format!("\"{part}\" is not a day. Use mon, tue, wed and so on."))?;
            days[d] = true;
        }
    }
    if days.iter().all(|d| !d) {
        return Err("Pick at least one day.".into());
    }
    Ok(Days::List(days))
}

impl Schedule {
    /// `None` means the key is not a time schedule. `connect` is handled by the server;
    /// `unlock` is handled by the Windows watcher.
    pub fn parse(key: &str) -> Result<Option<Schedule>, String> {
        let key = key.trim().to_lowercase();
        if key == "connect" || key == "unlock" {
            return Ok(None);
        }
        let (time, days) = match key.split_once(' ') {
            Some((time, days)) => (time, days),
            None => (key.as_str(), ""),
        };
        let (h, m) = time
            .split_once(':')
            .ok_or_else(|| format!("\"{key}\" needs a time like 08:00 and optional days."))?;
        let hour: u8 = h.parse().map_err(|_| format!("\"{h}\" is not an hour."))?;
        let minute: u8 = m.parse().map_err(|_| format!("\"{m}\" is not a minute."))?;
        if hour > 23 || minute > 59 {
            return Err(format!("\"{time}\" is not a real time."));
        }
        Ok(Some(Schedule {
            hour,
            minute,
            days: parse_days(days)?,
        }))
    }

    pub fn matches(&self, now: &DateTime<Local>) -> bool {
        if now.hour() as u8 != self.hour || now.minute() as u8 != self.minute {
            return false;
        }
        let today = now.weekday().num_days_from_monday() as usize;
        match self.days {
            Days::Daily => true,
            Days::Weekdays => today < 5,
            Days::Weekends => today >= 5,
            Days::List(days) => days[today],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    #[test]
    fn a_time_with_no_days_runs_every_day() {
        let s = Schedule::parse("8:05").unwrap().unwrap();
        assert_eq!((s.hour, s.minute, s.days), (8, 5, Days::Daily));
        assert!(s.matches(&at(2026, 12, 14, 8, 5)));
        assert!(!s.matches(&at(2026, 12, 14, 8, 6)));
    }

    #[test]
    fn weekdays_and_weekends_use_the_local_day() {
        let wd = Schedule::parse("07:00 weekdays").unwrap().unwrap();
        assert!(wd.matches(&at(2026, 12, 14, 7, 0)), "Monday");
        assert!(!wd.matches(&at(2026, 12, 19, 7, 0)), "Saturday");
        let we = Schedule::parse("09:30 weekends").unwrap().unwrap();
        assert!(!we.matches(&at(2026, 12, 14, 9, 30)));
        assert!(we.matches(&at(2026, 12, 19, 9, 30)));
    }

    #[test]
    fn day_lists_and_ranges_work() {
        let s = Schedule::parse("18:00 mon,wed,fri").unwrap().unwrap();
        assert!(s.matches(&at(2026, 12, 14, 18, 0)));
        assert!(!s.matches(&at(2026, 12, 15, 18, 0)));
        let range = Schedule::parse("18:00 tue-thu").unwrap().unwrap();
        assert!(range.matches(&at(2026, 12, 15, 18, 0)));
        assert!(range.matches(&at(2026, 12, 17, 18, 0)));
        assert!(!range.matches(&at(2026, 12, 18, 18, 0)));
        let wrap = Schedule::parse("18:00 fri-mon").unwrap().unwrap();
        assert!(wrap.matches(&at(2026, 12, 18, 18, 0)), "Friday");
        assert!(wrap.matches(&at(2026, 12, 21, 18, 0)), "Monday");
        assert!(!wrap.matches(&at(2026, 12, 22, 18, 0)), "Tuesday");
    }

    #[test]
    fn connect_is_not_a_time_and_bad_values_are_refused() {
        assert_eq!(Schedule::parse("connect").unwrap(), None);
        assert_eq!(Schedule::parse("unlock").unwrap(), None);
        assert!(Schedule::parse("25:00").is_err());
        assert!(Schedule::parse("08:99").is_err());
        assert!(Schedule::parse("08:00 someday").is_err());
        assert!(Schedule::parse("eight").is_err());
    }
}
