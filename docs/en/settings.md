---
title: Settings
---

Double-click the tray icon to open the settings. Pick a category on the left and make changes on the right. You can change several categories at once, then click "Save settings". "Cancel" discards your changes.

## Hotkeys

The "Capture", "Text recognition" and "Translate" pages each have a hotkey. Click "Record" next to it, press the key combination you want, then save. Press `Esc` while recording to cancel.

If another program already uses the combination, you'll be told when you save. You can still run each feature from the tray menu.

## Start with Windows

On the "Startup" page, select "Start when I sign in to Windows" and save.

If SnipText doesn't start even though it's selected, come back to this page to check the startup entry and click "Repair startup".

## Display language

On the "Language" page, choose 简体中文, 繁體中文, English or 日本語, or follow Windows.

The display language, OCR language and translation languages are set separately and don't affect each other.

## Updates

On the "About" page:

- Click "Check now" to look for a new version.
- With automatic updates on, SnipText checks once at startup and then every 24 hours.

When it finds a new version, SnipText first verifies the file's SHA-256. It installs and restarts only after any screenshot, recognition or translation has finished and the related windows are closed.

## Moving your settings to another PC

On the old PC:

1. Save your current settings.
2. Open "Backup" and enter a backup password.
3. Click "Export encrypted settings" to get a `.snipconfig` file.

The file contains your hotkeys, screenshot folder, translation services and their order, and saved API keys, all encrypted.

On the new PC:

1. Open "Backup" and enter the same password.
2. Click "Import encrypted settings" and choose the backup file.
3. Look through each category, then click "Save settings" to apply.

If the old screenshot folder doesn't exist on the new PC, the new PC's Downloads folder is used instead.

## Where settings are stored

Settings are stored in `%LOCALAPPDATA%\SnipText\settings.json`. API keys aren't in that file; they're kept in Windows Credential Manager.
