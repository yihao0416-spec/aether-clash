// Thin wrappers around Tauri 2 window controls used by the custom (borderless)
// title bar. All of these map to permissions declared in
// `src-tauri/capabilities/default.json`.

import { getCurrentWindow, PhysicalPosition, type Window } from '@tauri-apps/api/window';

/**
 * The window these wrappers act on. `getCurrentWindow()` binds to the window
 * that loaded the bundle, so the floating ball and the main shell each get
 * their own — dragging or closing one never touches the other.
 */
const win: Window = getCurrentWindow();

export async function minimizeWindow(): Promise<void> {
  try {
    await win.minimize();
  } catch {
    /* ignore */
  }
}

export async function toggleMaximize(): Promise<void> {
  try {
    await win.toggleMaximize();
  } catch {
    /* ignore */
  }
}

export async function isMaximized(): Promise<boolean> {
  try {
    return await win.isMaximized();
  } catch {
    return false;
  }
}

/**
 * Close the window. The Rust side decides what that means: the main window
 * follows `close_action` (ask / tray / exit), the floating ball hides itself.
 */
export async function closeWindow(): Promise<void> {
  try {
    await win.close();
  } catch {
    /* ignore */
  }
}

export async function setAlwaysOnTop(value: boolean): Promise<void> {
  try {
    await win.setAlwaysOnTop(value);
  } catch {
    /* ignore */
  }
}

/** Physical (device-pixel) position of this window's outer top-left corner. */
export async function outerPosition(): Promise<{ x: number; y: number } | null> {
  try {
    const pos = await win.outerPosition();
    return { x: pos.x, y: pos.y };
  } catch {
    return null;
  }
}

/** Move this window to a physical (device-pixel) position. */
export async function setPhysicalPosition(x: number, y: number): Promise<void> {
  try {
    await win.setPosition(new PhysicalPosition(Math.round(x), Math.round(y)));
  } catch {
    /* ignore */
  }
}
