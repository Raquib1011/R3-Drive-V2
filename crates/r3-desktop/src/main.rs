//! R3-Drive for Windows. The app itself is in lib.rs, shared with Android.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    r3_desktop_lib::run()
}
