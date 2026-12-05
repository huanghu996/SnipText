//! Centralized Win32 control IDs for the Settings dialog.
//!
//! Keeping all control IDs in one place prevents silent `WM_COMMAND` collisions
//! across pages (for example, a combo box on one page triggering a change handler
//! on another page).

pub const SAVE: usize = 501;
pub const CHECK_UPDATES: usize = 509;
pub const CHOOSE_SCREENSHOT_DIRECTORY: usize = 512;
pub const RESET_SCREENSHOT_DIRECTORY: usize = 513;
pub const SETTINGS_NAVIGATION: usize = 514;
pub const EXPORT_CONFIG: usize = 520;
pub const IMPORT_CONFIG: usize = 521;
pub const OPEN_AUTHOR: usize = 522;
pub const OPEN_PROJECT: usize = 523;
pub const OPEN_LICENSES: usize = 524;
pub const REPAIR_STARTUP: usize = 525;

// Hotkey edit fields occupy [HOTKEY_EDIT_BASE .. HOTKEY_EDIT_BASE + 3].
pub(super) const HOTKEY_EDIT_BASE: usize = 210;
// Hotkey "Record" buttons occupy [HOTKEY_BUTTON_BASE .. HOTKEY_BUTTON_BASE + 3].
pub(super) const HOTKEY_BUTTON_BASE: usize = 527;

pub(super) const OCR_LANGUAGE: usize = 213;
pub(super) const TRANSLATION_MODE: usize = 214;
pub(super) const STARTUP_AUTOSTART: usize = 230;
pub(super) const AUTO_UPDATE: usize = 231;
pub(super) const UPDATE_REPO: usize = 232;
pub(super) const WARM_OCR: usize = 233;
pub(super) const OCR_AUTO_COPY: usize = 234;
pub const OCR_TABLES: usize = 235;
pub(super) const WARM_TABLES: usize = 237;
// Toolbar checkboxes occupy [TOOLBAR_BUTTON_BASE .. TOOLBAR_BUTTON_BASE + 5].
pub(super) const TOOLBAR_BUTTON_BASE: usize = 240;
pub(super) const DIRECTORY_PATH: usize = 245;
pub(super) const MIGRATION_PASSWORD: usize = 248;
pub(super) const OPEN_SOURCE_COMPONENTS: usize = 249;
pub(super) const STARTUP_STATUS: usize = 250;
pub(super) const UPDATE_STATUS: usize = 251;
pub(super) const UI_LANGUAGE: usize = 255;
pub(super) const OCR_REPORT: usize = 256;
pub(super) const TRANSLATION_PROMPT: usize = 258;
pub(super) const STREAM_TRANSLATION: usize = 259;

pub(super) const FEEDBACK: usize = 569;
pub(super) const PREVIEW_DELAY: usize = 570;
pub(super) const ONLINE_CONCURRENCY: usize = 572;
pub(super) const OCR_TIMEOUT: usize = 573;

// Service editor controls (used in `ui::services` and `ui::surface`).
pub const SERVICE_LIST: usize = 515;
pub(super) const ADD_SERVICE: usize = 516;
pub(super) const REMOVE_SERVICE: usize = 517;
pub(super) const MOVE_SERVICE_UP: usize = 518;
pub const MOVE_SERVICE_DOWN: usize = 519;
pub const TEST_SERVICE: usize = 526;
pub(super) const SERVICE_NAME: usize = 246;
pub(super) const SERVICE_BASE: usize = 215;
pub(super) const SERVICE_MODEL: usize = 216;
pub(super) const SERVICE_KEY: usize = 217;
pub(super) const SERVICE_HTTP_CONSENT: usize = 252;
pub(super) const SERVICE_ONLINE_HELP: usize = 253;
pub(super) const SERVICE_TEST_STATUS: usize = 254;
pub(super) const SERVICE_THINKING: usize = 571;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_settings_control_ids_are_unique() {
        let mut ids = Vec::from([
            SAVE,
            CHECK_UPDATES,
            CHOOSE_SCREENSHOT_DIRECTORY,
            RESET_SCREENSHOT_DIRECTORY,
            SETTINGS_NAVIGATION,
            EXPORT_CONFIG,
            IMPORT_CONFIG,
            OPEN_AUTHOR,
            OPEN_PROJECT,
            OPEN_LICENSES,
            REPAIR_STARTUP,
            OCR_LANGUAGE,
            TRANSLATION_MODE,
            STARTUP_AUTOSTART,
            AUTO_UPDATE,
            UPDATE_REPO,
            WARM_OCR,
            OCR_AUTO_COPY,
            OCR_TABLES,
            WARM_TABLES,
            DIRECTORY_PATH,
            MIGRATION_PASSWORD,
            OPEN_SOURCE_COMPONENTS,
            STARTUP_STATUS,
            UPDATE_STATUS,
            UI_LANGUAGE,
            OCR_REPORT,
            TRANSLATION_PROMPT,
            STREAM_TRANSLATION,
            FEEDBACK,
            PREVIEW_DELAY,
            ONLINE_CONCURRENCY,
            OCR_TIMEOUT,
            SERVICE_LIST,
            ADD_SERVICE,
            REMOVE_SERVICE,
            MOVE_SERVICE_UP,
            MOVE_SERVICE_DOWN,
            TEST_SERVICE,
            SERVICE_NAME,
            SERVICE_BASE,
            SERVICE_MODEL,
            SERVICE_KEY,
            SERVICE_HTTP_CONSENT,
            SERVICE_ONLINE_HELP,
            SERVICE_TEST_STATUS,
            SERVICE_THINKING,
        ]);
        ids.extend(HOTKEY_EDIT_BASE..HOTKEY_EDIT_BASE + 3);
        ids.extend(HOTKEY_BUTTON_BASE..HOTKEY_BUTTON_BASE + 3);
        ids.extend(TOOLBAR_BUTTON_BASE..TOOLBAR_BUTTON_BASE + 5);

        let unique: HashSet<usize> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate Win32 control ID found");
    }
}
