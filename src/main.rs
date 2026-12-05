#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod capture;
mod config;
mod i18n;
mod ocr;
mod ocr_download;
mod ocr_health;
mod ocr_popup;
mod offline_bundle;
mod onnx;
mod save_image;
mod startup;
mod table;
mod transfer;
mod translate;
mod ui;
mod update;

fn main() {
    i18n::apply("system");
    if let Err(err) = app::run() {
        ui::error(&err);
    }
}
