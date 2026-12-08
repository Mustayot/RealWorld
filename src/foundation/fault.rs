use crate::FaultPoint;

/// Exit from inside a transaction only when the opt-in test feature and exact
/// phase environment value are both active.
pub(crate) fn maybe_exit(point: FaultPoint) {
    #[cfg(feature = "fault-injection")]
    {
        let expected = format!("{point:?}");
        if matches!(
            std::env::var("REALWORLD_WP1_CRASH_AT"),
            Ok(value) if value == expected
        ) {
            // std::process::exit deliberately skips Rust destructors so SQLite
            // observes an abrupt process exit while its transaction is open.
            std::process::exit(86);
        }
    }

    #[cfg(not(feature = "fault-injection"))]
    let _ = point;
}
