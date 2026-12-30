# Device Wall & bulk actions

Open **Devices → Device Wall**. The toolbar is also available in list view; on narrow windows open **Actions**. Actions use the checked online devices (within the active filters in Wall view). Expand the target list in the action window before running. If USB and Wi-Fi report the same hardware serial, the wall prefers USB and sends to the phone once. If a phone does not expose a useful serial, check its ADB addresses manually.

## Select and organize

- Check individual cards, Ctrl-click to toggle, Shift-click a range, or **Select visible** for the current filters. Click a card title for a single selection. A plain click directly on a live image is a touch, **not** a selection.
- Drag the numbered handle to reorder devices. Right-click the title for individual commands or to rename. **Manage groups** adds selected phones to multiple named groups or saves the current filters as a smart group. **Filters** combines group, status, brand, model, Android version and connection type. Clear filters to see all devices again.
- **Layout** controls card width, preview quality, master priority and pausing. Order, aliases, groups, master, exclusions and layout settings persist locally. Live synchronization does not auto-arm after reconnect or restart.

## Mirror and sync

1. For individual use, click **Control** and wait for **Control ready**. Click the live image to focus it for keyboard input. Drag to swipe; hold for long press. Ctrl-click and Shift-click are reserved for selection.
2. Choose **Make master**, check the followers and press **Start sync**. **Selected only** uses checked followers; **All visible** uses all online phones matching the filters, including cards outside the scroll viewport. The master always receives its own inputs; **Exclude from sync** skips a follower but does not remove it from ordinary bulk jobs.
3. Control the master image or choose **Enlarge** for the floating Master mirror. Double-clicking a title also promotes and enlarges it. The separate external scrcpy windows opened from **Devices → Mirror** are independent; their mouse and keyboard events are not broadcast.
4. **Esc** stops live control and recording/replay in the manager. Changing the active follower set stops sync. Moving away from the wall or losing app focus also disarms live control. Use **Tasks → Cancel pending** separately for queued work. In-flight ADB commands may finish.
5. Relative coordinates use the visible Android image, excluding bars. **Pixels** uses the master's pixels clamped to each display. Check orientation and app state first. Under **Smart sync**, enable **Smart Element sync** to resolve taps by resource ID, accessibility description, text or unique control class path, wait up to the configured timeout, and skip, fall back to coordinates, or abort on mismatches. Choose abort if a wrong tap would be costly. Custom-drawn surfaces may not expose accessible elements. This feature synchronizes taps, not arbitrary application state or transaction timing.

## Bulk workflows

- **Install APK:** drag APK files onto the manager or use **Add APKs**. Order independent packages, or choose split mode for one base APK and its matching splits. Check SDK/ABI information, replacement, downgrade, permission and launch options. Android may refuse downgrade, signature changes or permission grants. AAPT2 from Android SDK Build-Tools enables metadata checks. Parallelism is across devices, not packages on one device. Check **Tasks** for each result, retry failures, cancel pending work and export CSV. Retrying a command can repeat side effects.
- **Input text:** focus the intended editor on each phone. Choose shared text, one line per target in the displayed order, individual values, or a template using `{index}`, `{device_name}` (model) and `{serial}`. CSV import uses UTF-8 with columns `serial,text` and matches by serial, not row number. Paste supports Unicode but replaces the Android clipboard and depends on the receiving app. Sensitive mode masks the editor, omits the text from macro recording and discards submitted values rather than retrying them. Do not record secrets in ordinary macros; JSON is plaintext.
- **Tap / swipe:** enter percentages or pixels. A successful dispatch means the command was sent, not that the UI changed. **More actions** includes application management, navigation keys, wake/sleep, rotation, media volume, brightness, reboot, shell, file transfer, device info and logcat. Check the package and device count before confirming data removal, shell commands or overwrites.
- **Capture:** choose a destination for a new batch folder. Compare thumbnails side by side; full PNGs stay on disk. MP4 recording starts separate mirror windows for idle devices. Close them to finalize recordings.
- **Macros:** record wall inputs, stop, edit steps, add delays, wait for an element, launch an app or take a screenshot. Save locally or import/export JSON. Review imported actions before replay. Each device can stop independently at its first failure. Replay results appear in the macro panel.
- **Build & logs → Build → Build & Deploy All:** select devices first. The deployment uses a single signed, verified standalone APK, stages the build output and checks its digest again before installation. It then launches the package, optionally runs a saved macro and captures screenshots. Review results in **Devices → Tasks**. AAB and split builds are not eligible for this shortcut.

## Preview profiles

| Profile | Long edge | FPS cap | Target bitrate |
|---|---:|---:|---:|
| Ultra Light | 240 px | 5 | 150 kbps |
| Farm | 320 px | 8 | 250 kbps |
| Balanced | 384 px | 10 | 350 kbps |
| Smooth | 480 px | 20 | 800 kbps |
| Master | 1080 px | 60 | 6 Mbps |

With priority enabled, the master uses Master and the other previews use one lighter tier (minimum Ultra Light). These are encoder settings, not guaranteed throughput. Hidden tiles stop decoding; video and control use separate sessions. A sleeping display may send no video. Right-click the title and choose **Wake** if appropriate; previews do not automatically wake phones. D3D11VA can fall back to CPU decoding. Each visible stream still consumes one FFmpeg process.
