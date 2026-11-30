import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import type {
  BatchConversionResult,
  BrowserDropCandidate,
  CatalogFormatItem,
  ConversionCompletePayload,
  EngineStatusPayload,
  FlipSettings,
  HubNavigatePayload,
  InspectFilesResult,
  PermissionsStatus,
  PreviewSessionPayload,
  QuickActionsStatus,
  QuickToolDefinition,
  RecentConversion,
  ThumbnailResult,
  UpdateCheckResult,
  WheelStatePayload,
} from "./types";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__);
}

async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauriRuntime()) {
    throw new Error(`Tauri IPC unavailable for command ${cmd} in standalone browser mode`);
  }
  return invoke<T>(cmd, args);
}

export type UnlistenFn = () => void;

export async function listenEvent<T>(
  event: string,
  handler: (payload: T) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<T>(event, (ev) => handler(ev.payload));
}

export async function listenDragDrop(
  onDropPaths: (paths: string[], position?: { x: number; y: number }) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const win = getCurrentWebviewWindow();
  return win.onDragDropEvent((event) => {
    if (event.payload.type === "drop" && Array.isArray(event.payload.paths)) {
      const pos =
        "position" in event.payload && event.payload.position
          ? { x: event.payload.position.x, y: event.payload.position.y }
          : undefined;
      onDropPaths(event.payload.paths, pos);
    }
  });
}

// ---------------------------------------------------------------------------
// Wheel & Conversion Commands
// ---------------------------------------------------------------------------

export const api = {
  getWheelState: () => tauriInvoke<WheelStatePayload>("get_wheel_state"),

  wheelSetFace: (face: "formats" | "tools") =>
    tauriInvoke<WheelStatePayload>("wheel_set_face", { face }),

  inspectFiles: (paths: string[]) =>
    tauriInvoke<InspectFilesResult>("inspect_files", { paths }),

  getThumbnail: (path: string, size = 128) =>
    tauriInvoke<ThumbnailResult>("get_thumbnail", { path, size }),

  wheelDropBrowserPayload: (html: string, url: string, text: string) =>
    tauriInvoke<WheelStatePayload>("wheel_drop_browser_payload", { html, url, text }),

  wheelFlipClipboard: () => tauriInvoke<WheelStatePayload>("wheel_flip_clipboard"),

  executeConversion: (opts: {
    files: string[];
    targetSpec: string;
    params?: unknown;
    packZip?: boolean;
    isClipboard?: boolean;
    clipboardTempStaging?: boolean;
    browserCandidate?: BrowserDropCandidate | null;
    fromBatch?: boolean;
  }) =>
    tauriInvoke<ConversionCompletePayload>("execute_conversion", {
      files: opts.files,
      targetSpec: opts.targetSpec,
      params: opts.params ?? null,
      packZip: opts.packZip ?? false,
      isClipboard: opts.isClipboard ?? false,
      clipboardTempStaging: opts.clipboardTempStaging ?? false,
      browserCandidate: opts.browserCandidate ?? null,
      fromBatch: opts.fromBatch ?? false,
    }),

  executeRecipe: (files: string[], recipeId: string) =>
    tauriInvoke<ConversionCompletePayload>("execute_recipe", { files, recipeId }),

  undoLastTrash: () => tauriInvoke<number>("undo_last_trash"),

  cancelConversion: () => tauriInvoke<void>("cancel_conversion"),

  // QuickLook Preview
  openPreviewWindow: (path: string, toolId?: string | null) =>
    tauriInvoke<PreviewSessionPayload>("open_preview_window", {
      path,
      toolId: toolId ?? null,
    }),

  consumePreviewSession: () =>
    tauriInvoke<PreviewSessionPayload | null>("consume_preview_session"),

  closePreviewSession: () => tauriInvoke<void>("close_preview_session"),

  generatePreviewTurntable: (path: string) =>
    tauriInvoke<string>("generate_preview_turntable", { path }),

  saveCropOrToolFromPreview: (sourcePath: string, toolId: string, params: unknown) =>
    tauriInvoke<BatchConversionResult>("save_crop_or_tool_from_preview", {
      sourcePath,
      toolId,
      params,
    }),

  // Settings & Catalog
  getSettings: () => tauriInvoke<FlipSettings>("get_settings"),

  saveSettings: (settings: FlipSettings) =>
    tauriInvoke<FlipSettings>("save_settings", { settings }),

  resetSettings: () => tauriInvoke<FlipSettings>("reset_settings"),

  exportSettings: (destPath: string, includeMachinePaths = false) =>
    tauriInvoke<void>("export_settings", { destPath, includeMachinePaths }),

  importSettings: (srcPath: string) =>
    tauriInvoke<FlipSettings>("import_settings", { srcPath }),

  getEngineStatus: () => tauriInvoke<EngineStatusPayload>("get_engine_status"),

  getAllFormats: () => tauriInvoke<CatalogFormatItem[]>("get_all_formats"),

  getAllQuickTools: () => tauriInvoke<QuickToolDefinition[]>("get_all_quick_tools"),

  getRecentConversions: () => tauriInvoke<RecentConversion[]>("get_recent_conversions"),

  clearRecentConversions: () => tauriInvoke<void>("clear_recent_conversions"),

  consumeHubNavigation: () => tauriInvoke<HubNavigatePayload | null>("consume_hub_navigation"),

  // Window & Monitor coordination
  openWindow: (label: "wheel" | "hub" | "preview" | "welcome" | "gaze", tab?: string, files?: string[]) =>
    tauriInvoke<void>("open_window", {
      label,
      tab: tab ?? null,
      files: files ?? null,
    }),

  openGazeWheel: () => tauriInvoke<void>("open_gaze_wheel"),

  moveGazeWindow: (x: number, y: number) => tauriInvoke<void>("move_gaze_window", { x, y }),

  playWheelFeedback: (kind: string) => tauriInvoke<void>("play_wheel_feedback", { kind }),

  dismissWheel: (reason: string) => tauriInvoke<void>("dismiss_wheel", { reason }),

  // macOS Permissions, Quick Actions, Updates & Finder helpers
  getPermissionsStatus: () => tauriInvoke<PermissionsStatus>("get_permissions_status"),

  requestPermission: (
    kind:
      | "accessibility_prompt"
      | "open_accessibility"
      | "open_automation"
      | "open_input_monitoring"
      | "repair_accessibility",
  ) => tauriInvoke<PermissionsStatus>("request_permission", { kind }),

  getQuickActionsStatus: () => tauriInvoke<QuickActionsStatus>("get_quick_actions_status"),

  installFinderQuickActions: (installCli = true) =>
    tauriInvoke<QuickActionsStatus>("install_finder_quick_actions", { installCli }),

  uninstallFinderQuickActions: (removeCli = false) =>
    tauriInvoke<QuickActionsStatus>("uninstall_finder_quick_actions", { removeCli }),

  checkForUpdates: (repoUrl?: string) =>
    tauriInvoke<UpdateCheckResult>("check_for_updates", { repoUrl: repoUrl ?? null }),

  openReleaseUrl: (url: string) => tauriInvoke<void>("open_release_url", { url }),

  openSupportUrl: () => tauriInvoke<void>("open_support_url"),

  revealInFinder: (paths: string[]) => tauriInvoke<void>("reveal_in_finder", { paths }),

  revealLogs: () => tauriInvoke<void>("reveal_logs"),

  getDiagnosticsReport: () => tauriInvoke<string>("get_diagnostics_report"),

  pickFilesDialog: () => tauriInvoke<string[]>("pick_files_dialog"),

  pickFolderDialog: () => tauriInvoke<string | null>("pick_folder_dialog"),
};

export function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function formatBytesHuman(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes === 0) return "0 B";
  const sign = bytes < 0 ? "-" : "";
  const abs = Math.abs(bytes);
  const units = ["B", "KB", "MB", "GB", "TB"];
  let idx = 0;
  let val = abs;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${sign}${val >= 100 || idx === 0 ? Math.round(val) : val.toFixed(1)} ${units[idx]}`;
}
