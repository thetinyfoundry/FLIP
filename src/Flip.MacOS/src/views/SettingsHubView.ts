import { iconSvg } from "../icons";
import { resolveUiLocale, tStrings } from "../i18n";
import {
  api,
  escapeHtml,
  formatBytesHuman,
  isTauriRuntime,
  listenDragDrop,
  listenEvent,
} from "../ipc";
import type {
  BatchProgressEvent,
  CatalogFormatItem,
  ConflictPolicy,
  ConversionCompletePayload,
  EngineStatusPayload,
  FlipRecipe,
  FlipSettings,
  FormatGrade,
  HardwareAcceleration,
  HubNavigatePayload,
  InspectFilesResult,
  OutputDirectoryMode,
  PermissionsStatus,
  QuickActionsStatus,
  QuickToolDefinition,
  RecentConversion,
  UpdateCheckResult,
  WatchFolderRule,
} from "../types";

type HubSection = "wheel" | "input" | "output" | "engines" | "watch" | "history" | "guide";

const SPECIALIST_FIELDS = [
  { id: "raw_photography", en: "RAW Photography (CR2, NEF, ARW, DNG)", it: "Fotografia RAW (CR2, NEF, ARW, DNG)" },
  { id: "data_and_dev", en: "Data & Dev (JSONL, YAML, TOML, SQL, INI)", it: "Dati & Dev (JSONL, YAML, TOML, SQL, INI)" },
  { id: "three_d_and_game_dev", en: "3D & Game Dev (STL, OBJ, PLY, GLB, 3MF)", it: "3D & Game Dev (STL, OBJ, PLY, GLB, 3MF)" },
  { id: "ebook_and_publishing", en: "Ebook & Publishing (EPUB, MOBI, AZW3, FB2)", it: "Ebook & Editoria (EPUB, MOBI, AZW3, FB2)" },
  { id: "cad_and_vector", en: "CAD & Vector (DXF, EPS, SVG)", it: "CAD & Vettoriale (DXF, EPS, SVG)" },
  { id: "web_and_fonts", en: "Web & Fonts (WOFF2, TTF, OTF, AVIF)", it: "Web & Font (WOFF2, TTF, OTF, AVIF)" },
  { id: "legacy_and_regional", en: "Legacy & Regional (HWP, RTF, PNM, TGA)", it: "Legacy & Regionali (HWP, RTF, PNM, TGA)" },
];

const DEFAULT_WATCH_TARGETS = [
  "webp",
  "png",
  "jpg",
  "pdf",
  "mp4",
  "mp3",
  "wav",
  "txt",
  "json",
  "csv",
  "xlsx",
  "docx",
];

function createDefaultSettings(): FlipSettings {
  return {
    schemaVersion: 2,
    soundEnabled: true,
    gestureEnabled: true,
    triggerKey: "DOWN",
    idleShortcut: "Option+F",
    clipboardShortcut: {
      enabled: true,
      key: "F",
      command: true,
      control: false,
      shift: true,
      option: false,
    },
    wheelMouseButton: 0,
    hapticIntensity: "normal",
    logitechHapticsEnabled: true,
    language: "auto",
    launchAtLogin: false,
    hasCompletedFirstRunTour: false,
    checkUpdatesAutomatically: false,
    outputMode: "sameAsSource",
    customOutputFolder: null,
    subfolderName: "FLIP",
    conflictPolicy: "autoNumber",
    replaceOriginal: false,
    keepOnlyIfSmaller: false,
    stripMetadata: false,
    stripGpsExif: false,
    hardwareAcceleration: "auto",
    lastSuccessfulTargetBySourceExt: {},
    wheelMaxGrade: "General",
    enabledSpecialistFields: [],
    favoriteFormats: ["webp", "png", "jpg", "pdf", "mp4", "mp3", "zip"],
    wheelSectorOrder: [],
    hiddenFormats: [],
    enableFlipWithTabOrScroll: true,
    enableScreenEdgeAura: true,
    enableGazeOrb: false,
    gazeDwellMs: 1100,
    showQuickToolsFace: true,
    enabledBackSideTools: [
      "crop",
      "rotate",
      "merge_pdf",
      "pack_zip",
      "target_size",
      "remove_bg",
      "ocr",
      "palette",
      "clean_meta",
      "waveform",
      "turntable_3d",
      "redact",
    ],
    imageQuality: 88,
    imageMaxDimension: 0,
    imageGrayscale: false,
    icoSizes: [16, 32, 48, 64, 128, 256],
    pdfDpi: 150,
    pdfAProfile: "PDF/A-2b",
    ocrLanguage: "it-IT,en-US",
    videoBitrateKbps: 0,
    videoCrf: 23,
    audioBitrateKbps: 192,
    videoResolutionPreset: "original",
    gifFps: 15,
    gifMaxWidth: 720,
    archiveCompressionLevel: 6,
    whisperLanguage: "auto",
    whisperModelPath: null,
    ffmpegPath: null,
    pandocPath: null,
    libreofficePath: null,
    calibrePath: null,
    ghostscriptPath: null,
    whisperCliPath: null,
    watchFolders: [],
    recipes: [],
    recentConversions: [],
    clipboardFlipEnabled: true,
    browserDropEnabled: true,
    evidenceLoggingEnabled: false,
    totalConversionsCount: 0,
    totalBytesSaved: 0,
  };
}

export async function mountSettingsHubView(root: HTMLElement): Promise<void> {
  let settings: FlipSettings = createDefaultSettings();
  let formats: CatalogFormatItem[] = [];
  let quickTools: QuickToolDefinition[] = [];
  let recent: RecentConversion[] = [];
  let engines: EngineStatusPayload | null = null;
  let perms: PermissionsStatus | null = null;
  let qa: QuickActionsStatus | null = null;
  let updateResult: UpdateCheckResult | null = null;
  let diagnosticsText = "";

  let activeSection: HubSection = "wheel";
  let formatSearch = "";
  let formatCatFilter = "all";
  let toastMsg = "";
  let toastTimer: ReturnType<typeof setTimeout> | null = null;

  // Batch runner state
  let batchFiles: string[] = [];
  let batchInspect: InspectFilesResult | null = null;
  let batchGroupExt: string | null = null;
  let batchTarget = "";
  let batchPackZip = false;
  let batchConverting = false;
  let batchProgress = 0;
  let batchStageText = "";
  let batchLastResult: ConversionCompletePayload | null = null;

  const showToast = (msg: string) => {
    toastMsg = msg;
    const el = root.querySelector<HTMLElement>("#hub-toast");
    if (el) {
      el.textContent = msg;
      el.classList.add("visible");
    }
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      root.querySelector<HTMLElement>("#hub-toast")?.classList.remove("visible");
    }, 2400);
  };

  const inspectBatchFiles = async (paths: string[]) => {
    batchFiles = Array.from(new Set(paths));
    batchGroupExt = null;
    if (!isTauriRuntime() || batchFiles.length === 0) {
      batchInspect = null;
      batchTarget = "";
      render();
      return;
    }
    try {
      batchInspect = await api.inspectFiles(batchFiles);
      batchTarget = batchInspect.compatibleFormats[0]?.extension ?? "";
    } catch (e) {
      showToast(String(e));
    }
    render();
  };

  const loadAll = async () => {
    if (!isTauriRuntime()) return;
    const [sR, fR, qR, rR, eR, pR, qaR, navR] = await Promise.allSettled([
      api.getSettings(),
      api.getAllFormats(),
      api.getAllQuickTools(),
      api.getRecentConversions(),
      api.getEngineStatus(),
      api.getPermissionsStatus(),
      api.getQuickActionsStatus(),
      api.consumeHubNavigation(),
    ]);
    if (sR.status === "fulfilled") settings = sR.value;
    if (fR.status === "fulfilled") formats = fR.value;
    if (qR.status === "fulfilled") quickTools = qR.value;
    if (rR.status === "fulfilled") recent = rR.value;
    if (eR.status === "fulfilled") engines = eR.value;
    if (pR.status === "fulfilled") perms = pR.value;
    if (qaR.status === "fulfilled") qa = qaR.value;
    if (navR.status === "fulfilled" && navR.value) {
      await applyNavigation(navR.value);
    }
  };

  const applyNavigation = async (nav: HubNavigatePayload) => {
    const tabMap: Record<string, HubSection> = {
      wheel: "wheel",
      input: "input",
      output: "output",
      engines: "engines",
      watch: "watch",
      automation: "watch",
      history: "history",
      presets: "history",
      batch: "history",
      guide: "guide",
      about: "guide",
    };
    activeSection = tabMap[nav.tab.toLowerCase()] ?? "wheel";
    if (nav.files.length > 0) {
      await inspectBatchFiles(nav.files);
    }
    if (nav.checkUpdates && isTauriRuntime()) {
      void api.checkForUpdates().then((res) => {
        updateResult = res;
        render();
      });
    }
  };

  await loadAll();

  const persist = async (patch: Partial<FlipSettings>, rerender = true) => {
    const next: FlipSettings = { ...settings, ...patch };
    settings = next;
    if (isTauriRuntime()) {
      try {
        settings = await api.saveSettings(next);
        showToast(tStrings(settings.language).saveBanner);
      } catch (err) {
        showToast(String(err));
      }
    }
    if (rerender) render();
  };

  const renderSection = (): string => {
    const locale = resolveUiLocale(settings.language);
    const t = tStrings(locale);

    switch (activeSection) {
      case "wheel": {
        const categories = Array.from(new Set(formats.map((f) => f.category))).sort();
        const q = formatSearch.trim().toLowerCase();
        const filtered = formats.filter((f) => {
          if (formatCatFilter !== "all" && f.category !== formatCatFilter) return false;
          if (!q) return true;
          return (
            f.extension.toLowerCase().includes(q) ||
            f.displayName.toLowerCase().includes(q) ||
            f.shortLabel.toLowerCase().includes(q)
          );
        });

        return `
          <div class="card">
            <h2 class="card-title">${escapeHtml(t.wheelGradeLabel)}</h2>
            <div class="field">
              <select class="select" id="w-grade">
                ${(["Everyday", "General", "Specialist", "Legacy"] as FormatGrade[])
                  .map(
                    (g) =>
                      `<option value="${g}" ${settings.wheelMaxGrade === g ? "selected" : ""}>${g}</option>`,
                  )
                  .join("")}
              </select>
            </div>
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.specialistTitle)}</h2>
            <p class="card-desc">${escapeHtml(t.specialistDesc)}</p>
            <div class="grid-2">
              ${SPECIALIST_FIELDS.map((sf) => {
                const on = settings.enabledSpecialistFields.includes(sf.id);
                return `
                  <label class="switch-row" style="padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:var(--input-bg);">
                    <span class="switch-title" style="font-size:12px;">${escapeHtml(locale === "it" ? sf.it : sf.en)}</span>
                    <span class="toggle">
                      <input type="checkbox" data-spec-field="${sf.id}" ${on ? "checked" : ""} />
                      <span class="toggle-slider"></span>
                    </span>
                  </label>
                `;
              }).join("")}
            </div>
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.formatCatalogTitle)} (${formats.length})</h2>
            <div class="input-row">
              <input class="input" id="fmt-search" value="${escapeHtml(formatSearch)}" placeholder="${escapeHtml(t.formatSearchPlaceholder)}" />
              <select class="select" id="fmt-cat" style="max-width:210px;">
                <option value="all">${escapeHtml(t.showAllCategories)}</option>
                ${categories
                  .map(
                    (c) =>
                      `<option value="${escapeHtml(c)}" ${formatCatFilter === c ? "selected" : ""}>${escapeHtml(c)}</option>`,
                  )
                  .join("")}
              </select>
            </div>
            <div class="format-grid">
              ${filtered
                .map((f) => {
                  const fav = settings.favoriteFormats.includes(f.extension);
                  const hid = settings.hiddenFormats.includes(f.extension);
                  return `
                    <div class="format-tile ${hid ? "hidden-fmt" : ""}">
                      <div class="format-tile-main">
                        <span class="format-ext">.${escapeHtml(f.extension.toUpperCase())}</span>
                        <span class="format-name" title="${escapeHtml(f.displayName)}">${escapeHtml(f.displayName)}</span>
                      </div>
                      <div class="format-tile-actions">
                        <button class="icon-chip ${fav ? "fav-on" : ""}" data-fav-ext="${escapeHtml(f.extension)}" title="Favorite">★</button>
                        <button class="icon-chip ${hid ? "hide-on" : ""}" data-hide-ext="${escapeHtml(f.extension)}" title="Hide">${hid ? "✕" : "👁"}</button>
                      </div>
                    </div>
                  `;
                })
                .join("")}
            </div>
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.toolsFaceTitle)}</h2>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.showQuickToolsLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="w-show-tools" ${settings.showQuickToolsFace ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="grid-3">
              ${quickTools
                .map((qt) => {
                  const on = settings.enabledBackSideTools.includes(qt.id);
                  return `
                    <label class="list-item" style="cursor:pointer;">
                      <span style="display:flex;align-items:center;gap:7px;">
                        <span style="color:${escapeHtml(qt.accentHex)}">${iconSvg(qt.iconGlyph, 14)}</span>
                        <span style="font-size:12px;font-weight:600;">${escapeHtml(locale === "it" ? qt.nameIt : qt.nameEn)}</span>
                      </span>
                      <span class="toggle">
                        <input type="checkbox" data-back-tool="${escapeHtml(qt.id)}" ${on ? "checked" : ""} />
                        <span class="toggle-slider"></span>
                      </span>
                    </label>
                  `;
                })
                .join("")}
            </div>
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.interactionTitle)}</h2>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.tabScrollLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="w-tab-scroll" ${settings.enableFlipWithTabOrScroll ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.edgeAuraLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="w-edge-aura" ${settings.enableScreenEdgeAura ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.gazeOrbLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="w-gaze-orb" ${settings.enableGazeOrb ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="field" style="margin-top:6px;">
              <span class="field-label">${escapeHtml(t.gazeDwellLabel)}: <strong>${settings.gazeDwellMs} ms</strong></span>
              <input type="range" id="w-gaze-ms" min="600" max="2500" step="50" value="${settings.gazeDwellMs}" />
            </div>
          </div>
        `;
      }

      case "input": {
        const cb = settings.clipboardShortcut;
        return `
          <div class="card">
            <h2 class="card-title">${escapeHtml(t.secInputTitle)}</h2>
            <div class="grid-2">
              <div class="field">
                <label class="field-label">${escapeHtml(t.dragTriggerLabel)}</label>
                <select class="select" id="i-trigger-key">
                  ${["DOWN", "UP", "LEFT", "RIGHT", "SPACE", "TAB", "OEM102", "FN", "OPTION", "COMMAND", "CONTROL", "SHIFT", "F1", "F2", "F8", "F12"]
                    .map(
                      (k) =>
                        `<option value="${k}" ${settings.triggerKey.toUpperCase() === k ? "selected" : ""}>${k}</option>`,
                    )
                    .join("")}
                </select>
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.idleShortcutLabel)}</label>
                <div class="input-row">
                  <input class="input" id="i-idle-shortcut" value="${escapeHtml(settings.idleShortcut)}" placeholder="Option+F" />
                  <button class="btn btn-sm" id="i-apply-idle">OK</button>
                </div>
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.mouseButtonLabel)}</label>
                <select class="select" id="i-mouse-btn">
                  <option value="0" ${settings.wheelMouseButton < 2 ? "selected" : ""}>Off</option>
                  <option value="2" ${settings.wheelMouseButton === 2 ? "selected" : ""}>Middle Click (Button 2)</option>
                  <option value="3" ${settings.wheelMouseButton === 3 ? "selected" : ""}>Mouse Back (Button 3)</option>
                  <option value="4" ${settings.wheelMouseButton === 4 ? "selected" : ""}>Mouse Forward (Button 4)</option>
                  <option value="5" ${settings.wheelMouseButton === 5 ? "selected" : ""}>Mouse Extra (Button 5)</option>
                </select>
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.languageLabel)}</label>
                <select class="select" id="i-lang">
                  <option value="auto" ${settings.language === "auto" ? "selected" : ""}>Auto (macOS)</option>
                  <option value="en" ${settings.language === "en" ? "selected" : ""}>English</option>
                  <option value="it" ${settings.language === "it" ? "selected" : ""}>Italiano</option>
                </select>
              </div>
            </div>

            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.clipboardFlipLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="i-clip-en" ${settings.clipboardFlipEnabled ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="grid-3" style="padding:8px 10px;border-radius:8px;background:var(--input-bg);border:1px solid var(--border);">
              <label style="display:flex;align-items:center;gap:6px;"><input type="checkbox" id="cb-cmd" ${cb.command ? "checked" : ""}/> ⌘ Command</label>
              <label style="display:flex;align-items:center;gap:6px;"><input type="checkbox" id="cb-shift" ${cb.shift ? "checked" : ""}/> ⇧ Shift</label>
              <label style="display:flex;align-items:center;gap:6px;"><input type="checkbox" id="cb-opt" ${cb.option ? "checked" : ""}/> ⌥ Option</label>
              <label style="display:flex;align-items:center;gap:6px;"><input type="checkbox" id="cb-ctrl" ${cb.control ? "checked" : ""}/> ⌃ Control</label>
              <div class="input-row">
                <span class="field-label">Key</span>
                <input class="input" id="cb-key" value="${escapeHtml(cb.key)}" maxlength="4" style="max-width:64px;text-align:center;" />
              </div>
            </div>

            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.browserDropLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="i-browser-drop" ${settings.browserDropEnabled ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.feedbackTitle)}</h2>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.soundEnabledLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="i-sound" ${settings.soundEnabled ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="grid-2">
              <div class="field">
                <label class="field-label">${escapeHtml(t.hapticIntensityLabel)}</label>
                <select class="select" id="i-haptic">
                  ${["off", "light", "normal", "strong"]
                    .map(
                      (lvl) =>
                        `<option value="${lvl}" ${settings.hapticIntensity === lvl ? "selected" : ""}>${lvl.toUpperCase()}</option>`,
                    )
                    .join("")}
                </select>
              </div>
              <div class="switch-row" style="padding-top:18px;">
                <span class="switch-title">${escapeHtml(t.logitechHapticsLabel)}</span>
                <label class="toggle">
                  <input type="checkbox" id="i-logitech" ${settings.logitechHapticsEnabled ? "checked" : ""} />
                  <span class="toggle-slider"></span>
                </label>
              </div>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.launchAtLoginLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="i-login" ${settings.launchAtLogin ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.autoCheckUpdatesLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="i-autoupdate" ${settings.checkUpdatesAutomatically ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
          </div>

          <div class="card">
            <h2 class="card-title">
              <span>${escapeHtml(t.permissionsTitle)}</span>
              <button class="btn btn-sm btn-ghost" id="i-perm-refresh">${iconSvg("refresh", 13)} <span>${escapeHtml(t.permRefreshBtn)}</span></button>
            </h2>
            <div class="list-item">
              <div>
                <div class="switch-title">${escapeHtml(t.permAccessibility)}</div>
              </div>
              <div style="display:flex;gap:8px;align-items:center;">
                <span class="pill ${perms?.accessibility ? "pill-ok" : "pill-warn"}">${escapeHtml(
                  perms?.accessibility ? t.permGranted : t.permNeeded,
                )}</span>
                <button class="btn btn-sm" data-perm="open_accessibility">${escapeHtml(t.permGrantBtn)}</button>
                <button class="btn btn-sm btn-ghost" data-perm="repair_accessibility" title="${escapeHtml(t.permRepairHint)}">${escapeHtml(t.permRepairBtn)}</button>
              </div>
            </div>
            <div class="switch-sub" style="margin-top:6px;">${escapeHtml(t.permRepairHint)}</div>
            <div class="list-item">
              <div>
                <div class="switch-title">${escapeHtml(t.permAutomation)}</div>
              </div>
              <div style="display:flex;gap:8px;align-items:center;">
                <span class="pill ${perms?.automationFinder === "granted" ? "pill-ok" : "pill-warn"}">${escapeHtml(
                  perms?.automationFinder === "granted" ? t.permGranted : t.permNeeded,
                )}</span>
                <button class="btn btn-sm" data-perm="open_automation">${escapeHtml(t.permGrantBtn)}</button>
              </div>
            </div>
            <div class="list-item">
              <div>
                <div class="switch-title">${escapeHtml(t.permInputMonitoring)}</div>
              </div>
              <div style="display:flex;gap:8px;align-items:center;">
                <span class="pill ${perms?.inputMonitoring ? "pill-ok" : "pill-warn"}">${escapeHtml(
                  perms?.inputMonitoring ? t.permGranted : t.permNeeded,
                )}</span>
                <button class="btn btn-sm" data-perm="open_input_monitoring">${escapeHtml(t.permGrantBtn)}</button>
              </div>
            </div>
            <div class="list-item">
              <div>
                <div class="switch-title">${escapeHtml(t.quickActionsTitle)}</div>
                <div class="switch-sub">${escapeHtml(qa?.servicesDir ?? "~/Library/Services")}</div>
              </div>
              <div style="display:flex;gap:8px;align-items:center;">
                <span class="pill ${qa?.convertInstalled ? "pill-ok" : ""}">${escapeHtml(
                  qa?.convertInstalled ? t.qaInstalled : t.qaNotInstalled,
                )}</span>
                <button class="btn btn-sm btn-accent" id="i-qa-install">${escapeHtml(t.installQaBtn)}</button>
                ${
                  qa?.convertInstalled
                    ? `<button class="btn btn-sm btn-ghost" id="i-qa-remove">${escapeHtml(t.uninstallQaBtn)}</button>`
                    : ""
                }
              </div>
            </div>
          </div>
        `;
      }

      case "output":
        return `
          <div class="card">
            <h2 class="card-title">${escapeHtml(t.secOutputTitle)}</h2>
            <div class="grid-2">
              <div class="field">
                <label class="field-label">${escapeHtml(t.outputModeLabel)}</label>
                <select class="select" id="o-mode">
                  <option value="sameAsSource" ${settings.outputMode === "sameAsSource" ? "selected" : ""}>Same Folder as Source</option>
                  <option value="customFolder" ${settings.outputMode === "customFolder" ? "selected" : ""}>Custom Output Folder</option>
                  <option value="subfolderOnBatch" ${settings.outputMode === "subfolderOnBatch" ? "selected" : ""}>Subfolder on Multi-File Batch</option>
                </select>
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.conflictPolicyLabel)}</label>
                <select class="select" id="o-conflict">
                  <option value="autoNumber" ${settings.conflictPolicy === "autoNumber" ? "selected" : ""}>AutoNumber (_1, _2)</option>
                  <option value="overwrite" ${settings.conflictPolicy === "overwrite" ? "selected" : ""}>Overwrite Existing</option>
                  <option value="skip" ${settings.conflictPolicy === "skip" ? "selected" : ""}>Skip Existing</option>
                </select>
              </div>
            </div>
            <div class="grid-2">
              <div class="field">
                <label class="field-label">${escapeHtml(t.customFolderLabel)}</label>
                <div class="input-row">
                  <input class="input" id="o-custom-dir" value="${escapeHtml(settings.customOutputFolder ?? "")}" placeholder="/path/to/output" />
                  <button class="btn btn-sm" id="o-pick-dir">${escapeHtml(t.pickFolderBtn)}</button>
                </div>
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.subfolderNameLabel)}</label>
                <input class="input" id="o-subfolder" value="${escapeHtml(settings.subfolderName)}" />
              </div>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.replaceOriginalLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="o-replace" ${settings.replaceOriginal ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.keepSmallerLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="o-smaller" ${settings.keepOnlyIfSmaller ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.stripMetaLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="o-strip-meta" ${settings.stripMetadata ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.stripGpsLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="o-strip-gps" ${settings.stripGpsExif ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
          </div>
        `;

      case "engines": {
        const tInfo = engines?.tools;
        const toolRows: { key: keyof FlipSettings; label: string; detected: string | null }[] = [
          { key: "ffmpegPath", label: "FFmpeg (Audio/Video)", detected: tInfo?.ffmpeg ?? null },
          { key: "pandocPath", label: "Pandoc (Docs/Markup)", detected: tInfo?.pandoc ?? null },
          { key: "libreofficePath", label: "LibreOffice (Office Suite)", detected: tInfo?.libreoffice ?? null },
          { key: "calibrePath", label: "Calibre ebook-convert", detected: tInfo?.calibre ?? null },
          { key: "ghostscriptPath", label: "Ghostscript (PDF/A & PS)", detected: tInfo?.ghostscript ?? null },
          { key: "whisperCliPath", label: "whisper-cli (Speech to Text)", detected: tInfo?.whisperCli ?? null },
          { key: "whisperModelPath", label: "Whisper GGML Model", detected: tInfo?.whisperModel ?? null },
        ];
        return `
          <div class="card">
            <h2 class="card-title">${escapeHtml(t.hwAccelLabel)}</h2>
            <select class="select" id="e-hw">
              <option value="auto" ${settings.hardwareAcceleration === "auto" ? "selected" : ""}>Auto (Apple VideoToolbox / Metal)</option>
              <option value="preferGpu" ${settings.hardwareAcceleration === "preferGpu" ? "selected" : ""}>Prefer GPU Hardware Encode</option>
              <option value="cpuOnly" ${settings.hardwareAcceleration === "cpuOnly" ? "selected" : ""}>CPU Only (Max Compatibility)</option>
            </select>
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.nativeEnginesTitle)}</h2>
            <div style="display:flex;gap:8px;flex-wrap:wrap;">
              <span class="pill ${engines?.imageIo ? "pill-ok" : ""}">Apple ImageIO</span>
              <span class="pill ${engines?.pdfKit ? "pill-ok" : ""}">Apple PDFKit</span>
              <span class="pill ${engines?.visionOcr ? "pill-ok" : ""}">Apple Vision OCR</span>
              <span class="pill ${engines?.avFoundation ? "pill-ok" : ""}">AVFoundation</span>
              <span class="pill ${tInfo?.bridge ? "pill-ok" : "pill-warn"}">Swift Native Bridge</span>
              <span class="pill ${tInfo?.pages ? "pill-ok" : ""}">Pages ${tInfo?.pages ? "✓" : "—"}</span>
              <span class="pill ${tInfo?.numbers ? "pill-ok" : ""}">Numbers ${tInfo?.numbers ? "✓" : "—"}</span>
              <span class="pill ${tInfo?.keynote ? "pill-ok" : ""}">Keynote ${tInfo?.keynote ? "✓" : "—"}</span>
            </div>
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.externalToolsTitle)}</h2>
            ${toolRows
              .map(
                (tr) => `
                <div class="field">
                  <div style="display:flex;justify-content:space-between;align-items:center;">
                    <span class="field-label">${escapeHtml(tr.label)}</span>
                    <span class="pill ${tr.detected ? "pill-ok" : ""}">${escapeHtml(
                      tr.detected ? `${t.installedLabel}` : t.missingLabel,
                    )}</span>
                  </div>
                  <div class="input-row">
                    <input class="input" data-tool-key="${tr.key}" value="${escapeHtml(
                      String((settings[tr.key] as string | null) ?? ""),
                    )}" placeholder="${escapeHtml(tr.detected ?? "Auto-detect on PATH / Homebrew")}" />
                    <button class="btn btn-sm" data-tool-browse="${tr.key}">${escapeHtml(t.browseBtn)}</button>
                  </div>
                </div>`,
              )
              .join("")}
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.engineParamsTitle)}</h2>
            <div class="grid-2">
              <div class="field">
                <label class="field-label">${escapeHtml(t.imageQualityLabel)}: <strong>${settings.imageQuality}%</strong></label>
                <input type="range" id="e-img-q" min="10" max="100" value="${settings.imageQuality}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.imageMaxDimLabel)}</label>
                <input type="number" class="input" id="e-img-max" min="0" max="16384" value="${settings.imageMaxDimension}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.pdfDpiLabel)}</label>
                <input type="number" class="input" id="e-pdf-dpi" min="72" max="600" value="${settings.pdfDpi}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.pdfAProfileLabel)}</label>
                <select class="select" id="e-pdfa">
                  ${["2b", "1b", "2u"]
                    .map((p) => `<option value="${p}" ${settings.pdfAProfile === p ? "selected" : ""}>PDF/A-${p}</option>`)
                    .join("")}
                </select>
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.videoCrfLabel)}: <strong>${settings.videoCrf}</strong></label>
                <input type="range" id="e-crf" min="12" max="42" value="${settings.videoCrf}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.videoBitrateLabel)}</label>
                <input type="number" class="input" id="e-vbr" min="250" max="50000" value="${settings.videoBitrateKbps}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.audioBitrateLabel)}</label>
                <input type="number" class="input" id="e-abr" min="32" max="512" value="${settings.audioBitrateKbps}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.videoPresetLabel)}</label>
                <select class="select" id="e-vpreset">
                  ${["original", "1080p", "720p", "480p", "4k"]
                    .map(
                      (p) =>
                        `<option value="${p}" ${settings.videoResolutionPreset === p ? "selected" : ""}>${p}</option>`,
                    )
                    .join("")}
                </select>
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.gifFpsLabel)}</label>
                <input type="number" class="input" id="e-gif-fps" min="2" max="60" value="${settings.gifFps}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.gifMaxWidthLabel)}</label>
                <input type="number" class="input" id="e-gif-w" min="120" max="2560" value="${settings.gifMaxWidth}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.archiveLevelLabel)}: <strong>${settings.archiveCompressionLevel}</strong></label>
                <input type="range" id="e-arch-lvl" min="1" max="9" value="${settings.archiveCompressionLevel}" />
              </div>
              <div class="field">
                <label class="field-label">${escapeHtml(t.ocrLanguageLabel)} / ${escapeHtml(t.whisperLangLabel)}</label>
                <div class="input-row">
                  <input class="input" id="e-ocr-lang" value="${escapeHtml(settings.ocrLanguage)}" placeholder="OCR: auto / it-IT / en-US" />
                  <input class="input" id="e-wh-lang" value="${escapeHtml(settings.whisperLanguage)}" placeholder="Whisper: auto / it / en" />
                </div>
              </div>
            </div>
            <div class="switch-row">
              <span class="switch-title">${escapeHtml(t.imageGrayscaleLabel)}</span>
              <label class="toggle">
                <input type="checkbox" id="e-gray" ${settings.imageGrayscale ? "checked" : ""} />
                <span class="toggle-slider"></span>
              </label>
            </div>
          </div>
        `;
      }

      case "watch":
        return `
          <div class="card">
            <h2 class="card-title">
              <span>${escapeHtml(t.secWatchTitle)} (${settings.watchFolders.length})</span>
              <button class="btn btn-sm btn-accent" id="wf-add">${escapeHtml(t.addRuleBtn)}</button>
            </h2>
            <p class="card-desc">${escapeHtml(t.secWatchDesc)}</p>
            ${settings.watchFolders
              .map(
                (rule, idx) => `
              <div class="card" style="background:var(--input-bg);padding:12px;">
                <div class="input-row">
                  <input class="input" data-wf-idx="${idx}" data-wf-field="name" value="${escapeHtml(rule.name)}" placeholder="${escapeHtml(t.ruleNamePlaceholder)}" />
                  <label class="toggle">
                    <input type="checkbox" data-wf-idx="${idx}" data-wf-check="enabled" ${rule.enabled ? "checked" : ""} />
                    <span class="toggle-slider"></span>
                  </label>
                  <button class="btn btn-sm btn-danger" data-wf-del="${idx}">${escapeHtml(t.deleteRuleBtn)}</button>
                </div>
                <div class="input-row">
                  <input class="input" data-wf-idx="${idx}" data-wf-field="folderPath" value="${escapeHtml(rule.folderPath)}" placeholder="${escapeHtml(t.ruleFolderPlaceholder)}" />
                  <button class="btn btn-sm" data-wf-pick="${idx}">${escapeHtml(t.pickFolderBtn)}</button>
                  <select class="select" data-wf-idx="${idx}" data-wf-select="targetExtension" style="max-width:120px;">
                    ${DEFAULT_WATCH_TARGETS.map(
                      (ext) =>
                        `<option value="${ext}" ${rule.targetExtension === ext ? "selected" : ""}>.${ext.toUpperCase()}</option>`,
                    ).join("")}
                  </select>
                </div>
                <div class="grid-2">
                  <input class="input" data-wf-idx="${idx}" data-wf-filter="${idx}" value="${escapeHtml(rule.sourceExtensionsFilter.join(", "))}" placeholder="${escapeHtml(t.ruleFilterPlaceholder)}" />
                  <input class="input" data-wf-idx="${idx}" data-wf-field="originalsSubfolderName" value="${escapeHtml(rule.originalsSubfolderName)}" placeholder="${escapeHtml(t.ruleOrigSubLabel)}" />
                </div>
                <div style="display:flex;gap:16px;flex-wrap:wrap;font-size:12px;">
                  <label style="display:flex;align-items:center;gap:6px;">
                    <input type="checkbox" data-wf-idx="${idx}" data-wf-check="includeSubfolders" ${rule.includeSubfolders ? "checked" : ""} />
                    ${escapeHtml(t.ruleIncludeSubLabel)}
                  </label>
                  <label style="display:flex;align-items:center;gap:6px;">
                    <input type="checkbox" data-wf-idx="${idx}" data-wf-check="moveOriginalsToSubfolder" ${rule.moveOriginalsToSubfolder ? "checked" : ""} />
                    ${escapeHtml(t.ruleMoveOrigLabel)}
                  </label>
                </div>
              </div>
              `,
              )
              .join("")}
          </div>
        `;

      case "history": {
        const groups = batchInspect?.extensionGroups ?? [];
        const activeGroup = batchGroupExt
          ? groups.find((g) => g.extension === batchGroupExt) ?? null
          : null;
        const activeFiles = activeGroup ? activeGroup.files : batchFiles;
        const allowedSet = activeGroup
          ? new Set(activeGroup.targets.map((x) => x.toLowerCase()))
          : null;
        const targets = (batchInspect?.compatibleFormats ?? []).filter(
          (f) => !allowedSet || allowedSet.has(f.extension.toLowerCase()),
        );
        const tools = batchInspect?.quickTools ?? [];

        return `
          <div class="card">
            <h2 class="card-title">
              <span>${escapeHtml(t.batchTitle)}</span>
              <span class="pill">${batchFiles.length} file(s)</span>
            </h2>
            <div class="dropzone" id="batch-dropzone">
              <span style="color:var(--text-secondary)">${escapeHtml(t.batchDropCopy)}</span>
              <div style="display:flex;gap:8px;flex-wrap:wrap;justify-content:center;">
                <button class="btn btn-sm btn-accent" id="b-pick">${escapeHtml(t.batchPickFilesBtn)}</button>
                <button class="btn btn-sm" id="b-clip">${escapeHtml(t.batchFromClipboardBtn)}</button>
                ${
                  batchFiles.length > 0
                    ? `<button class="btn btn-sm btn-ghost" id="b-clear">${escapeHtml(t.batchClearBtn)}</button>`
                    : ""
                }
              </div>
            </div>
            ${
              groups.length > 1
                ? `<div style="display:flex;gap:6px;flex-wrap:wrap;">
                    <button class="pill pill-btn ${batchGroupExt === null ? "active" : ""}" data-b-grp="">${escapeHtml(
                      t.wheelGroupAll.replace("{n}", String(batchFiles.length)),
                    )}</button>
                    ${groups
                      .map(
                        (g) =>
                          `<button class="pill pill-btn ${batchGroupExt === g.extension ? "active" : ""}" data-b-grp="${escapeHtml(
                            g.extension,
                          )}">.${escapeHtml(g.extension.toUpperCase())} (${g.count})</button>`,
                      )
                      .join("")}
                  </div>`
                : ""
            }
            ${
              batchFiles.length > 0
                ? `<div class="input-row">
                    <select class="select" id="b-target">
                      ${targets
                        .map(
                          (f) =>
                            `<option value="${escapeHtml(f.extension)}" ${batchTarget === f.extension ? "selected" : ""}>.${escapeHtml(
                              f.extension.toUpperCase(),
                            )} — ${escapeHtml(f.displayName)}</option>`,
                        )
                        .join("")}
                      ${tools
                        .map(
                          (qt) =>
                            `<option value="tool:${escapeHtml(qt.id)}" ${batchTarget === `tool:${qt.id}` ? "selected" : ""}>⚡ ${escapeHtml(
                              locale === "it" ? qt.nameIt : qt.nameEn,
                            )}</option>`,
                        )
                        .join("")}
                    </select>
                    ${
                      batchConverting
                        ? `<button class="btn btn-danger" id="b-cancel">${escapeHtml(t.batchCancelBtn)}</button>`
                        : `<button class="btn btn-accent" id="b-run" ${!batchTarget ? "disabled" : ""}>${escapeHtml(
                            t.batchConvertBtn,
                          )} (${activeFiles.length})</button>`
                    }
                  </div>
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;">
                    <label style="display:flex;align-items:center;gap:6px;font-size:12px;">
                      <input type="checkbox" id="b-zip" ${batchPackZip ? "checked" : ""} />
                      ${escapeHtml(t.batchPackZipLabel)}
                    </label>
                    ${
                      (batchLastResult?.batch?.trashedPairs?.length ?? 0) > 0
                        ? `<button class="btn btn-sm" id="b-undo">${escapeHtml(t.batchUndoBtn)}</button>`
                        : ""
                    }
                  </div>`
                : ""
            }
            ${
              batchConverting || batchProgress > 0
                ? `<div>
                    <div class="progress-track"><div class="progress-fill" style="width:${batchProgress}%"></div></div>
                    <div id="b-progress-label" style="font-size:11px;color:var(--text-secondary);margin-top:4px;">${batchProgress}% · ${escapeHtml(batchStageText)}</div>
                  </div>`
                : ""
            }
            ${
              batchLastResult?.batch
                ? `<div class="list-item">
                    <span>${escapeHtml(batchLastResult.batch.summaryMessage)}</span>
                    ${
                      batchLastResult.zipPath || batchLastResult.batch.outputPaths.length > 0
                        ? `<button class="btn btn-sm" id="b-reveal">${escapeHtml(t.previewRevealBtn)}</button>`
                        : ""
                    }
                  </div>`
                : ""
            }
          </div>

          <div class="card">
            <h2 class="card-title">${escapeHtml(t.recipesTitle)} (${settings.recipes.length})</h2>
            <div class="grid-3">
              <input class="input" id="rcp-name" placeholder="${escapeHtml(t.recipeNamePlaceholder)}" />
              <input class="input" id="rcp-steps" placeholder="${escapeHtml(t.recipeStepsPlaceholder)}" />
              <div class="input-row">
                <input class="input" id="rcp-desc" placeholder="${escapeHtml(t.recipeDescPlaceholder)}" />
                <button class="btn btn-sm btn-accent" id="rcp-add">${escapeHtml(t.addRecipeBtn)}</button>
              </div>
            </div>
            ${settings.recipes
              .map(
                (rcp, idx) => `
                <div class="list-item">
                  <div>
                    <div class="switch-title">${escapeHtml(rcp.name)}</div>
                    <div class="switch-sub">${escapeHtml(rcp.steps.join(" → "))} ${rcp.description ? `· ${escapeHtml(rcp.description)}` : ""}</div>
                  </div>
                  <div style="display:flex;gap:6px;">
                    <button class="btn btn-sm btn-accent" data-rcp-run="${escapeHtml(rcp.id)}" ${batchFiles.length === 0 ? "disabled" : ""}>${escapeHtml(t.runRecipeBtn)}</button>
                    <button class="btn btn-sm btn-danger" data-rcp-del="${idx}">${escapeHtml(t.deleteRuleBtn)}</button>
                  </div>
                </div>`,
              )
              .join("")}
          </div>

          <div class="card">
            <h2 class="card-title">
              <span>${escapeHtml(t.recentTitle)} (${recent.length})</span>
              ${
                recent.length > 0
                  ? `<button class="btn btn-sm btn-ghost" id="h-clear">${escapeHtml(t.clearHistoryBtn)}</button>`
                  : ""
              }
            </h2>
            <div style="display:flex;gap:10px;flex-wrap:wrap;">
              <span class="pill">${escapeHtml(t.statsTotalRuns)}: <strong>${settings.totalConversionsCount}</strong></span>
              <span class="pill pill-ok">${escapeHtml(t.statsTotalSaved)}: <strong>${formatBytesHuman(
                settings.totalBytesSaved,
              )}</strong></span>
            </div>
            ${
              recent.length === 0
                ? `<p class="card-desc">${escapeHtml(t.noHistoryYet)}</p>`
                : recent
                    .slice(0, 40)
                    .map(
                      (item) => `
                      <div class="list-item">
                        <div style="min-width:0;flex:1;">
                          <div class="switch-title" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">
                            ${escapeHtml(item.sourceExtension.toUpperCase())} → ${escapeHtml(item.targetExtension.toUpperCase())} · ${escapeHtml(item.sourcePath.split("/").pop() ?? item.sourcePath)}
                          </div>
                          <div class="switch-sub">
                            ${escapeHtml(item.routeSummary)} · ${formatBytesHuman(item.sourceBytes)} → ${formatBytesHuman(item.outputBytes)} · ${item.durationMs}ms
                          </div>
                        </div>
                        <div style="display:flex;gap:6px;align-items:center;">
                          <span class="pill ${item.succeeded ? "pill-ok" : "pill-warn"}">${item.succeeded ? "✓" : "!"}</span>
                          ${
                            item.outputPath
                              ? `<button class="btn btn-sm" data-reveal-path="${escapeHtml(item.outputPath)}">${escapeHtml(t.previewRevealBtn)}</button>`
                              : ""
                          }
                        </div>
                      </div>`,
                    )
                    .join("")
            }
          </div>
        `;
      }

      case "guide":
        return `
          <div class="card">
            <h2 class="card-title">${escapeHtml(t.secGuideTitle)}</h2>
            <div class="grid-3">
              <div class="list-item"><span>Drag + Key</span><span class="kbd">${escapeHtml(settings.triggerKey)}</span></div>
              <div class="list-item"><span>Idle Wheel</span><span class="kbd">${escapeHtml(settings.idleShortcut)}</span></div>
              <div class="list-item"><span>Clipboard</span><span class="kbd">${escapeHtml(
                [
                  settings.clipboardShortcut.command ? "⌘" : "",
                  settings.clipboardShortcut.shift ? "⇧" : "",
                  settings.clipboardShortcut.option ? "⌥" : "",
                  settings.clipboardShortcut.control ? "⌃" : "",
                  settings.clipboardShortcut.key,
                ].join(""),
              )}</span></div>
              <div class="list-item"><span>Flip Face</span><span class="kbd">Tab / Scroll</span></div>
              <div class="list-item"><span>Pack ZIP</span><span class="kbd">Z</span></div>
              <div class="list-item"><span>QuickLook</span><span class="kbd">Space</span></div>
            </div>
            <div style="display:flex;gap:8px;flex-wrap:wrap;margin-top:4px;">
              <button class="btn btn-accent" id="g-tour">${escapeHtml(t.replayTourBtn)}</button>
              <button class="btn" id="g-updates">${escapeHtml(t.checkUpdatesBtn)}</button>
              <button class="btn" id="g-logs">${escapeHtml(t.revealLogsBtn)}</button>
              <button class="btn btn-danger" id="g-reset">${escapeHtml(t.resetBtn)}</button>
            </div>
            ${
              updateResult
                ? `<div class="list-item">
                    <div>
                      <div class="switch-title">${escapeHtml(updateResult.releaseName)} (${escapeHtml(updateResult.latestTag)})</div>
                      <div class="switch-sub">${escapeHtml(updateResult.updateAvailable ? "Update available" : "Up to date")}</div>
                    </div>
                    <button class="btn btn-sm btn-accent" id="g-open-release">GitHub</button>
                  </div>`
                : ""
            }
          </div>

          <div class="card">
            <h2 class="card-title">
              <span>${escapeHtml(t.supportBtn)}</span>
              <button class="btn btn-sm btn-accent" id="g-support">☕ ${escapeHtml(t.supportBtn)}</button>
            </h2>
            <p class="card-desc">${escapeHtml(t.supportCardDesc)}</p>
          </div>

          <div class="card">
            <h2 class="card-title">
              <span>${escapeHtml(t.diagTitle)}</span>
              <div style="display:flex;gap:6px;">
                <button class="btn btn-sm" id="g-diag-gen">${escapeHtml(t.refreshDiagBtn)}</button>
                ${
                  diagnosticsText
                    ? `<button class="btn btn-sm btn-accent" id="g-diag-copy">${escapeHtml(t.copyDiagBtn)}</button>`
                    : ""
                }
              </div>
            </h2>
            <textarea class="textarea diag-box" readonly id="g-diag-box" placeholder="Click Generate Diagnostics...">${escapeHtml(diagnosticsText)}</textarea>
          </div>
        `;
    }
  };

  const render = () => {
    const t = tStrings(settings.language);
    const navItems: { id: HubSection; label: string; icon: string }[] = [
      { id: "wheel", label: t.navWheel, icon: "wheel" },
      { id: "input", label: t.navInput, icon: "input" },
      { id: "output", label: t.navOutput, icon: "output" },
      { id: "engines", label: t.navEngines, icon: "engines" },
      { id: "watch", label: t.navWatch, icon: "watch" },
      { id: "history", label: t.navHistory, icon: "history" },
      { id: "guide", label: t.navGuide, icon: "guide" },
    ];
    const activeMeta = navItems.find((n) => n.id === activeSection)!;

    root.innerHTML = `
      <div class="hub-shell">
        <aside class="hub-sidebar">
          <div>
            <div class="hub-brand">
              <div class="hub-brand-logo">FL</div>
              <div class="hub-brand-meta">
                <span class="hub-brand-name">FLIP</span>
                <span class="hub-brand-ver">v1.0.1 · macOS</span>
              </div>
            </div>
            <nav class="hub-nav">
              ${navItems
                .map(
                  (item) => `
                  <button class="hub-nav-btn ${activeSection === item.id ? "active" : ""}" data-nav="${item.id}">
                    ${iconSvg(item.icon, 16)}
                    <span>${escapeHtml(item.label)}</span>
                  </button>`,
                )
                .join("")}
            </nav>
          </div>
          <div class="hub-sidebar-footer">
            <button class="btn btn-accent" id="sb-open-wheel">${iconSvg("wheel", 14)} Open FLIP Wheel</button>
            <button class="btn btn-ghost btn-sm" id="sb-releases">GitHub Releases</button>
          </div>
        </aside>
        <main class="hub-main">
          <header class="hub-topbar">
            <div>
              <h1>${escapeHtml(activeMeta.label)}</h1>
              <p>The Tiny Foundry · GPL-3.0</p>
            </div>
            <div class="hub-topbar-actions">
              <button class="btn btn-sm" id="tb-export">${escapeHtml(t.exportBtn)}</button>
              <button class="btn btn-sm" id="tb-import">${escapeHtml(t.importBtn)}</button>
            </div>
          </header>
          <section class="hub-content" id="hub-content">
            ${renderSection()}
          </section>
        </main>
        <div class="toast-banner ${toastMsg ? "visible" : ""}" id="hub-toast">${escapeHtml(toastMsg)}</div>
      </div>
    `;

    bindEvents();
  };

  const bindEvents = () => {
    const t = tStrings(settings.language);

    root.querySelectorAll<HTMLButtonElement>("[data-nav]").forEach((btn) => {
      btn.addEventListener("click", () => {
        activeSection = btn.dataset.nav as HubSection;
        render();
      });
    });

    root.querySelector("#sb-open-wheel")?.addEventListener("click", () => {
      if (isTauriRuntime()) void api.openWindow("wheel");
    });
    root.querySelector("#sb-releases")?.addEventListener("click", () => {
      if (isTauriRuntime()) {
        void api.openReleaseUrl("https://github.com/thetinyfoundry/FLIP/releases");
      }
    });

    root.querySelector("#tb-export")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const folder = await api.pickFolderDialog();
      if (!folder) return;
      const dest = `${folder.replace(/\/$/, "")}/flip-settings-export.json`;
      await api.exportSettings(dest, false);
      showToast(dest);
    });

    root.querySelector("#tb-import")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const picked = await api.pickFilesDialog();
      if (!picked.length) return;
      settings = await api.importSettings(picked[0]);
      render();
      showToast(t.saveBanner);
    });

    // Wheel section bindings
    root.querySelector<HTMLSelectElement>("#w-grade")?.addEventListener("change", (ev) => {
      void persist({ wheelMaxGrade: (ev.target as HTMLSelectElement).value as FormatGrade });
    });
    root.querySelectorAll<HTMLInputElement>("[data-spec-field]").forEach((el) => {
      el.addEventListener("change", () => {
        const id = el.dataset.specField!;
        const set = new Set(settings.enabledSpecialistFields);
        if (el.checked) set.add(id);
        else set.delete(id);
        void persist({ enabledSpecialistFields: Array.from(set) }, false);
      });
    });
    root.querySelector<HTMLInputElement>("#fmt-search")?.addEventListener("input", (ev) => {
      formatSearch = (ev.target as HTMLInputElement).value;
      render();
      const input = root.querySelector<HTMLInputElement>("#fmt-search");
      input?.focus();
      input?.setSelectionRange(formatSearch.length, formatSearch.length);
    });
    root.querySelector<HTMLSelectElement>("#fmt-cat")?.addEventListener("change", (ev) => {
      formatCatFilter = (ev.target as HTMLSelectElement).value;
      render();
    });
    root.querySelectorAll<HTMLButtonElement>("[data-fav-ext]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const ext = btn.dataset.favExt!;
        const list = [...settings.favoriteFormats];
        const idx = list.indexOf(ext);
        if (idx >= 0) list.splice(idx, 1);
        else list.push(ext);
        void persist({ favoriteFormats: list });
      });
    });
    root.querySelectorAll<HTMLButtonElement>("[data-hide-ext]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const ext = btn.dataset.hideExt!;
        const list = [...settings.hiddenFormats];
        const idx = list.indexOf(ext);
        if (idx >= 0) list.splice(idx, 1);
        else list.push(ext);
        void persist({ hiddenFormats: list });
      });
    });
    root.querySelector<HTMLInputElement>("#w-show-tools")?.addEventListener("change", (ev) => {
      void persist({ showQuickToolsFace: (ev.target as HTMLInputElement).checked });
    });
    root.querySelectorAll<HTMLInputElement>("[data-back-tool]").forEach((el) => {
      el.addEventListener("change", () => {
        const id = el.dataset.backTool!;
        const set = new Set(settings.enabledBackSideTools);
        if (el.checked) set.add(id);
        else set.delete(id);
        void persist({ enabledBackSideTools: Array.from(set) }, false);
      });
    });
    root.querySelector<HTMLInputElement>("#w-tab-scroll")?.addEventListener("change", (ev) => {
      void persist({ enableFlipWithTabOrScroll: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#w-edge-aura")?.addEventListener("change", (ev) => {
      void persist({ enableScreenEdgeAura: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#w-gaze-orb")?.addEventListener("change", (ev) => {
      void persist({ enableGazeOrb: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#w-gaze-ms")?.addEventListener("change", (ev) => {
      void persist({ gazeDwellMs: Number((ev.target as HTMLInputElement).value) });
    });

    // Input section bindings
    root.querySelector<HTMLSelectElement>("#i-trigger-key")?.addEventListener("change", (ev) => {
      void persist({ triggerKey: (ev.target as HTMLSelectElement).value });
    });
    root.querySelector("#i-apply-idle")?.addEventListener("click", () => {
      const val = root.querySelector<HTMLInputElement>("#i-idle-shortcut")?.value ?? "Option+F";
      void persist({ idleShortcut: val });
    });
    root.querySelector<HTMLSelectElement>("#i-mouse-btn")?.addEventListener("change", (ev) => {
      void persist({ wheelMouseButton: Number((ev.target as HTMLSelectElement).value) });
    });
    root.querySelector<HTMLSelectElement>("#i-lang")?.addEventListener("change", (ev) => {
      void persist({ language: (ev.target as HTMLSelectElement).value });
    });
    root.querySelector<HTMLInputElement>("#i-clip-en")?.addEventListener("change", (ev) => {
      void persist({ clipboardFlipEnabled: (ev.target as HTMLInputElement).checked }, false);
    });
    const saveClipCombo = () => {
      void persist(
        {
          clipboardShortcut: {
            enabled: settings.clipboardShortcut.enabled,
            command: Boolean(root.querySelector<HTMLInputElement>("#cb-cmd")?.checked),
            shift: Boolean(root.querySelector<HTMLInputElement>("#cb-shift")?.checked),
            option: Boolean(root.querySelector<HTMLInputElement>("#cb-opt")?.checked),
            control: Boolean(root.querySelector<HTMLInputElement>("#cb-ctrl")?.checked),
            key: (root.querySelector<HTMLInputElement>("#cb-key")?.value || "F").toUpperCase(),
          },
        },
        false,
      );
    };
    ["#cb-cmd", "#cb-shift", "#cb-opt", "#cb-ctrl", "#cb-key"].forEach((sel) => {
      root.querySelector(sel)?.addEventListener("change", saveClipCombo);
    });
    root.querySelector<HTMLInputElement>("#i-browser-drop")?.addEventListener("change", (ev) => {
      void persist({ browserDropEnabled: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#i-sound")?.addEventListener("change", (ev) => {
      void persist({ soundEnabled: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLSelectElement>("#i-haptic")?.addEventListener("change", (ev) => {
      void persist({ hapticIntensity: (ev.target as HTMLSelectElement).value }, false);
    });
    root.querySelector<HTMLInputElement>("#i-logitech")?.addEventListener("change", (ev) => {
      void persist({ logitechHapticsEnabled: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#i-login")?.addEventListener("change", (ev) => {
      void persist({ launchAtLogin: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#i-autoupdate")?.addEventListener("change", (ev) => {
      void persist({ checkUpdatesAutomatically: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector("#i-perm-refresh")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const [pR, qaR] = await Promise.allSettled([
        api.getPermissionsStatus(),
        api.getQuickActionsStatus(),
      ]);
      if (pR.status === "fulfilled") perms = pR.value;
      if (qaR.status === "fulfilled") qa = qaR.value;
      render();
    });
    root.querySelectorAll<HTMLButtonElement>("[data-perm]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        perms = await api.requestPermission(
          btn.dataset.perm as
            | "open_accessibility"
            | "open_automation"
            | "open_input_monitoring"
            | "repair_accessibility",
        );
        render();
      });
    });
    root.querySelector("#i-qa-install")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      qa = await api.installFinderQuickActions(true);
      render();
    });
    root.querySelector("#i-qa-remove")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      qa = await api.uninstallFinderQuickActions(false);
      render();
    });

    // Output section bindings
    root.querySelector<HTMLSelectElement>("#o-mode")?.addEventListener("change", (ev) => {
      void persist({ outputMode: (ev.target as HTMLSelectElement).value as OutputDirectoryMode });
    });
    root.querySelector<HTMLSelectElement>("#o-conflict")?.addEventListener("change", (ev) => {
      void persist({ conflictPolicy: (ev.target as HTMLSelectElement).value as ConflictPolicy }, false);
    });
    root.querySelector<HTMLInputElement>("#o-custom-dir")?.addEventListener("change", (ev) => {
      const val = (ev.target as HTMLInputElement).value.trim();
      void persist({ customOutputFolder: val || null }, false);
    });
    root.querySelector("#o-pick-dir")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const picked = await api.pickFolderDialog();
      if (picked) void persist({ customOutputFolder: picked, outputMode: "customFolder" });
    });
    root.querySelector<HTMLInputElement>("#o-subfolder")?.addEventListener("change", (ev) => {
      void persist({ subfolderName: (ev.target as HTMLInputElement).value || "FLIP" }, false);
    });
    root.querySelector<HTMLInputElement>("#o-replace")?.addEventListener("change", (ev) => {
      void persist({ replaceOriginal: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#o-smaller")?.addEventListener("change", (ev) => {
      void persist({ keepOnlyIfSmaller: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#o-strip-meta")?.addEventListener("change", (ev) => {
      void persist({ stripMetadata: (ev.target as HTMLInputElement).checked }, false);
    });
    root.querySelector<HTMLInputElement>("#o-strip-gps")?.addEventListener("change", (ev) => {
      void persist({ stripGpsExif: (ev.target as HTMLInputElement).checked }, false);
    });

    // Engines section bindings
    root.querySelector<HTMLSelectElement>("#e-hw")?.addEventListener("change", (ev) => {
      void persist({ hardwareAcceleration: (ev.target as HTMLSelectElement).value as HardwareAcceleration }, false);
    });
    root.querySelectorAll<HTMLInputElement>("[data-tool-key]").forEach((inp) => {
      inp.addEventListener("change", () => {
        const key = inp.dataset.toolKey as keyof FlipSettings;
        void persist({ [key]: inp.value.trim() || null } as Partial<FlipSettings>, false);
      });
    });
    root.querySelectorAll<HTMLButtonElement>("[data-tool-browse]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        const picked = await api.pickFilesDialog();
        if (picked.length > 0) {
          const key = btn.dataset.toolBrowse as keyof FlipSettings;
          await persist({ [key]: picked[0] } as Partial<FlipSettings>);
          engines = await api.getEngineStatus();
          render();
        }
      });
    });
    root.querySelector<HTMLInputElement>("#e-img-q")?.addEventListener("change", (ev) => {
      void persist({ imageQuality: Number((ev.target as HTMLInputElement).value) });
    });
    root.querySelector<HTMLInputElement>("#e-img-max")?.addEventListener("change", (ev) => {
      void persist({ imageMaxDimension: Number((ev.target as HTMLInputElement).value) }, false);
    });
    root.querySelector<HTMLInputElement>("#e-pdf-dpi")?.addEventListener("change", (ev) => {
      void persist({ pdfDpi: Number((ev.target as HTMLInputElement).value) }, false);
    });
    root.querySelector<HTMLSelectElement>("#e-pdfa")?.addEventListener("change", (ev) => {
      void persist({ pdfAProfile: (ev.target as HTMLSelectElement).value }, false);
    });
    root.querySelector<HTMLInputElement>("#e-crf")?.addEventListener("change", (ev) => {
      void persist({ videoCrf: Number((ev.target as HTMLInputElement).value) });
    });
    root.querySelector<HTMLInputElement>("#e-vbr")?.addEventListener("change", (ev) => {
      void persist({ videoBitrateKbps: Number((ev.target as HTMLInputElement).value) }, false);
    });
    root.querySelector<HTMLInputElement>("#e-abr")?.addEventListener("change", (ev) => {
      void persist({ audioBitrateKbps: Number((ev.target as HTMLInputElement).value) }, false);
    });
    root.querySelector<HTMLSelectElement>("#e-vpreset")?.addEventListener("change", (ev) => {
      void persist({ videoResolutionPreset: (ev.target as HTMLSelectElement).value }, false);
    });
    root.querySelector<HTMLInputElement>("#e-gif-fps")?.addEventListener("change", (ev) => {
      void persist({ gifFps: Number((ev.target as HTMLInputElement).value) }, false);
    });
    root.querySelector<HTMLInputElement>("#e-gif-w")?.addEventListener("change", (ev) => {
      void persist({ gifMaxWidth: Number((ev.target as HTMLInputElement).value) }, false);
    });
    root.querySelector<HTMLInputElement>("#e-arch-lvl")?.addEventListener("change", (ev) => {
      void persist({ archiveCompressionLevel: Number((ev.target as HTMLInputElement).value) });
    });
    root.querySelector<HTMLInputElement>("#e-ocr-lang")?.addEventListener("change", (ev) => {
      void persist({ ocrLanguage: (ev.target as HTMLInputElement).value || "auto" }, false);
    });
    root.querySelector<HTMLInputElement>("#e-wh-lang")?.addEventListener("change", (ev) => {
      void persist({ whisperLanguage: (ev.target as HTMLInputElement).value || "auto" }, false);
    });
    root.querySelector<HTMLInputElement>("#e-gray")?.addEventListener("change", (ev) => {
      void persist({ imageGrayscale: (ev.target as HTMLInputElement).checked }, false);
    });

    // Watch Folder bindings
    root.querySelector("#wf-add")?.addEventListener("click", () => {
      const nextRule: WatchFolderRule = {
        id: crypto.randomUUID ? crypto.randomUUID() : `wf_${Date.now()}`,
        name: "New Rule",
        folderPath: "",
        targetExtension: "webp",
        enabled: true,
        includeSubfolders: false,
        moveOriginalsToSubfolder: false,
        originalsSubfolderName: "_originals",
        sourceExtensionsFilter: [],
      };
      void persist({ watchFolders: [...settings.watchFolders, nextRule] });
    });
    root.querySelectorAll<HTMLButtonElement>("[data-wf-del]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const idx = Number(btn.dataset.wfDel);
        const list = settings.watchFolders.filter((_, i) => i !== idx);
        void persist({ watchFolders: list });
      });
    });
    root.querySelectorAll<HTMLButtonElement>("[data-wf-pick]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        const idx = Number(btn.dataset.wfPick);
        const picked = await api.pickFolderDialog();
        if (picked) {
          const list = settings.watchFolders.map((r, i) =>
            i === idx ? { ...r, folderPath: picked } : r,
          );
          void persist({ watchFolders: list });
        }
      });
    });
    root.querySelectorAll<HTMLInputElement>("[data-wf-field]").forEach((inp) => {
      inp.addEventListener("change", () => {
        const idx = Number(inp.dataset.wfIdx);
        const field = inp.dataset.wfField as "name" | "folderPath" | "originalsSubfolderName";
        const list = settings.watchFolders.map((r, i) =>
          i === idx ? { ...r, [field]: inp.value } : r,
        );
        void persist({ watchFolders: list }, false);
      });
    });
    root.querySelectorAll<HTMLSelectElement>("[data-wf-select]").forEach((sel) => {
      sel.addEventListener("change", () => {
        const idx = Number(sel.dataset.wfIdx);
        const list = settings.watchFolders.map((r, i) =>
          i === idx ? { ...r, targetExtension: sel.value } : r,
        );
        void persist({ watchFolders: list }, false);
      });
    });
    root.querySelectorAll<HTMLInputElement>("[data-wf-check]").forEach((chk) => {
      chk.addEventListener("change", () => {
        const idx = Number(chk.dataset.wfIdx);
        const key = chk.dataset.wfCheck as "enabled" | "includeSubfolders" | "moveOriginalsToSubfolder";
        const list = settings.watchFolders.map((r, i) =>
          i === idx ? { ...r, [key]: chk.checked } : r,
        );
        void persist({ watchFolders: list }, false);
      });
    });
    root.querySelectorAll<HTMLInputElement>("[data-wf-filter]").forEach((inp) => {
      inp.addEventListener("change", () => {
        const idx = Number(inp.dataset.wfIdx);
        const arr = inp.value
          .split(",")
          .map((s) => s.trim().replace(/^\./, "").toLowerCase())
          .filter(Boolean);
        const list = settings.watchFolders.map((r, i) =>
          i === idx ? { ...r, sourceExtensionsFilter: arr } : r,
        );
        void persist({ watchFolders: list }, false);
      });
    });

    // History, Batch & Recipes bindings
    root.querySelector("#b-pick")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const picked = await api.pickFilesDialog();
      if (picked.length > 0) await inspectBatchFiles(picked);
    });
    root.querySelector("#b-clip")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const state = await api.wheelFlipClipboard().catch((e) => {
        showToast(String(e));
        return null;
      });
      if (state?.files?.length) await inspectBatchFiles(state.files);
    });
    root.querySelector("#b-clear")?.addEventListener("click", () => {
      batchLastResult = null;
      batchProgress = 0;
      void inspectBatchFiles([]);
    });
    root.querySelectorAll<HTMLButtonElement>("[data-b-grp]").forEach((btn) => {
      btn.addEventListener("click", () => {
        batchGroupExt = btn.dataset.bGrp || null;
        const nextGroup = batchGroupExt
          ? batchInspect?.extensionGroups.find((g) => g.extension === batchGroupExt) ?? null
          : null;
        const allowed = nextGroup ? new Set(nextGroup.targets.map((x) => x.toLowerCase())) : null;
        const nextTargets = (batchInspect?.compatibleFormats ?? []).filter(
          (f) => !allowed || allowed.has(f.extension.toLowerCase()),
        );
        const nextTools = (batchInspect?.quickTools ?? []).map((qt) => `tool:${qt.id}`);
        const validSet = new Set([
          ...nextTargets.map((f) => f.extension),
          ...nextTools,
        ]);
        if (!validSet.has(batchTarget)) {
          batchTarget = nextTargets[0]?.extension ?? nextTools[0] ?? "";
        }
        render();
      });
    });
    root.querySelector<HTMLSelectElement>("#b-target")?.addEventListener("change", (ev) => {
      batchTarget = (ev.target as HTMLSelectElement).value;
    });
    root.querySelector<HTMLInputElement>("#b-zip")?.addEventListener("change", (ev) => {
      batchPackZip = (ev.target as HTMLInputElement).checked;
    });
    root.querySelector("#b-run")?.addEventListener("click", async () => {
      if (!isTauriRuntime() || !batchTarget) return;
      const activeGroup = batchGroupExt
        ? batchInspect?.extensionGroups.find((g) => g.extension === batchGroupExt)
        : null;
      const filesToRun = activeGroup ? activeGroup.files : batchFiles;
      batchConverting = true;
      batchProgress = 2;
      batchLastResult = null;
      render();
      try {
        batchLastResult = await api.executeConversion({
          files: filesToRun,
          targetSpec: batchTarget,
          packZip: batchPackZip,
          fromBatch: true,
        });
        recent = await api.getRecentConversions();
      } catch (e) {
        showToast(String(e));
      } finally {
        batchConverting = false;
        batchProgress = batchLastResult?.success ? 100 : 0;
        render();
      }
    });
    root.querySelector("#b-cancel")?.addEventListener("click", () => {
      if (isTauriRuntime()) void api.cancelConversion();
    });
    root.querySelector("#b-undo")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const n = await api.undoLastTrash().catch((e) => {
        showToast(String(e));
        return 0;
      });
      if (n > 0) showToast(`Restored ${n} original(s)`);
    });
    root.querySelector("#b-reveal")?.addEventListener("click", () => {
      if (!isTauriRuntime() || !batchLastResult) return;
      const paths = batchLastResult.zipPath
        ? [batchLastResult.zipPath]
        : batchLastResult.batch?.outputPaths ?? [];
      if (paths.length) void api.revealInFinder(paths);
    });

    root.querySelector("#rcp-add")?.addEventListener("click", () => {
      const name = root.querySelector<HTMLInputElement>("#rcp-name")?.value.trim() ?? "";
      const stepsRaw = root.querySelector<HTMLInputElement>("#rcp-steps")?.value ?? "";
      const description = root.querySelector<HTMLInputElement>("#rcp-desc")?.value.trim() ?? "";
      const steps = stepsRaw
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      if (!name || steps.length === 0) return;
      const rcp: FlipRecipe = {
        id: crypto.randomUUID ? crypto.randomUUID() : `rcp_${Date.now()}`,
        name,
        description,
        steps,
        createdUtc: new Date().toISOString(),
      };
      void persist({ recipes: [...settings.recipes, rcp] });
    });
    root.querySelectorAll<HTMLButtonElement>("[data-rcp-del]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const idx = Number(btn.dataset.rcpDel);
        void persist({ recipes: settings.recipes.filter((_, i) => i !== idx) });
      });
    });
    root.querySelectorAll<HTMLButtonElement>("[data-rcp-run]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!isTauriRuntime() || batchFiles.length === 0) return;
        batchConverting = true;
        render();
        try {
          batchLastResult = await api.executeRecipe(batchFiles, btn.dataset.rcpRun!);
          recent = await api.getRecentConversions();
        } catch (e) {
          showToast(String(e));
        } finally {
          batchConverting = false;
          render();
        }
      });
    });
    root.querySelector("#h-clear")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      await api.clearRecentConversions();
      recent = [];
      render();
    });
    root.querySelectorAll<HTMLButtonElement>("[data-reveal-path]").forEach((btn) => {
      btn.addEventListener("click", () => {
        if (isTauriRuntime()) void api.revealInFinder([btn.dataset.revealPath!]);
      });
    });

    // Guide section bindings
    root.querySelector("#g-tour")?.addEventListener("click", () => {
      if (isTauriRuntime()) void api.openWindow("welcome");
    });
    root.querySelector("#g-support")?.addEventListener("click", () => {
      if (isTauriRuntime()) void api.openSupportUrl();
    });
    root.querySelector("#g-updates")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      updateResult = await api.checkForUpdates().catch((e) => {
        showToast(String(e));
        return null;
      });
      render();
    });
    root.querySelector("#g-open-release")?.addEventListener("click", () => {
      if (isTauriRuntime() && updateResult?.htmlUrl) {
        void api.openReleaseUrl(updateResult.htmlUrl);
      }
    });
    root.querySelector("#g-logs")?.addEventListener("click", () => {
      if (isTauriRuntime()) void api.revealLogs();
    });
    root.querySelector("#g-reset")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      if (!window.confirm(t.resetConfirm)) return;
      settings = await api.resetSettings();
      render();
      showToast(t.saveBanner);
    });
    root.querySelector("#g-diag-gen")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      diagnosticsText = await api.getDiagnosticsReport();
      render();
    });
    root.querySelector("#g-diag-copy")?.addEventListener("click", async () => {
      if (!diagnosticsText) return;
      await navigator.clipboard.writeText(diagnosticsText).catch(() => {});
      showToast(t.copiedLabel);
    });
  };

  render();

  const permSnapshot = (p: PermissionsStatus | null): string =>
    `${Boolean(p?.accessibility)}:${p?.automationFinder ?? ""}:${Boolean(p?.inputMonitoring)}`;

  window.addEventListener("focus", async () => {
    if (activeSection !== "input" || !isTauriRuntime()) return;
    try {
      const next = await api.getPermissionsStatus();
      if (permSnapshot(next) !== permSnapshot(perms)) {
        perms = next;
        render();
      }
    } catch {
      // ignore focus refresh failure
    }
  });

  await listenDragDrop(async (paths) => {
    if (paths.length > 0 && activeSection === "history") {
      await inspectBatchFiles(paths);
    }
  });

  await listenEvent<HubNavigatePayload>("hub:navigate", async (nav) => {
    await applyNavigation(nav);
    render();
  });

  await listenEvent<BatchProgressEvent>("conversion:progress", (ev) => {
    batchProgress = ev.percent;
    batchStageText = ev.stage;
    if (activeSection === "history") {
      const fill = root.querySelector<HTMLElement>(".progress-fill");
      if (fill) fill.style.width = `${batchProgress}%`;
      const label = root.querySelector<HTMLElement>("#b-progress-label");
      if (label) label.textContent = `${batchProgress}% · ${batchStageText}`;
    }
  });

  await listenEvent<FlipSettings>("settings:changed", (next) => {
    settings = next;
    render();
  });

  await listenEvent<unknown>("history:changed", async () => {
    if (!isTauriRuntime()) return;
    recent = await api.getRecentConversions();
    if (activeSection === "history") render();
  });
}
