#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod capture;
mod config;
mod ocr;
mod translate;
mod ui;
mod update;
mod startup;

fn main() {
    if let Err(err) = app::run() {
        ui::error(&err);
    }
}
