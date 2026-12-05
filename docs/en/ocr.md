---
title: Text recognition
---

## Recognize and copy

Press `Alt + S` and select the area that contains the text. Recognition starts as soon as you release. Clicking "OCR" on the `Alt + A` toolbar recognizes the same selection.

When it finishes:

- The text is copied to the clipboard automatically.
- A result window next to the selection shows the recognized text. Click "Copy text" to copy it again.
- Click back into your document and the result window closes. Your cursor lands where you clicked, so you can paste right away.

If you copy something else while recognition is running, SnipText won't overwrite it, and the result window tells you so.

## Tables

When the selection contains a table, the rows and columns are preserved and the result is written as a Markdown table. Tables without drawn border lines work too. Translation only translates the text inside the cells and keeps the structure, so pasting into a Markdown-aware editor reproduces the table.

```markdown
| Name | Qty | Price |
| --- | --- | --- |
| Apple | 12 | 3.50 |
| Pear | 7 | 2.20 |
```

On a laptop with limited performance, clear "Recognize tables and output Markdown tables" on the "Text recognition" page of the settings and save. The table model is then never loaded, which uses less memory, and results come out as plain text.

## Turning off automatic copying

If you don't want results to replace your clipboard, clear "Copy recognized text automatically" on the "Text recognition" page of the settings and save. Results then only appear in the result window, and you click "Copy text" when you need them.

If the result window can't be shown, the result is still copied to the clipboard.

## Result window

- It's as wide as your selection. When the text doesn't fit, it grows downward first, then uses space above once it reaches the bottom of the screen, and only scrolls if it still doesn't fit.
- If you select a very thin strip, the window still has room for at least one line.
- Click outside it, click the text, or press `Esc` to close it. Clicking a copy button or changing the language keeps it open.

## OCR language

The default is "Chinese and English", which handles mixed text like "按 Ctrl+C 复制". The other options are:

- English
- Traditional Chinese
- Japanese
- Korean
- Russian

Change it on the "Text recognition" page of the settings, or right-click the tray icon to switch directly.

## Faster recognition

By default, each recognition starts the OCR engine, loads the model and exits when done, so it uses no memory in between.

If you select "Preload the OCR engine in the background for faster recognition" on the "Text recognition" page and save, SnipText keeps an engine with the model already loaded running in the background and uses it for each recognition. This uses some extra memory.

- When you switch the OCR language, the engine switches to that language's model.
- While checking and repairing the component or installing an update, the background engine exits first and starts again afterwards.

## OCR component

The OCR component is installed with SnipText. Each time it starts, SnipText checks the component, and reuses the last result if the files haven't changed.

If recognition stops working, open the "Text recognition" page of the settings and click "Check and repair". The log below it shows which files were checked, whether the built-in sample image could be read, and whether a new copy was downloaded. If the component is damaged, SnipText downloads the official repair package from GitHub and verifies its SHA-256 before using it.
