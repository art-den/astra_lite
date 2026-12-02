use std::{path::*, fs};
use flexi_logger::*;

pub struct TimeLogger {
    start_time: std::time::Instant,
}

impl TimeLogger {
    pub fn start() -> TimeLogger {
        TimeLogger { start_time: std::time::Instant::now() }
    }

    pub fn log(self, text: &str) -> f64 {
        let time = self.start_time.elapsed().as_secs_f64();
        log::debug!("BENCH {} time = {:.6} s", text, time);
        time
    }
}

pub fn start_logger(log_path: &Path) -> eyre::Result<()> {
    let custom_format_fun = |
        w:      &mut dyn std::io::Write,
        now:    &mut DeferredNow,
        record: &Record
    | -> Result<(), std::io::Error> {
        let mut module = record.module_path().unwrap_or_default();
        if let Some(last_colon_pos) = module.rfind("::") {
            module = &module[last_colon_pos+2..];
        }

        write!(
            w, "[{}] {:5} {:20}: {}",
            now.format(TS_DASHES_BLANK_COLONS_DOT_BLANK),
            record.level(),
            module,
            record.args()
        )
    };

    Logger::try_with_str("trace")?
        .log_to_file(
            FileSpec::default()
                .directory(log_path)
                .basename(env!("CARGO_PKG_NAME"))
        )
        .format(custom_format_fun)
        .print_message()
        .start()?;

    Ok(())
}

/// Error text for the user: full chain in debug builds, top-level message otherwise.
/// The stack backtrace is omitted: it goes to the log only (`error_to_log_string`)
pub fn error_to_user_string(err: &eyre::Report) -> String {
    if !cfg!(debug_assertions) { return err.to_string(); }
    let full = format!("{:?}", err);
    // eyre gives no separate access to Location/backtrace, so cut the
    // backtrace section off the Debug format (eyre writes this exact header)
    match full.split_once("\n\nStack backtrace:\n") {
        Some((without_trace, _)) => without_trace.to_string(),
        None => full,
    }
}

/// Error text for the log: in debug builds also includes Location and stack backtrace
/// (backtraces are captured only in debug builds)
pub fn error_to_log_string(err: &eyre::Report) -> String {
    if cfg!(debug_assertions) { format!("{:?}", err) } else { format!("{:#}", err) }
}

/// If `res` is `Err`, logs the error with `context`.
pub fn log_if_error<T, E: std::fmt::Debug>(res: &Result<T, E>, context: &str) {
    if let Err(err) = res {
        log::error!("Error {:?}, context: {}", err, context);
    }
}

pub fn cleanup_old_logs(log_path: &Path, days_to_save: usize) {
    let max_elapsed = days_to_save as u64 * 24 * 60 * 60;
    let Ok(dir_contents) = fs::read_dir(log_path) else { return; };
    for item in dir_contents.filter_map(|e| e.ok()) {
        let Ok(metadata) = item.metadata() else { continue; };
        if !metadata.is_file() { continue; }
        let path = item.path();
        let ext = path.extension().unwrap_or_default().to_str().unwrap_or_default();
        if !ext.eq_ignore_ascii_case("log") { continue; }
        let Ok(modified) = metadata.modified() else { continue; };
        let Ok(elapsed) = modified.elapsed() else { continue; };
        if elapsed.as_secs() > max_elapsed {
            _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct DummyError;
    impl std::fmt::Display for DummyError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "dummy error") }
    }
    impl std::error::Error for DummyError {}

    fn make_report() -> eyre::Report {
        let res: Result<(), DummyError> = Err(DummyError);
        res.unwrap_err().into()
    }

    #[test]
    fn user_string_has_location_but_no_backtrace() {
        if !cfg!(debug_assertions) { return; }
        let user = error_to_user_string(&make_report());
        assert!(user.contains("dummy error"));
        assert!(user.contains("Location:"));
        assert!(!user.contains("Stack backtrace"));
    }

    #[test]
    fn log_string_has_backtrace() {
        if !cfg!(debug_assertions) { return; }
        // Skip if backtrace capturing is disabled in the test env (cargo test sets RUST_BACKTRACE=1)
        if std::backtrace::Backtrace::capture().status() != std::backtrace::BacktraceStatus::Captured {
            return;
        }
        let log = error_to_log_string(&make_report());
        assert!(log.contains("Stack backtrace:"));
    }
}
