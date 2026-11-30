import { GazeDwellTracker } from "../gazeDwell";
import { resolveUiLocale, tStrings } from "../i18n";
import { api, escapeHtml, isTauriRuntime, listenDragDrop, listenEvent } from "../ipc";
import type {
  BatchProgressEvent,
  ConversionCompletePayload,
  FlipSettings,
  WheelFormatOption,
  WheelStatePayload,
} from "../types";
import {
  FAN_INNER_RADIUS,
  FAN_LABEL_RADIUS,
  fitFan,
  fitLabelFontSize,
  hitFanChild,
  hitPrimarySlice,
  partitionFormats,
  partitionQuickTools,
  pointAtRadiusAngle,
  PRIMARY_INNER_RADIUS,
  PRIMARY_LABEL_RADIUS,
  PRIMARY_OUTER_RADIUS,
  sectorSvgPath,
  WHEEL_CENTER,
  WHEEL_WINDOW_SIZE,
  type FittedFan,
  type WheelFanChild,
  type WheelSlot,
} from "../wheelLayout";

const SVG_NS = "http://www.w3.org/2000/svg";
const IDLE_PREVIEW_SLOTS = ["DOCX", "WEBP", "PDF", "MD", "HTML", "EPUB", "JPG", "PNG"] as const;

export async function mountWheelView(root: HTMLElement): Promise<void> {
  let settings: FlipSettings | null = null;
  let state: WheelStatePayload = {
    openEpoch: 0,
    files: [],
    isDrag: false,
    isClipboard: false,
    clipboardUsesTempStaging: false,
    clipboardDescription: null,
    browserCandidate: null,
    face: "formats",
    compatibleFormats: [],
    quickTools: [],
    extensionGroups: [],
    originX: WHEEL_CENTER.x,
    originY: WHEEL_CENTER.y,
    availabilityMessage: "Drop local files or browser media here",
    primarySourceExt: "",
    family: null,
    imageWidth: null,
    imageHeight: null,
    diagnosticMessage: "",
  };

  let selectedGroupExt: string | null = null;
  let packZip = false;
  let converting = false;
  let progressPct = 0;
  let completionBadge: { ok: boolean; text: string; hasTrash: boolean } | null = null;
  let hoveredPrimaryIndex = -1;
  let hoveredFanIndex = -1;
  let openGroupIndex = -1;
  let lastHoveredKey = "";
  let thumbDataUrl: string | null = null;
  let lastThumbPath = "";
  const thumbCache = new Map<string, string>();
  const toolPresetIndex = new Map<string, number>();
  let flipping = false;
  let flipTimer1: ReturnType<typeof setTimeout> | null = null;
  let flipTimer2: ReturnType<typeof setTimeout> | null = null;
  let dragOverIdle = false;
  let currentOpenEpoch = 0;
  let dragDropHandledEpoch = -1;
  let activeConversionId = 0;
  let handledConversionId = 0;
  let dismissTimer: ReturnType<typeof setTimeout> | null = null;

  root.innerHTML = `
    <div class="wheel-root" id="wheel-root">
      <div class="wheel-mixed-bar" id="wheel-mixed-bar" hidden></div>
      <div class="wheel-face-pill" id="wheel-face-pill" hidden>
        <button class="wheel-face-btn" data-face="formats"></button>
        <button class="wheel-face-btn" data-face="tools"></button>
      </div>
      <div class="wheel-stage" id="wheel-stage">
        <svg class="wheel-svg" id="wheel-svg" viewBox="0 0 ${WHEEL_WINDOW_SIZE} ${WHEEL_WINDOW_SIZE}" aria-label="FLIP Radial Wheel">
          <g id="wheel-base-layer"></g>
          <g id="wheel-fan-layer"></g>
          <g id="wheel-hub-layer"></g>
        </svg>
        <div class="wheel-center-overlay" id="wheel-center-overlay"></div>
      </div>
      <div class="wheel-bottom-bar" id="wheel-bottom-bar" hidden></div>
    </div>
  `;

  const wheelRoot = root.querySelector<HTMLElement>("#wheel-root")!;
  const stage = root.querySelector<HTMLElement>("#wheel-stage")!;
  const svg = root.querySelector<SVGSVGElement>("#wheel-svg")!;
  const baseLayer = root.querySelector<SVGGElement>("#wheel-base-layer")!;
  const fanLayer = root.querySelector<SVGGElement>("#wheel-fan-layer")!;
  const hubLayer = root.querySelector<SVGGElement>("#wheel-hub-layer")!;
  const centerOverlay = root.querySelector<HTMLElement>("#wheel-center-overlay")!;
  const mixedBar = root.querySelector<HTMLElement>("#wheel-mixed-bar")!;
  const facePill = root.querySelector<HTMLElement>("#wheel-face-pill")!;
  const bottomBar = root.querySelector<HTMLElement>("#wheel-bottom-bar")!;

  let cachedSvgRect: DOMRect | null = null;
  const refreshSvgRect = (): DOMRect => {
    cachedSvgRect = svg.getBoundingClientRect();
    return cachedSvgRect;
  };
  window.addEventListener("resize", () => {
    cachedSvgRect = null;
  });

  type PrimarySliceRef = {
    g: SVGGElement;
    path: SVGPathElement;
    slot: WheelSlot;
    isHot: boolean;
  };
  type FanSliceRef = {
    g: SVGGElement;
    path: SVGPathElement;
    child: WheelFanChild;
    isHot: boolean;
  };
  let primarySliceRefs: PrimarySliceRef[] = [];
  let fanSliceRefs: FanSliceRef[] = [];
  let renderedFanGroupIndex = -1;
  let progressRingEl: SVGCircleElement | null = null;
  let hubCircleEl: SVGCircleElement | null = null;

  const activeSelection = (): {
    files: string[];
    formats: WheelFormatOption[];
    extLabel: string;
  } => {
    if (selectedGroupExt && state.extensionGroups.length > 1) {
      const grp = state.extensionGroups.find((g) => g.extension === selectedGroupExt);
      if (grp) {
        const targetSet = new Set(grp.targets.map((x) => x.toLowerCase()));
        return {
          files: grp.files,
          formats: state.compatibleFormats.filter((f) => targetSet.has(f.extension.toLowerCase())),
          extLabel: grp.extension.toUpperCase(),
        };
      }
    }
    return {
      files: state.files,
      formats: state.compatibleFormats,
      extLabel: state.primarySourceExt ? state.primarySourceExt.toUpperCase() : "FLIP",
    };
  };

  let currentSlots: WheelSlot[] = [];
  let currentFan: FittedFan | null = null;

  const computeFanForOpenGroup = () => {
    if (openGroupIndex >= 0 && openGroupIndex < currentSlots.length) {
      const children = currentSlots[openGroupIndex].children;
      currentFan =
        children.length > 0
          ? fitFan(openGroupIndex, currentSlots.length, children.length)
          : null;
    } else {
      currentFan = null;
    }
  };

  const computeSlotsAndFan = () => {
    const locale = resolveUiLocale(settings?.language);
    const { formats } = activeSelection();
    const useTools =
      state.face === "tools" &&
      (settings?.showQuickToolsFace ?? true) &&
      state.quickTools.length > 0;

    currentSlots = useTools
      ? partitionQuickTools(state.quickTools, locale)
      : partitionFormats(formats, locale);

    computeFanForOpenGroup();
  };

  const triggerTarget = async (opts: {
    targetSpec: string;
    params?: Record<string, unknown>;
    openPreview?: boolean;
    toolId?: string;
  }) => {
    if (converting || !isTauriRuntime()) return;
    const sel = activeSelection();
    if (opts.openPreview && sel.files.length > 0) {
      await api.openPreviewWindow(sel.files[0], opts.toolId).catch(() => {});
      return;
    }

    activeConversionId++;
    const myId = activeConversionId;
    converting = true;
    progressPct = 5;
    completionBadge = null;
    if (dismissTimer) {
      clearTimeout(dismissTimer);
      dismissTimer = null;
    }
    render();

    try {
      const res = await api.executeConversion({
        files: sel.files,
        targetSpec: opts.targetSpec,
        params: opts.params ?? null,
        packZip,
        isClipboard: state.isClipboard,
        clipboardTempStaging: state.clipboardUsesTempStaging,
        browserCandidate: state.browserCandidate,
        fromBatch: false,
      });
      handleConversionDone(res, myId);
    } catch (err) {
      converting = false;
      completionBadge = { ok: false, text: String(err), hasTrash: false };
      render();
      dismissTimer = setTimeout(() => {
        void api.dismissWheel("error");
      }, 2400);
    }
  };

  const handleConversionDone = (res: ConversionCompletePayload, convId?: number) => {
    if (res.fromBatch) return;
    if (convId !== undefined && convId === handledConversionId) return;
    if (convId === undefined && (!converting || activeConversionId === handledConversionId)) return;
    handledConversionId = activeConversionId;
    converting = false;
    progressPct = res.success ? 100 : 0;
    const hasTrash = (res.batch?.trashedPairs?.length ?? 0) > 0;
    completionBadge = {
      ok: res.success,
      text: res.success
        ? (res.batch?.summaryMessage ?? "Done")
        : (res.error ?? res.batch?.summaryMessage ?? "Failed"),
      hasTrash,
    };
    render();
    const delay = hasTrash ? 1800 : res.success ? 420 : 1800;
    if (dismissTimer) clearTimeout(dismissTimer);
    dismissTimer = setTimeout(() => {
      if (isTauriRuntime()) {
        void api.dismissWheel("completed");
      }
    }, delay);
  };

  const triggerSlotOrChild = (slotIndex: number, fanIndex: number): boolean => {
    const slot = currentSlots[slotIndex];
    if (!slot) return false;

    if (slot.children.length > 0) {
      if (fanIndex >= 0 && fanIndex < slot.children.length) {
        const child: WheelFanChild = slot.children[fanIndex];
        if (child.format) {
          void triggerTarget({ targetSpec: child.format.extension });
          return true;
        }
        if (child.tool) {
          void triggerTarget({
            targetSpec: `tool:${child.tool.id}`,
            params: child.toolParams,
            openPreview: Boolean(child.openPreview || child.tool.requiresPreviewUi),
            toolId: child.tool.id,
          });
          return true;
        }
      }
      if (slot.tool) {
        const pIdx = (toolPresetIndex.get(slot.tool.id) ?? 0) % slot.children.length;
        return triggerSlotOrChild(slotIndex, pIdx);
      }
      // If clicked directly on parent overflow slice during non-drag, expand its fan!
      if (!state.isDrag) {
        openGroupIndex = openGroupIndex === slotIndex ? -1 : slotIndex;
        computeFanForOpenGroup();
        renderFanLayer();
        updateHoverStyling();
      }
      return false;
    }

    if (slot.format) {
      void triggerTarget({ targetSpec: slot.format.extension });
      return true;
    }

    if (slot.tool) {
      void triggerTarget({
        targetSpec: `tool:${slot.tool.id}`,
        openPreview: slot.tool.requiresPreviewUi,
        toolId: slot.tool.id,
      });
      return true;
    }

    return false;
  };

  const gazeTracker = new GazeDwellTracker({
    dwellMs: (settings as FlipSettings | null)?.gazeDwellMs ?? 1100,
    onProgress: () => {
      // Subtle ring progress renders via SVG stroke on active slice when dwell active
    },
    onActivate: (targetId) => {
      if (state.isDrag || converting) return;
      if (targetId.startsWith("fan:")) {
        const idx = Number(targetId.slice(4));
        if (openGroupIndex >= 0) {
          triggerSlotOrChild(openGroupIndex, idx);
        }
      } else if (targetId.startsWith("pri:")) {
        const idx = Number(targetId.slice(4));
        triggerSlotOrChild(idx, -1);
      }
    },
  });

  let pendingPointerCoords: { x: number; y: number } | null = null;
  let pointerRafId = 0;

  const updateHoverStyling = () => {
    let anyChanged = false;
    for (let i = 0; i < primarySliceRefs.length; i++) {
      const ref = primarySliceRefs[i];
      const nextHot = (hoveredPrimaryIndex === i && hoveredFanIndex < 0) || openGroupIndex === i;
      if (ref.isHot !== nextHot) {
        anyChanged = true;
        ref.isHot = nextHot;
        ref.g.classList.toggle("active", nextHot);
        ref.path.setAttribute(
          "fill",
          nextHot
            ? (ref.slot.accentHex ?? "#ff7a18")
            : ref.slot.isLastUsed
              ? "rgba(255, 122, 24, 0.2)"
              : "#222530",
        );
        ref.path.setAttribute(
          "stroke",
          nextHot
            ? "#fff"
            : ref.slot.isFavorite
              ? "rgba(251, 191, 36, 0.55)"
              : "#323747",
        );
        ref.path.setAttribute("stroke-width", nextHot ? "1.5" : "1");
      }
    }

    for (let idx = 0; idx < fanSliceRefs.length; idx++) {
      const ref = fanSliceRefs[idx];
      const nextHot = hoveredFanIndex === idx;
      if (ref.isHot !== nextHot) {
        anyChanged = true;
        ref.isHot = nextHot;
        ref.g.classList.toggle("active", nextHot);
        ref.path.setAttribute("fill", nextHot ? (ref.child.accentHex ?? "#ff7a18") : "#1b1e28");
        ref.path.setAttribute("stroke", nextHot ? "#fff" : "#3a4052");
        ref.path.setAttribute("stroke-width", nextHot ? "1.5" : "1");
      }
    }

    if (anyChanged) {
      renderCenter();
    }
  };

  const cycleActiveToolPreset = () => {
    if (state.face !== "tools" || hoveredPrimaryIndex < 0) return;
    const slot = currentSlots[hoveredPrimaryIndex];
    if (!slot?.tool || slot.children.length === 0) return;
    const nextIdx = ((toolPresetIndex.get(slot.tool.id) ?? 0) + 1) % slot.children.length;
    toolPresetIndex.set(slot.tool.id, nextIdx);
    openGroupIndex = hoveredPrimaryIndex;
    hoveredFanIndex = nextIdx;
    computeFanForOpenGroup();
    renderFanLayer();
    if (isTauriRuntime()) {
      void api.playWheelFeedback("tick").catch(() => {});
    }
    updateHoverStyling();
    renderCenter();
  };

  const updateChromeFanAvoidance = () => {
    if (currentFan && openGroupIndex >= 0 && openGroupIndex < currentSlots.length) {
      const fan = currentFan;
      let minY = WHEEL_WINDOW_SIZE;
      let maxY = 0;
      for (let idx = 0; idx < fan.count; idx++) {
        const sDeg = fan.startDeg + idx * fan.stepDeg + fan.gapDeg;
        const eDeg = fan.startDeg + (idx + 1) * fan.stepDeg - fan.gapDeg;
        const mDeg = (sDeg + eDeg) / 2;
        for (const deg of [sDeg, mDeg, eDeg]) {
          for (const rad of [FAN_INNER_RADIUS, fan.outerRadius]) {
            const p = pointAtRadiusAngle(rad, deg);
            if (p.y < minY) minY = p.y;
            if (p.y > maxY) maxY = p.y;
          }
        }
      }
      mixedBar.classList.toggle("wheel-bar-dodged", minY < 60);
      bottomBar.classList.toggle("wheel-bar-dodged", maxY > 536);
    } else {
      mixedBar.classList.remove("wheel-bar-dodged");
      bottomBar.classList.remove("wheel-bar-dodged");
    }
  };

  const renderFanLayer = () => {
    while (fanLayer.firstChild) fanLayer.removeChild(fanLayer.firstChild);
    fanSliceRefs = [];
    renderedFanGroupIndex = openGroupIndex;

    if (currentFan && openGroupIndex >= 0 && openGroupIndex < currentSlots.length) {
      const parentSlot = currentSlots[openGroupIndex];
      const fan = currentFan;
      parentSlot.children.forEach((child, idx) => {
        const sDeg = fan.startDeg + idx * fan.stepDeg + fan.gapDeg;
        const eDeg = fan.startDeg + (idx + 1) * fan.stepDeg - fan.gapDeg;
        const isHot = hoveredFanIndex === idx;

        const g = document.createElementNS(SVG_NS, "g");
        g.classList.add("wheel-slice");
        if (isHot) g.classList.add("active");
        g.dataset.fan = String(idx);

        const path = document.createElementNS(SVG_NS, "path");
        path.setAttribute(
          "d",
          sectorSvgPath(FAN_INNER_RADIUS, fan.outerRadius, sDeg, eDeg),
        );
        path.setAttribute("fill", isHot ? (child.accentHex ?? "#ff7a18") : "#1b1e28");
        path.setAttribute("stroke", isHot ? "#fff" : "#3a4052");
        path.setAttribute("stroke-width", isHot ? "1.5" : "1");
        g.appendChild(path);

        const mid = fan.startDeg + (idx + 0.5) * fan.stepDeg;
        const pt = pointAtRadiusAngle(
          (FAN_INNER_RADIUS + fan.outerRadius) / 2,
          mid,
        );
        const text = document.createElementNS(SVG_NS, "text");
        text.classList.add("wheel-slice-label");
        text.setAttribute("x", pt.x.toFixed(2));
        text.setAttribute("y", pt.y.toFixed(2));
        text.setAttribute("font-size", String(fitLabelFontSize(child.label, true)));
        text.textContent = child.label;
        g.appendChild(text);

        fanLayer.appendChild(g);
        fanSliceRefs.push({ g, path, child, isHot });
      });
    }
    updateChromeFanAvoidance();
  };

  const applyPointerXY = (x: number, y: number) => {
    if (converting || (state.files.length === 0 && !state.browserCandidate)) return;
    if (currentSlots.length === 0) {
      computeSlotsAndFan();
    }

    const prevOpenGroup = openGroupIndex;
    let nextPrimary = hitPrimarySlice(x, y, currentSlots.length);
    let nextFan = -1;

    if (currentFan && openGroupIndex >= 0) {
      nextFan = hitFanChild(currentFan, x, y);
      if (nextFan >= 0) {
        nextPrimary = openGroupIndex;
      }
    }

    if (nextPrimary >= 0 && currentSlots[nextPrimary]?.children.length) {
      openGroupIndex = nextPrimary;
    } else if (nextFan < 0 && nextPrimary >= 0 && openGroupIndex !== nextPrimary) {
      openGroupIndex = -1;
    } else if (openGroupIndex >= 0 && nextPrimary < 0 && nextFan < 0) {
      const dist = Math.hypot(x - WHEEL_CENTER.x, y - WHEEL_CENTER.y);
      if (dist >= PRIMARY_OUTER_RADIUS - 4 && dist <= FAN_INNER_RADIUS + 4) {
        // Keep group fan open while bridging the gap between primary ring and outer fan
      } else if (dist < PRIMARY_INNER_RADIUS - 8 || dist > 290) {
        openGroupIndex = -1;
      }
    }

    const hoverKey =
      nextFan >= 0 ? `fan:${openGroupIndex}:${nextFan}` : nextPrimary >= 0 ? `pri:${nextPrimary}` : "";
    const changed = hoverKey !== lastHoveredKey;
    hoveredPrimaryIndex = nextPrimary;
    hoveredFanIndex = nextFan;

    if (openGroupIndex !== prevOpenGroup || renderedFanGroupIndex !== openGroupIndex) {
      computeFanForOpenGroup();
      renderFanLayer();
    }

    if (changed) {
      lastHoveredKey = hoverKey;
      if (hoverKey && isTauriRuntime()) {
        void api.playWheelFeedback("tick").catch(() => {});
      }
      updateHoverStyling();
    }

    if ((settings?.enableGazeOrb ?? false) && !state.isDrag) {
      const dwellTarget =
        nextFan >= 0
          ? `fan:${nextFan}`
          : nextPrimary >= 0 && currentSlots[nextPrimary]?.children.length === 0
            ? `pri:${nextPrimary}`
            : null;
      gazeTracker.pointerMove(dwellTarget, x, y);
    }
  };

  const schedulePointerXY = (x: number, y: number) => {
    pendingPointerCoords = { x, y };
    if (pointerRafId) return;
    pointerRafId = requestAnimationFrame(() => {
      pointerRafId = 0;
      const pt = pendingPointerCoords;
      if (pt) {
        pendingPointerCoords = null;
        applyPointerXY(pt.x, pt.y);
      }
    });
  };

  const flushPointerXY = (x?: number, y?: number) => {
    if (pointerRafId) {
      cancelAnimationFrame(pointerRafId);
      pointerRafId = 0;
    }
    if (x !== undefined && y !== undefined) {
      pendingPointerCoords = null;
      applyPointerXY(x, y);
    } else if (pendingPointerCoords) {
      const pt = pendingPointerCoords;
      pendingPointerCoords = null;
      applyPointerXY(pt.x, pt.y);
    }
  };

  const resetStageTransform = () => {
    if (flipTimer1) {
      clearTimeout(flipTimer1);
      flipTimer1 = null;
    }
    if (flipTimer2) {
      clearTimeout(flipTimer2);
      flipTimer2 = null;
    }
    flipping = false;
    stage.style.transition = "";
    stage.style.transform = "scaleX(1) scaleY(1)";
    stage.style.opacity = "1";
  };

  const animateFaceFlip = (nextFace: "formats" | "tools") => {
    if (flipping || state.face === nextFace) return;
    flipping = true;
    stage.style.transition = "transform 120ms cubic-bezier(0.4, 0, 1, 1), opacity 120ms ease";
    stage.style.transform = "scaleX(0.92) scaleY(0.02)";
    stage.style.opacity = "0.65";

    flipTimer1 = setTimeout(() => {
      flipTimer1 = null;
      state.face = nextFace;
      openGroupIndex = -1;
      hoveredPrimaryIndex = -1;
      hoveredFanIndex = -1;
      lastHoveredKey = "";
      render();
      if (isTauriRuntime()) {
        void api.wheelSetFace(nextFace).catch(() => {});
      }
      requestAnimationFrame(() => {
        stage.style.transition = "transform 120ms cubic-bezier(0, 0, 0.2, 1), opacity 120ms ease";
        stage.style.transform = "scaleX(1) scaleY(1)";
        stage.style.opacity = "1";
        flipTimer2 = setTimeout(() => {
          flipTimer2 = null;
          flipping = false;
        }, 125);
      });
    }, 120);
  };

  const requestThumbnailIfNeeded = (forceRefresh = false) => {
    const first = state.files[0];
    if (!first || !isTauriRuntime()) return;
    if (!forceRefresh && first === lastThumbPath) return;
    lastThumbPath = first;
    const cached = thumbCache.get(first);
    if (cached && thumbDataUrl !== cached) {
      thumbDataUrl = cached;
      renderCenter();
    } else if (!cached && thumbDataUrl !== null) {
      thumbDataUrl = null;
      renderCenter();
    }
    void api
      .getThumbnail(first, 96)
      .then((res) => {
        if (res.ok && res.pngBase64 && lastThumbPath === first) {
          const url = `data:image/png;base64,${res.pngBase64}`;
          if (thumbCache.size >= 16) {
            const oldest = thumbCache.keys().next().value;
            if (oldest) thumbCache.delete(oldest);
          }
          thumbCache.set(first, url);
          if (thumbDataUrl !== url) {
            thumbDataUrl = url;
            renderCenter();
          }
        }
      })
      .catch(() => {});
  };

  const renderCenter = () => {
    const locale = resolveUiLocale(settings?.language);
    const t = tStrings(locale);
    const sel = activeSelection();
    const hasPayload = state.files.length > 0 || Boolean(state.browserCandidate);

    if (completionBadge) {
      centerOverlay.style.backgroundImage = "none";
      centerOverlay.innerHTML = `
        <div class="wheel-center-ext" style="color:${completionBadge.ok ? "#10b981" : "#ef4444"}">
          ${completionBadge.ok ? "✓" : "!"}
        </div>
        <div class="wheel-center-meta" style="color:#e5e7eb;font-size:10px;max-width:92px;overflow:hidden;text-overflow:ellipsis;">
          ${escapeHtml(completionBadge.text)}
        </div>
      `;
      return;
    }

    if (converting) {
      centerOverlay.style.backgroundImage = "none";
      centerOverlay.innerHTML = `
        <div class="wheel-center-ext">${progressPct}%</div>
        <div class="wheel-center-meta">${escapeHtml(t.wheelConverting)}</div>
      `;
      return;
    }

    if (!hasPayload) {
      centerOverlay.style.backgroundImage = "none";
      centerOverlay.innerHTML = `
        <div class="wheel-center-idle-hint">${escapeHtml(locale === "it" ? "Trascina qui un file" : "Drop a file here")}</div>
      `;
      return;
    }

    const fileLabel = state.browserCandidate
      ? t.wheelBrowserTag
      : state.isClipboard
        ? t.wheelClipboardTag
        : sel.files.length <= 1
          ? t.wheelFileSingle
          : t.wheelFilesCount.replace("{n}", String(sel.files.length));

    let titleText = sel.extLabel;
    let metaText = fileLabel;
    let badgeHtml =
      state.imageWidth && state.imageHeight
        ? `<span class="wheel-center-badge">${state.imageWidth}×${state.imageHeight}</span>`
        : state.isClipboard && state.clipboardDescription
          ? `<span class="wheel-center-badge">${escapeHtml(state.clipboardDescription)}</span>`
          : "";

    if (hoveredFanIndex >= 0 && openGroupIndex >= 0) {
      const parentSlot = currentSlots[openGroupIndex];
      const child = parentSlot?.children[hoveredFanIndex];
      if (child?.format) {
        titleText = child.label;
        metaText = `${sel.extLabel} → ${child.label}`;
        if (packZip) badgeHtml = `<span class="wheel-center-badge">+ ZIP</span>`;
      } else if (child?.tool) {
        titleText = child.label;
        metaText = parentSlot?.sublabel || child.tool.nameEn;
      }
    } else if (hoveredPrimaryIndex >= 0 && currentSlots[hoveredPrimaryIndex]) {
      const slot = currentSlots[hoveredPrimaryIndex];
      if (slot.format) {
        titleText = slot.label;
        metaText = `${sel.extLabel} → ${slot.label}`;
        if (packZip) badgeHtml = `<span class="wheel-center-badge">+ ZIP</span>`;
      } else if (slot.tool) {
        titleText = slot.sublabel || slot.label;
        if (slot.children.length > 0) {
          const pIdx = (toolPresetIndex.get(slot.tool.id) ?? 0) % slot.children.length;
          metaText = `${slot.children[pIdx].label} · A`;
        }
      } else {
        titleText = slot.label;
        metaText =
          locale === "it"
            ? `${slot.children.length} formati`
            : `${slot.children.length} formats`;
      }
    } else if (packZip) {
      badgeHtml = `<span class="wheel-center-badge">+ ZIP</span>`;
    }

    centerOverlay.style.backgroundImage = thumbDataUrl
      ? `linear-gradient(rgba(15, 17, 24, 0.68), rgba(15, 17, 24, 0.78)), url("${thumbDataUrl}")`
      : "none";
    centerOverlay.style.backgroundSize = "cover";
    centerOverlay.style.backgroundPosition = "center";

    centerOverlay.innerHTML = `
      <div class="wheel-center-ext">${escapeHtml(titleText)}</div>
      <div class="wheel-center-meta">${escapeHtml(metaText)}</div>
      ${badgeHtml}
    `;
  };

  const render = () => {
    const locale = resolveUiLocale(settings?.language);
    const t = tStrings(locale);
    const hasPayload = state.files.length > 0 || Boolean(state.browserCandidate);

    wheelRoot.classList.toggle("is-drag", state.isDrag);
    stage.classList.add("idle-bg");

    if (!hasPayload) {
      while (baseLayer.firstChild) baseLayer.removeChild(baseLayer.firstChild);
      while (fanLayer.firstChild) fanLayer.removeChild(fanLayer.firstChild);
      while (hubLayer.firstChild) hubLayer.removeChild(hubLayer.firstChild);
      primarySliceRefs = [];
      fanSliceRefs = [];
      renderedFanGroupIndex = -1;
      progressRingEl = null;
      lastThumbPath = "";
      thumbDataUrl = null;
      mixedBar.hidden = true;
      facePill.hidden = true;
      centerOverlay.classList.remove("has-face-pill");
      mixedBar.classList.remove("wheel-bar-dodged");
      bottomBar.classList.remove("wheel-bar-dodged");

      const backDisc = document.createElementNS(SVG_NS, "circle");
      backDisc.setAttribute("cx", String(WHEEL_CENTER.x));
      backDisc.setAttribute("cy", String(WHEEL_CENTER.y));
      backDisc.setAttribute("r", "210");
      backDisc.setAttribute("fill", "rgba(18, 19, 24, 0.92)");
      backDisc.setAttribute("stroke", dragOverIdle ? "#ff7a18" : "#2e3240");
      backDisc.setAttribute("stroke-width", "1.5");
      baseLayer.appendChild(backDisc);

      const nIdle = IDLE_PREVIEW_SLOTS.length;
      const stepIdle = 360 / nIdle;
      const gapIdle = Math.min(1.6, stepIdle * 0.045);
      IDLE_PREVIEW_SLOTS.forEach((lbl, i) => {
        const start = i * stepIdle - stepIdle / 2 + gapIdle;
        const end = (i + 1) * stepIdle - stepIdle / 2 - gapIdle;

        const g = document.createElementNS(SVG_NS, "g");
        g.classList.add("wheel-slice");
        g.setAttribute("opacity", "0.38");
        g.style.pointerEvents = "none";

        const path = document.createElementNS(SVG_NS, "path");
        path.setAttribute(
          "d",
          sectorSvgPath(PRIMARY_INNER_RADIUS + 4, PRIMARY_OUTER_RADIUS, start, end),
        );
        path.setAttribute("fill", "#222530");
        path.setAttribute("stroke", "#323747");
        path.setAttribute("stroke-width", "1");
        g.appendChild(path);

        const pt = pointAtRadiusAngle(PRIMARY_LABEL_RADIUS, i * stepIdle);
        const text = document.createElementNS(SVG_NS, "text");
        text.classList.add("wheel-slice-label");
        text.setAttribute("x", pt.x.toFixed(2));
        text.setAttribute("y", pt.y.toFixed(2));
        text.setAttribute("font-size", String(fitLabelFontSize(lbl, false)));
        text.textContent = lbl;
        g.appendChild(text);

        baseLayer.appendChild(g);
      });

      const hub = document.createElementNS(SVG_NS, "circle");
      hub.setAttribute("cx", String(WHEEL_CENTER.x));
      hub.setAttribute("cy", String(WHEEL_CENTER.y));
      hub.setAttribute("r", String(PRIMARY_INNER_RADIUS));
      hub.setAttribute("fill", "#151720");
      hub.setAttribute("stroke", dragOverIdle ? "#ff7a18" : "#2f3445");
      hub.setAttribute("stroke-width", "1.5");
      hubLayer.appendChild(hub);
      hubCircleEl = hub;

      renderCenter();

      bottomBar.hidden = false;
      bottomBar.innerHTML = `
        <button class="wheel-pill active" id="idle-pick-btn">${escapeHtml(t.wheelPickBtn)}</button>
        <button class="wheel-pill" id="idle-clip-btn">${escapeHtml(t.wheelClipboardBtn)}</button>
        <button class="wheel-pill" id="idle-hub-btn">${escapeHtml(t.wheelSettingsBtn)}</button>
      `;

      bottomBar.querySelector("#idle-pick-btn")?.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        const picked = await api.pickFilesDialog();
        if (picked.length > 0) {
          await api.openWindow("wheel", undefined, picked);
        }
      });
      bottomBar.querySelector("#idle-clip-btn")?.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        state = await api.wheelFlipClipboard();
        render();
      });
      bottomBar.querySelector("#idle-hub-btn")?.addEventListener("click", () => {
        if (isTauriRuntime()) void api.openWindow("hub", "wheel");
      });
      return;
    }

    computeSlotsAndFan();
    requestThumbnailIfNeeded();

    // Mixed extension pills bar
    if (state.extensionGroups.length > 1) {
      mixedBar.hidden = false;
      const total = state.files.length;
      mixedBar.innerHTML = [
        `<button class="pill pill-btn ${selectedGroupExt === null ? "active" : ""}" data-grp="">${escapeHtml(
          t.wheelGroupAll.replace("{n}", String(total)),
        )}</button>`,
        ...state.extensionGroups.map(
          (g) =>
            `<button class="pill pill-btn ${selectedGroupExt === g.extension ? "active" : ""}" data-grp="${escapeHtml(
              g.extension,
            )}">.${escapeHtml(g.extension.toUpperCase())} (${g.count})</button>`,
        ),
      ].join("");

      mixedBar.querySelectorAll<HTMLButtonElement>("[data-grp]").forEach((btn) => {
        btn.addEventListener("click", () => {
          selectedGroupExt = btn.dataset.grp || null;
          openGroupIndex = -1;
          hoveredPrimaryIndex = -1;
          hoveredFanIndex = -1;
          render();
        });
      });
    } else {
      mixedBar.hidden = true;
    }

    // Face toggle pill (`Formats · Tools`)
    const hasTools = (settings?.showQuickToolsFace ?? true) && state.quickTools.length > 0;
    facePill.hidden = !hasTools;
    centerOverlay.classList.toggle("has-face-pill", hasTools);
    if (hasTools) {
      const btns = facePill.querySelectorAll<HTMLButtonElement>("[data-face]");
      btns.forEach((btn) => {
        const isTools = btn.dataset.face === "tools";
        btn.textContent = isTools ? t.wheelTools : t.wheelFormats;
        btn.classList.toggle("active", state.face === btn.dataset.face);
      });
    }

    // Bottom action pills (+ ZIP / QuickLook / Undo Trash)
    bottomBar.hidden = false;
    bottomBar.innerHTML = `
      <button class="wheel-pill ${packZip ? "active" : ""}" id="btn-toggle-zip">
        ${escapeHtml(packZip ? t.wheelZipOn : t.wheelPackZip)}
      </button>
      ${
        state.files.length > 0
          ? `<button class="wheel-pill" id="btn-quicklook">${escapeHtml(t.wheelQuickLookHint)}</button>`
          : ""
      }
      ${
        completionBadge?.hasTrash
          ? `<button class="wheel-pill active" id="btn-undo-trash">${escapeHtml(t.wheelUndoTrash)}</button>`
          : ""
      }
    `;

    bottomBar.querySelector("#btn-toggle-zip")?.addEventListener("click", () => {
      packZip = !packZip;
      render();
    });
    bottomBar.querySelector("#btn-quicklook")?.addEventListener("click", () => {
      if (state.files.length > 0 && isTauriRuntime()) {
        void api.openPreviewWindow(state.files[0]);
      }
    });
    bottomBar.querySelector("#btn-undo-trash")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      const restored = await api.undoLastTrash().catch(() => 0);
      if (restored > 0) {
        completionBadge = { ok: true, text: `Restored ${restored}`, hasTrash: false };
        render();
      }
    });

    // Build Wheel SVG cleanly into layered <g> containers
    while (baseLayer.firstChild) baseLayer.removeChild(baseLayer.firstChild);
    primarySliceRefs = [];

    // Outer backing disc (diameter 420, r=210)
    const backDisc = document.createElementNS(SVG_NS, "circle");
    backDisc.setAttribute("cx", String(WHEEL_CENTER.x));
    backDisc.setAttribute("cy", String(WHEEL_CENTER.y));
    backDisc.setAttribute("r", "210");
    backDisc.setAttribute("fill", "rgba(18, 19, 24, 0.92)");
    backDisc.setAttribute("stroke", "#2e3240");
    backDisc.setAttribute("stroke-width", "1.5");
    baseLayer.appendChild(backDisc);

    const n = currentSlots.length;
    if (n === 0) {
      const emptyLabel = document.createElementNS(SVG_NS, "text");
      emptyLabel.setAttribute("x", String(WHEEL_CENTER.x));
      emptyLabel.setAttribute("y", String(WHEEL_CENTER.y + 84));
      emptyLabel.setAttribute("text-anchor", "middle");
      emptyLabel.setAttribute("fill", "#9ca3af");
      emptyLabel.setAttribute("font-size", "12");
      emptyLabel.textContent = state.availabilityMessage || t.wheelNoTargets;
      baseLayer.appendChild(emptyLabel);
    } else {
      const step = 360 / n;
      const gap = Math.min(1.6, step * 0.045);

      currentSlots.forEach((slot, i) => {
        const start = i * step - step / 2 + gap;
        const end = (i + 1) * step - step / 2 - gap;
        const isHot = (hoveredPrimaryIndex === i && hoveredFanIndex < 0) || openGroupIndex === i;

        const g = document.createElementNS(SVG_NS, "g");
        g.classList.add("wheel-slice");
        if (isHot) g.classList.add("active");
        g.dataset.primary = String(i);

        const path = document.createElementNS(SVG_NS, "path");
        path.setAttribute(
          "d",
          sectorSvgPath(PRIMARY_INNER_RADIUS + 4, PRIMARY_OUTER_RADIUS, start, end),
        );
        const activeFill = slot.accentHex ?? "#ff7a18";
        path.setAttribute(
          "fill",
          isHot
            ? activeFill
            : slot.isLastUsed
              ? "rgba(255, 122, 24, 0.2)"
              : "#222530",
        );
        path.setAttribute(
          "stroke",
          isHot
            ? "#fff"
            : slot.isFavorite
              ? "rgba(251, 191, 36, 0.55)"
              : "#323747",
        );
        path.setAttribute("stroke-width", isHot ? "1.5" : "1");
        g.appendChild(path);

        const midAngle = i * step;
        const pt = pointAtRadiusAngle(PRIMARY_LABEL_RADIUS, midAngle);
        const text = document.createElementNS(SVG_NS, "text");
        text.classList.add("wheel-slice-label");
        text.setAttribute("x", pt.x.toFixed(2));
        text.setAttribute("y", pt.y.toFixed(2));
        text.setAttribute("font-size", String(fitLabelFontSize(slot.label, false)));
        text.textContent = slot.label;
        g.appendChild(text);

        if (slot.isFavorite && slot.children.length === 0) {
          const star = document.createElementNS(SVG_NS, "text");
          star.classList.add("wheel-slice-badge");
          star.setAttribute("x", pt.x.toFixed(2));
          star.setAttribute("y", (pt.y + 13).toFixed(2));
          star.textContent = "★";
          g.appendChild(star);
        } else if (slot.children.length > 0) {
          const cnt = document.createElementNS(SVG_NS, "text");
          cnt.classList.add("wheel-slice-badge");
          cnt.setAttribute("x", pt.x.toFixed(2));
          cnt.setAttribute("y", (pt.y + 13).toFixed(2));
          cnt.textContent = `${slot.children.length}`;
          g.appendChild(cnt);
        }

        baseLayer.appendChild(g);
        primarySliceRefs.push({ g, path, slot, isHot });
      });
    }

    renderFanLayer();

    // Center hub + orange progress arc
    while (hubLayer.firstChild) hubLayer.removeChild(hubLayer.firstChild);
    const hub = document.createElementNS(SVG_NS, "circle");
    hub.setAttribute("cx", String(WHEEL_CENTER.x));
    hub.setAttribute("cy", String(WHEEL_CENTER.y));
    hub.setAttribute("r", String(PRIMARY_INNER_RADIUS));
    hub.setAttribute("fill", "#151720");
    hub.setAttribute("stroke", converting ? "#ff7a18" : "#2f3445");
    hub.setAttribute("stroke-width", "1.5");
    hubLayer.appendChild(hub);
    hubCircleEl = hub;

    progressRingEl = null;
    if (converting || completionBadge) {
      const r = PRIMARY_INNER_RADIUS - 3;
      const circ = 2 * Math.PI * r;
      const ring = document.createElementNS(SVG_NS, "circle");
      ring.setAttribute("cx", String(WHEEL_CENTER.x));
      ring.setAttribute("cy", String(WHEEL_CENTER.y));
      ring.setAttribute("r", String(r));
      ring.setAttribute("fill", "none");
      ring.setAttribute(
        "stroke",
        completionBadge ? (completionBadge.ok ? "#10b981" : "#ef4444") : "#ff7a18",
      );
      ring.setAttribute("stroke-width", "4");
      ring.setAttribute("stroke-linecap", "round");
      ring.setAttribute("stroke-dasharray", circ.toFixed(2));
      const pct = completionBadge ? 100 : progressPct;
      ring.setAttribute("stroke-dashoffset", (circ * (1 - pct / 100)).toFixed(2));
      ring.setAttribute("transform", `rotate(-90 ${WHEEL_CENTER.x} ${WHEEL_CENTER.y})`);
      hubLayer.appendChild(ring);
      progressRingEl = ring;
    }

    renderCenter();
    void FAN_LABEL_RADIUS;
  };

  const updateProgressRing = () => {
    if (hubCircleEl) {
      hubCircleEl.setAttribute("stroke", converting ? "#ff7a18" : "#2f3445");
    }
    if (progressRingEl) {
      const r = PRIMARY_INNER_RADIUS - 3;
      const circ = 2 * Math.PI * r;
      const pct = completionBadge ? 100 : progressPct;
      progressRingEl.setAttribute("stroke-dashoffset", (circ * (1 - pct / 100)).toFixed(2));
    }
  };

  render();

  // DOM click/hover interactions inside wheel window
  facePill.querySelectorAll<HTMLButtonElement>("[data-face]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const next = btn.dataset.face === "tools" ? "tools" : "formats";
      animateFaceFlip(next);
    });
  });

  svg.addEventListener("pointermove", (ev) => {
    const rect = cachedSvgRect && cachedSvgRect.width > 0 ? cachedSvgRect : refreshSvgRect();
    if (rect.width <= 0) return;
    const scale = WHEEL_WINDOW_SIZE / rect.width;
    schedulePointerXY((ev.clientX - rect.left) * scale, (ev.clientY - rect.top) * scale);
  });

  svg.addEventListener("pointerup", (ev) => {
    if (ev.button !== 0) return;
    const rect = refreshSvgRect();
    if (rect.width <= 0) return;
    const scale = WHEEL_WINDOW_SIZE / rect.width;
    const lx = (ev.clientX - rect.left) * scale;
    const ly = (ev.clientY - rect.top) * scale;
    const dist = Math.hypot(lx - WHEEL_CENTER.x, ly - WHEEL_CENTER.y);
    if (dist < PRIMARY_INNER_RADIUS && !state.isDrag) {
      if (state.files.length > 0 || state.browserCandidate) {
        if (isTauriRuntime()) void api.dismissWheel("center-click");
      } else if (isTauriRuntime()) {
        void api.pickFilesDialog().then(async (picked) => {
          if (picked.length > 0) {
            await api.openWindow("wheel", undefined, picked);
          }
        });
      }
      return;
    }
    flushPointerXY(lx, ly);
    if (hoveredFanIndex >= 0 && openGroupIndex >= 0) {
      triggerSlotOrChild(openGroupIndex, hoveredFanIndex);
    } else if (hoveredPrimaryIndex >= 0) {
      triggerSlotOrChild(hoveredPrimaryIndex, -1);
    }
  });

  wheelRoot.addEventListener(
    "wheel",
    (ev) => {
      if (!(settings?.enableFlipWithTabOrScroll ?? true)) return;
      if (state.quickTools.length === 0 || !(settings?.showQuickToolsFace ?? true)) return;
      ev.preventDefault();
      if (Math.abs(ev.deltaY) >= 4 || Math.abs(ev.deltaX) >= 4) {
        animateFaceFlip(state.face === "formats" ? "tools" : "formats");
      }
    },
    { passive: false },
  );

  document.addEventListener(
    "keydown",
    (ev) => {
      if (ev.key !== "Escape") return;
      ev.preventDefault();
      ev.stopPropagation();
      if (converting && isTauriRuntime()) {
        void api.cancelConversion().catch(() => {});
      }
      if (isTauriRuntime()) {
        void api.dismissWheel("escape-key");
      }
    },
    true,
  );

  window.addEventListener("keydown", (ev) => {
    if (ev.key === "Tab" && (settings?.enableFlipWithTabOrScroll ?? true)) {
      if (state.quickTools.length > 0 && (settings?.showQuickToolsFace ?? true)) {
        ev.preventDefault();
        animateFaceFlip(state.face === "formats" ? "tools" : "formats");
      }
      return;
    }
    if (!ev.repeat && !ev.metaKey && !ev.ctrlKey && !ev.altKey && (ev.key === "t" || ev.key === "T")) {
      if (state.quickTools.length > 0 && (settings?.showQuickToolsFace ?? true)) {
        ev.preventDefault();
        animateFaceFlip(state.face === "formats" ? "tools" : "formats");
      }
      return;
    }
    if (!ev.repeat && !ev.metaKey && !ev.ctrlKey && !ev.altKey && (ev.key === "a" || ev.key === "A")) {
      ev.preventDefault();
      cycleActiveToolPreset();
      return;
    }
    if ((ev.key === "z" || ev.key === "Z") && (state.files.length > 0 || state.browserCandidate)) {
      packZip = !packZip;
      render();
      return;
    }
    if (ev.code === "Space" && state.files.length > 0 && isTauriRuntime()) {
      ev.preventDefault();
      void api.openPreviewWindow(state.files[0]);
      return;
    }

    const hasActivePayload = state.files.length > 0 || Boolean(state.browserCandidate);
    if (!hasActivePayload || currentSlots.length === 0 || converting) return;

    if (ev.key === "ArrowDown" || ev.key === "ArrowRight" || ev.key === "ArrowUp" || ev.key === "ArrowLeft") {
      ev.preventDefault();
      const dir = ev.key === "ArrowDown" || ev.key === "ArrowRight" ? 1 : -1;
      if (openGroupIndex >= 0 && currentSlots[openGroupIndex]?.children.length > 0 && hoveredFanIndex >= 0) {
        const len = currentSlots[openGroupIndex].children.length;
        hoveredFanIndex = (hoveredFanIndex + dir + len) % len;
      } else {
        const n = currentSlots.length;
        hoveredPrimaryIndex =
          hoveredPrimaryIndex < 0
            ? dir > 0
              ? 0
              : n - 1
            : (hoveredPrimaryIndex + dir + n) % n;
        if (currentSlots[hoveredPrimaryIndex]?.children.length > 0) {
          openGroupIndex = hoveredPrimaryIndex;
          hoveredFanIndex = -1;
        } else {
          openGroupIndex = -1;
          hoveredFanIndex = -1;
        }
        computeFanForOpenGroup();
        renderFanLayer();
      }
      if (isTauriRuntime()) void api.playWheelFeedback("tick").catch(() => {});
      updateHoverStyling();
      renderCenter();
      return;
    }

    if (ev.key === "Enter") {
      if (ev.target instanceof HTMLButtonElement) return;
      if (hoveredFanIndex >= 0 && openGroupIndex >= 0) {
        ev.preventDefault();
        triggerSlotOrChild(openGroupIndex, hoveredFanIndex);
      } else if (hoveredPrimaryIndex >= 0) {
        ev.preventDefault();
        const slot = currentSlots[hoveredPrimaryIndex];
        if (slot && slot.children.length > 0 && !slot.tool) {
          openGroupIndex = hoveredPrimaryIndex;
          hoveredFanIndex = 0;
          computeFanForOpenGroup();
          renderFanLayer();
          updateHoverStyling();
          renderCenter();
        } else {
          triggerSlotOrChild(hoveredPrimaryIndex, -1);
        }
      }
      return;
    }

    if (!ev.metaKey && !ev.ctrlKey && !ev.altKey && /^[1-8]$/.test(ev.key)) {
      const idx = Number(ev.key) - 1;
      if (idx < currentSlots.length) {
        ev.preventDefault();
        hoveredPrimaryIndex = idx;
        hoveredFanIndex = -1;
        openGroupIndex = currentSlots[idx].children.length > 0 ? idx : -1;
        computeFanForOpenGroup();
        renderFanLayer();
        updateHoverStyling();
        renderCenter();
        triggerSlotOrChild(idx, -1);
      }
    }
  });

  // Browser HTML / URL drag-and-drop fallback
  wheelRoot.addEventListener("dragover", (ev) => {
    ev.preventDefault();
    if (!dragOverIdle) {
      dragOverIdle = true;
      if (hubCircleEl) hubCircleEl.setAttribute("stroke", "#ff7a18");
    }
  });
  wheelRoot.addEventListener("dragleave", () => {
    if (dragOverIdle) {
      dragOverIdle = false;
      if (hubCircleEl) hubCircleEl.setAttribute("stroke", converting ? "#ff7a18" : "#2f3445");
    }
  });
  wheelRoot.addEventListener("drop", async (ev) => {
    ev.preventDefault();
    dragOverIdle = false;
    if (hubCircleEl) hubCircleEl.setAttribute("stroke", converting ? "#ff7a18" : "#2f3445");
    if (!isTauriRuntime() || !ev.dataTransfer) return;
    const html = ev.dataTransfer.getData("text/html") || "";
    const url = ev.dataTransfer.getData("text/uri-list") || "";
    const text = ev.dataTransfer.getData("text/plain") || "";
    if (html || url || text) {
      try {
        state = await api.wheelDropBrowserPayload(html, url, text);
        selectedGroupExt = null;
        openGroupIndex = -1;
        render();
      } catch {
        // local file drops handled cleanly by Tauri onDragDropEvent
      }
    }
  });

  await listenDragDrop(async (paths, position) => {
    void position;
    if (!paths.length || !isTauriRuntime() || converting) return;
    if (state.isDrag) {
      if (dragDropHandledEpoch === currentOpenEpoch) return;
      if (hoveredFanIndex >= 0 && openGroupIndex >= 0) {
        if (triggerSlotOrChild(openGroupIndex, hoveredFanIndex)) {
          dragDropHandledEpoch = currentOpenEpoch;
        }
      } else if (
        hoveredPrimaryIndex >= 0 &&
        (currentSlots[hoveredPrimaryIndex]?.children.length === 0 ||
          Boolean(currentSlots[hoveredPrimaryIndex]?.tool))
      ) {
        if (triggerSlotOrChild(hoveredPrimaryIndex, -1)) {
          dragDropHandledEpoch = currentOpenEpoch;
        }
      }
      return;
    }
    await api.openWindow("wheel", undefined, paths);
  });

  await listenEvent<WheelStatePayload>("wheel:state", (next) => {
    currentOpenEpoch = Math.max(currentOpenEpoch, next.openEpoch ?? currentOpenEpoch + 1);
    dragDropHandledEpoch = -1;
    state = next;
    cachedSvgRect = null;
    selectedGroupExt = null;
    openGroupIndex = -1;
    hoveredPrimaryIndex = -1;
    hoveredFanIndex = -1;
    lastHoveredKey = "";
    converting = false;
    progressPct = 0;
    completionBadge = null;
    dragOverIdle = false;
    if (dismissTimer) {
      clearTimeout(dismissTimer);
      dismissTimer = null;
    }
    resetStageTransform();
    lastThumbPath = "";
    render();
    stage.classList.remove("bloom-in");
    void stage.offsetWidth;
    stage.classList.add("bloom-in");
  });

  await listenEvent<{ localX: number; localY: number }>("wheel:pointer-move", (pt) => {
    schedulePointerXY(pt.localX, pt.localY);
  });

  await listenEvent<{ button: number; localX: number; localY: number }>(
    "wheel:pointer-release",
    (pt) => {
      if (dragDropHandledEpoch === currentOpenEpoch || converting) return;
      flushPointerXY(pt.localX, pt.localY);
      if (hoveredFanIndex >= 0 && openGroupIndex >= 0) {
        if (triggerSlotOrChild(openGroupIndex, hoveredFanIndex)) {
          dragDropHandledEpoch = currentOpenEpoch;
        }
      } else if (
        hoveredPrimaryIndex >= 0 &&
        (currentSlots[hoveredPrimaryIndex]?.children.length === 0 ||
          Boolean(currentSlots[hoveredPrimaryIndex]?.tool))
      ) {
        if (triggerSlotOrChild(hoveredPrimaryIndex, -1)) {
          dragDropHandledEpoch = currentOpenEpoch;
        }
      } else if (isTauriRuntime() && state.isDrag) {
        void api.dismissWheel("drag-release-empty");
      }
    },
  );

  await listenEvent<{ face?: string }>("wheel:toggle-face", (ev) => {
    const next = ev?.face === "tools" ? "tools" : ev?.face === "formats" ? "formats" : state.face === "formats" ? "tools" : "formats";
    animateFaceFlip(next);
  });

  await listenEvent<unknown>("wheel:toggle-zip", () => {
    packZip = !packZip;
    render();
  });

  await listenEvent<unknown>("wheel:next-preset", () => {
    cycleActiveToolPreset();
  });

  await listenEvent<unknown>("wheel:space", () => {
    if (state.files.length > 0 && isTauriRuntime()) {
      void api.openPreviewWindow(state.files[0]);
    }
  });

  await listenEvent<{ openEpoch?: number }>("wheel:hidden", (ev) => {
    if (ev?.openEpoch !== undefined && ev.openEpoch < currentOpenEpoch) {
      return;
    }
    if (dismissTimer) {
      clearTimeout(dismissTimer);
      dismissTimer = null;
    }
    converting = false;
    progressPct = 0;
    completionBadge = null;
    dragDropHandledEpoch = -1;
    if (pointerRafId) {
      cancelAnimationFrame(pointerRafId);
      pointerRafId = 0;
    }
    pendingPointerCoords = null;
    hoveredPrimaryIndex = -1;
    hoveredFanIndex = -1;
    openGroupIndex = -1;
    lastHoveredKey = "";
    dragOverIdle = false;
    resetStageTransform();
    renderFanLayer();
    updateHoverStyling();
    renderCenter();
  });

  await listenEvent<{ alreadyHidden?: boolean }>("wheel:escape", (ev) => {
    if (!ev?.alreadyHidden && isTauriRuntime()) {
      void api.dismissWheel("monitor-escape");
    }
  });

  await listenEvent<BatchProgressEvent>("conversion:progress", (ev) => {
    progressPct = ev.percent;
    updateProgressRing();
    renderCenter();
  });

  await listenEvent<ConversionCompletePayload>("conversion:complete", (res) => {
    handleConversionDone(res);
  });

  await listenEvent<FlipSettings>("settings:changed", (next) => {
    settings = next;
    gazeTracker.setDwellMs(next.gazeDwellMs);
    render();
  });

  if (isTauriRuntime()) {
    try {
      const [s, w] = await Promise.all([api.getSettings(), api.getWheelState()]);
      settings = s;
      gazeTracker.setDwellMs(s.gazeDwellMs);
      if ((w.openEpoch ?? 0) >= currentOpenEpoch) {
        currentOpenEpoch = w.openEpoch ?? currentOpenEpoch;
        state = w;
      }
      render();
    } catch {
      // keep initial idle state
    }
  }
}
