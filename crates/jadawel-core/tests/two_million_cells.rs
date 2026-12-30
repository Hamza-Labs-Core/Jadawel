// SPDX-License-Identifier: MPL-2.0
//! Alone in its program, so that the memory it reports is its own.
mod large;
mod package;

#[test]
#[cfg_attr(debug_assertions, ignore = "takes minutes without optimization")]
fn two_million_numeric_xlsx_round_trip() {
    large::round_trip(400_000);
    // The most memory that this program had, on Linux.
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let most = status.lines().find(|line| line.starts_with("VmHWM"));
    large::log(format_args!("{}", most.unwrap_or("peak memory not known")));
}
