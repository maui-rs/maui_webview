## 1.0.1

- Retry failed closes and check session status with `is_closed()`. Unloading the plugin releases its sessions.
- On macOS, closing a session releases its native view even if you keep the controller.
- Keep web views in sync with layout and focus, and hide them on unmount.
- Clip desktop web views during scrolling without resizing the page.
- Resume the pending event read after cancelling a call to `next_event()`.
- Transfer POST bodies, screenshots, PDFs and web archives as bytes on Android and HarmonyOS.

## 1.0.0

- Added embedded browser sessions, HTML and URL loading, navigation and load events.
- Added JavaScript evaluation, message channels, page zoom and cookie management on supported engines.
- Added user scripts, isolated JavaScript worlds on Apple platforms and iframe configuration on Web.
- Added offscreen sessions, website data cleanup and download controls.
- Reply to JavaScript calls and handle dialogs, capture and file selection.
- Serve packaged and dynamic resources with custom schemes.
- Add screenshots, PDF export, archives and printing on supported engines.
- Control media, scrollbars and navigation snapshots.
