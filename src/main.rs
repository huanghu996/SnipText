#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod capture;
mod config;
mod ocr;
mod startup;
mod translate;
mod ui;
mod update;

fn main() {
    if let Err(err) = app::run() {
        ui::error(&err);
    }
}
