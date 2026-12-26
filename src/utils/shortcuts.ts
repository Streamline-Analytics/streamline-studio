// WKWebView on macOS reserves the left side of the overlaid title bar.
// Windows WebView2 and Linux WebKitGTK have native title bars instead.
export const isMac = typeof navigator !== "undefined" && /^Mac/i.test(navigator.platform);

export function shortcut(text: string, mac = isMac) {
  return mac ? text : text
    .replaceAll("⇧⌘", "Ctrl+Shift+")
    .replaceAll("⌘", "Ctrl+")
    .replaceAll("⇧", "Shift+")
    .replaceAll("⌥", "Alt+")
    .replaceAll("↵", "Enter");
}
