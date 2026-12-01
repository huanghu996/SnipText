#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod capture;
mod config;
mod ocr;
mod ocr_download;
mod ocr_health;
mod ocr_popup;
mod save_image;
mod startup;
mod translate;
mod ui;
mod update;

fn main() {
    if let Err(err) = app::run() {
        ui::error(&err);
    }
}
