use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    // The build date shown by `ff --version`, honoring SOURCE_DATE_EPOCH for
    // reproducible builds. `get_build_info` turns the seconds into a date.
    println!(
        "cargo:rustc-env=FF_BUILD_TIMESTAMP={}",
        std::env::var("SOURCE_DATE_EPOCH").unwrap_or_else(|_| {
            (SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64)
                .to_string()
        })
    );
}
