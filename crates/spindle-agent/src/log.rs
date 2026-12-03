//! Lines on stderr. Under systemd (`JOURNAL_STREAM` set) each carries its priority as a `<n>` prefix for the journal.

use std::io::Write;

fn line(priority: u8, message: &str) {
    let prefix = if std::env::var_os("JOURNAL_STREAM").is_some() {
        format!("<{priority}>")
    } else {
        String::new()
    };
    // Nowhere to report a failure to write a log line.
    let _ = writeln!(std::io::stderr().lock(), "{prefix}{message}");
}

pub fn info(message: &str) {
    line(6, message);
}

pub fn warn(message: &str) {
    line(4, message);
}

pub fn error(message: &str) {
    line(3, message);
}
