import { convertFileSrc } from "@tauri-apps/api/core";

/** Turns a local file path (e.g. extracted artwork) into a URL the webview can load. */
export function assetUrl(path: string): string {
  try {
    return convertFileSrc(path);
  } catch {
    return path;
  }
}
