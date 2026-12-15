//! The times of a session, which its files write in UTC to the millisecond.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The time now, to the millisecond, so it reads back as it was written.
pub(crate) fn now() -> SystemTime {
    let passed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    UNIX_EPOCH + Duration::from_millis(passed.as_millis() as u64)
}

/// A time as the files write it.
pub(crate) fn write(time: SystemTime) -> String {
    let time = OffsetDateTime::from(time);

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        time.year(),
        u8::from(time.month()),
        time.day(),
        time.hour(),
        time.minute(),
        time.second(),
        time.millisecond()
    )
}

/// The time a file wrote, or nothing when it is not one.
pub(crate) fn read(text: &str) -> Option<SystemTime> {
    OffsetDateTime::parse(text, &Rfc3339)
        .ok()
        .map(SystemTime::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_reads_back_as_it_was_written() {
        let time = UNIX_EPOCH + Duration::from_millis(1_795_000_331_042);
        let written = write(time);

        assert_eq!(written, "2026-11-18T11:12:11.042Z");
        assert_eq!(read(&written), Some(time));
        assert_eq!(read("2026-11-18T12:12:11.042+01:00"), Some(time));
        assert_eq!(read("yesterday"), None);

        let now = now();

        assert_eq!(read(&write(now)), Some(now));
    }
}
