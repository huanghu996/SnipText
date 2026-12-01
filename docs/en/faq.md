---
title: FAQ
---

## Nothing happens when I press a hotkey

Another program may be using it. Open the settings, look for a warning on the matching page, choose a different combination and save. You can also right-click the tray icon and run the feature from the menu.

## I can't find the tray icon

SnipText may not be running. Open it from the Start menu. If it's set to start with Windows but doesn't, click "Repair startup" on the "Startup" page of the settings.

## Text recognition fails

Open the "Text recognition" page of the settings, click "Check and repair", and follow what the log says. If the component has to be downloaded again, make sure you can reach GitHub.

If that doesn't help, run the [full installer](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) again.

## The recognized text isn't on the clipboard

First check that "Copy recognized text automatically" is selected on the "Text recognition" page.

If you copied something else while recognition was running, SnipText keeps what you copied instead of overwriting it. Click "Copy text" in the result window.

## The recognized text is wrong

- Select only the text you need, leaving out icons and patterned backgrounds.
- Make sure the OCR language matches the text in the image. Japanese, Korean, Russian and Traditional Chinese each need their own language setting.

## The translation goes the wrong way

Click the languages on either side of the result window to change them, or click ⇄ to swap. No need to take another screenshot.

## Online translation fails

Select the service on the "Translate" page of the settings, click "Test API", and check the URL, model and key as the message suggests. If you changed the API URL, you need to enter the key again.

## The first recognition is slow

By default, the model is loaded again for each recognition. Select "Preload the OCR engine in the background for faster recognition" on the "Text recognition" page to make later recognitions faster, at the cost of some extra memory.
