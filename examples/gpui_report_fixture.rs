//! Read-only report fixture. Run without arguments for a protocol round-trip.
//! Pass one path to the locally built zapg.exe on an isolated Windows test VM
//! to inspect each case. No fixture target exists or has a retry identity.
use std::{io, path::PathBuf};
use zap::failure_report::{FailureReport, Method, Reason};
fn fixture(success: u64, failed: usize, mixed: bool) -> FailureReport {
    let rows = (0..failed)
        .map(|i| {
            let msg=match if mixed { i%8 } else { 0 } {
            0..=2=>"The process cannot access the file (os error 32)",
            3=>"Access is denied (os error 5)",
            4=>"2 entries could not be deleted\n  inside.docx: The file is in use (os error 32)",
            5=>"The system cannot find the file specified (os error 2)",
            6=>"refusing to delete dangerous path without extra confirmation",
            _=>"Input/output error",
        };
            let name = if i == 0 {
                format!("сводка-{}-A.xlsx", "文件".repeat(24))
            } else {
                format!("пример-{i:02}.txt")
            };
            let path = PathBuf::from(format!(r"C:\ZAP-SYNTHETIC-REPORT\project-{i}\{name}"));
            (path, msg.to_owned())
        })
        .collect();
    FailureReport::new(Method::Delete, success, 0, rows)
}

#[cfg(windows)]
fn show(exe: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
    };
    use zap::failure_report::ACK;
    if exe.file_name().and_then(|s| s.to_str()) != Some("zapg.exe") || !exe.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local build of zapg.exe",
        ));
    }
    let mut process = Command::new(exe.canonicalize()?)
        .arg("--failure-report")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    process.stdin.take().unwrap().write_all(bytes)?;
    let mut output = process.stdout.take().unwrap();
    let mut ack = [0u8; 4];
    output.read_exact(&mut ack)?;
    if ack != ACK {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected window acknowledgement",
        ));
    }
    println!("Window acknowledged. Inspect the report and close it to continue.");
    if !process.wait()?.success() {
        return Err(io::Error::other("zapg failed"));
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let exe = std::env::args_os().nth(1).map(PathBuf::from);
    #[cfg(not(windows))]
    if exe.is_some() {
        return Err(io::Error::other("Native inspection requires Windows"));
    }
    for (success, failed, mixed) in [(41, 36, true), (0, 33, false)] {
        let report = fixture(success, failed, mixed);
        let mut bytes = Vec::new();
        report.write_to(&mut bytes)?;
        let decoded = FailureReport::read_from(bytes.as_slice())?;
        assert_eq!(report, decoded);
        assert_eq!(decoded.retry_candidates(), 0);
        assert_eq!(decoded.total, success + failed as u64);
        assert_eq!(
            decoded.groups().iter().map(|(_, n)| *n).sum::<usize>(),
            failed
        );
        if mixed {
            assert_eq!(decoded.groups().len(), 6);
        } else {
            assert_eq!(decoded.groups(), [(Reason::Locked, 33)]);
        }
        println!("PASS round-trip: {} completed, {failed} failed, {} total; {} groups; 0 retry candidates",
            success,decoded.total,decoded.groups().len());
        #[cfg(windows)]
        if let Some(exe) = &exe {
            show(exe, &bytes)?;
        }
    }
    // Exercise count-only groups and the case where no sample row fits.
    let limited = FailureReport::from_failures(
        Method::Delete,
        123,
        0,
        (0..4_201).map(|i| {
            let msg = if i < 4_096 {
                "File in use (os error 32)"
            } else {
                "Access is denied (os error 5)"
            };
            (
                PathBuf::from(format!(r"C:\ZAP-SYNTHETIC-REPORT\log-{i:04}.tmp")),
                msg.to_owned(),
            )
        }),
    );
    let totals = FailureReport::from_failures(
        Method::Delete,
        0,
        0,
        [(
            PathBuf::from(r"C:\ZAP-SYNTHETIC-REPORT\only.tmp"),
            "x".repeat(65_537),
        )],
    );
    for (report, failed, retained) in [(limited, 4_201, 4_096), (totals, 1, 0)] {
        let mut bytes = Vec::new();
        report.write_to(&mut bytes)?;
        let decoded = FailureReport::read_from(bytes.as_slice())?;
        assert_eq!(report, decoded);
        assert_eq!(decoded.failed_count(), failed);
        assert_eq!(decoded.entries.len(), retained);
        assert_eq!(decoded.omitted_count(), failed - retained as u64);
        assert_eq!(decoded.retry_candidates(), 0);
        assert!(decoded.retry_paths().is_empty());
        if retained != 0 {
            assert_eq!(
                decoded.groups(),
                [(Reason::Locked, 4_096), (Reason::Denied, 105)]
            );
        }
        assert!(decoded
            .text(zap::settings::Language::Russian)
            .contains("повтор отключён"));
        println!("PASS shortened round-trip: {} completed, {failed} failed, {} total; {retained} retained; {} omitted; 0 retry candidates", decoded.succeeded, decoded.total, decoded.omitted_count());
        #[cfg(windows)]
        if let Some(exe) = &exe {
            show(exe, &bytes)?;
        }
    }
    Ok(())
}
