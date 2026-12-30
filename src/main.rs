#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod editor;
mod export;
mod ledger;
mod sheet;
mod ui;

fn main() {
    pulse_ui::run("Hours", ui::Hours::new);
}
