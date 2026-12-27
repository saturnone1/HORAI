//! Session logs as CSV.

use crate::frame::{Direction, Frame};

pub const CSV_HEADER: &str = "seq,time,dir,transport,src,dst,peer,size,text,hex,reason\r\n";

/// One CSV line including its line break.
pub fn csv_row(frame: &Frame) -> String {
    let address = |a: Option<std::net::SocketAddr>| a.map(|a| a.to_string()).unwrap_or_default();
    let cells = [
        frame.seq.to_string(),
        iso_time(frame.millis),
        match frame.dir {
            Direction::Tx => "tx",
            Direction::Rx => "rx",
            Direction::Err => "err",
        }
        .to_owned(),
        format!("{:?}", frame.transport).to_ascii_lowercase(),
        address(frame.src),
        address(frame.dst),
        frame.peer.clone(),
        frame.data.bytes().len().to_string(),
        frame.data.text().into_owned(),
        frame.data.hex(),
        frame.reason.clone().unwrap_or_default(),
    ];
    let cells = cells.map(|cell| {
        if cell.contains([',', '"', '\r', '\n']) {
            format!("\"{}\"", cell.replace('"', "\"\""))
        } else {
            cell
        }
    });
    cells.join(",") + "\r\n"
}

/// `2026-12-27T01:02:03.004Z`
fn iso_time(millis: u64) -> String {
    let (days, ms) = (millis / 86_400_000, millis % 86_400_000);
    // Days to a Gregorian date, counting years from March so the leap day comes last.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

#[test]
fn times_are_utc_dates() {
    for (millis, expected) in [
        (0, "1970-01-01T00:00:00.000Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (1_709_251_199_999, "2024-02-29T23:59:59.999Z"),
        (1_798_333_323_004, "2026-12-27T01:02:03.004Z"),
        (4_107_542_400_000, "2100-03-01T00:00:00.000Z"),
    ] {
        assert_eq!(iso_time(millis), expected);
    }
}
