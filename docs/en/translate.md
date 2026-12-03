---
title: Translation
---

## Screenshot translation

Press `Alt + Q` and select the text you want translated. You can also click "Translate" on the `Alt + A` toolbar.

SnipText recognizes the text first, then picks the direction from what it found: by default, English is translated to Chinese and Chinese to English.

In the result window:

- "Copy original" copies the recognized text. It's available as soon as the text is recognized; you don't have to wait for the translation.
- "Copy translation" copies the translation that's currently shown.
- In a narrow window, both are in the "⋯" menu.
- The window shows where the translation came from, such as "Local EN → ZH" or the name you gave an online service.

## Changing the direction

Click the language on the left to change the source language, the one on the right to change the target language, or ⇄ in the middle to swap them. In a very narrow window, these are collapsed into a single language button.

The same recognized text is translated again, so you don't need to take another screenshot.

## Local English to Chinese

The installer includes a local English-to-Chinese model. It needs no API key and works offline. If you auto-updated from a very old version and the local component isn't on your PC yet, it is downloaded once the first time you use it.

The local model only translates English into Simplified Chinese. Chinese to English and other languages need an online service.

To stay fully offline, set "Translation mode" on the "Translate" page of the settings to "Local English to Chinese only".

## Adding an online service

Any Chat Completions–compatible API works, including model servers running on your own PC.

1. Double-click the tray icon to open the settings and choose "Translate" on the left.
2. Click "Add" below the service list.
3. Give it a name you'll recognize, then fill in the API URL and model. Add an API key if the service needs one.
4. Click "Test API". SnipText sends `Hello.` with the settings you just entered; if a translation comes back, everything is set up correctly. The test never sends screenshots or clipboard contents.
5. Click "Save settings".

### Unencrypted URLs

If the URL starts with `http://` and the service runs on another computer, you have to select "Allow unencrypted text and keys for this URL". The permission only applies to that URL. `https://` URLs and local addresses don't need it.

### Reasoning

Each service has its own "Reasoning" setting. The default is "Off".

- Off: custom compatible APIs get `"chat_template_kwargs": {"enable_thinking": false}` in the request.
- Low, Medium, High: let the model spend more time on hard sentences. Models support different levels, so click "Test API" after changing it.
- Service default: doesn't send this setting, so the service uses its own default. Pick it if the API rejects the other levels.

## Translation prompt

At the bottom of the "Translate" page of the settings you can write a custom system prompt. SnipText puts it in front of the built-in translation instruction, for example to set a consistent tone, spell out terminology or request an output format.

- It applies to online translation services only; the local English-to-Chinese model ignores it.
- Leave it blank to use just the built-in instruction.
- Up to 2000 characters.
- Changes take effect after you save; "Test API" also uses the current prompt.

## Order of services

You can add several services and arrange them with "Up" and "Down". Translation starts with the first one; on a timeout, rate limit or unsupported language it moves on to the next, and shows the first result that succeeds.

"Local EN → ZH" is also in the list. It's last by default and can't be removed. Move it to the top to translate English on your PC first.

## Showing the local translation first

When an online service comes before the local one, English-to-Chinese waits up to 3 seconds by default. If no online translation has arrived by then, the local model's translation is shown instead. When the online translation arrives, it replaces the local one. If every online service fails, the local translation stays.

Set "Local preview delay (s)" on the "Translate" page to anywhere from 1 to 60 seconds, or 0 to turn this off.

## Streaming output

On the "Translate" page you can turn "Stream translations as they are generated" on or off. It's on by default.

- When on, online services show the translation as it is generated, so you don't wait for a long paragraph to finish.
- If the service stops partway through, the text shown so far stays.
- When off, the complete translation is shown in one go once it arrives.
- This only affects online services; the local English-to-Chinese model always shows its result in one go.

## Parallel requests

"Parallel requests" sets how many online requests can run at once. The default is 1 and the range is 1 to 8. "Test API" counts as a request too. Once the limit is reached, new requests wait in line.

## Privacy

Online translation only sends the recognized text. Your screenshots never leave your PC.

The service list is stored in `%LOCALAPPDATA%\SnipText\settings.json`, and each API key is stored separately in Windows Credential Manager. If you change a service's API URL, you need to enter its key again.
