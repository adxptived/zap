//! One inert command-line argument; never reopen a user-writable IPC file
//! with elevated privileges. The viewer still requires review and confirmation.
use std::io;
use zap::failure_report::FailureReport;

pub const PREFIX: &str = "--review-failures=";
const LIMIT: usize = 30_000;

pub fn encode(report: &FailureReport) -> io::Result<String> {
    use std::fmt::Write;
    let mut bytes = Vec::new();
    report.write_to(&mut bytes)?;
    if PREFIX.len() + bytes.len() * 2 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Report too large for elevation. Select a smaller group.",
        ));
    }
    let mut arg = PREFIX.to_owned();
    for byte in bytes {
        write!(arg, "{byte:02x}").unwrap();
    }
    Ok(arg)
}

pub fn decode(arg: &str) -> io::Result<FailureReport> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid retry report");
    let hex = arg.strip_prefix(PREFIX).ok_or_else(invalid)?;
    if arg.len() > LIMIT
        || !hex.len().is_multiple_of(2)
        || !hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(invalid());
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| invalid()))
        .collect::<io::Result<Vec<_>>>()?;
    let mut input = bytes.as_slice();
    let report = FailureReport::read_from(&mut input)?;
    if !input.is_empty() {
        return Err(invalid());
    }
    Ok(report)
}
